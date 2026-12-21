//! `Vd63Backend`: each open project is a normal Vijeo-Frame instance (D2, inventory §12.10),
//! with a working copy of the project in `Vijeo-Manager\MCP_TMP_*` ([`UiProject`]).
//!
//! The MCP does not use the COM API: over COM Vijeo runs in SoMachine mode (§12.9), validation adds an
//! unaddressed SoMachine network to each target (false `Error 1331`), and `Save` persists it. Here everything
//! goes through the UI: menus, wizards, the Navigator, and Export Project to read variables, panels, and
//! actions from `.vxml`. The project name is only the `.SwxCF` entry name inside the `.vdz`, set by the MCP
//! when packaging.

mod batch;
mod cache;
mod file_ops;
mod offline_ops;
mod repair;
mod p2_ops;
mod panel_ui;
mod project_ops;
mod report_ops;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, TryLockError};
use std::time::Duration;

use vijeo_core::*;
use vijeo_ui::process;

use crate::catalog::{split_hmi_type, Catalog, LazyCatalog};
use crate::profile::{Vd6xProfile, VD62_PROFILE, VD63_PROFILE};
use crate::ui_project::{NewTarget, Timeouts, UiProject};
use crate::{dataconv, drivers, feedback, probe, script, swx, toolchest, validate, vdz, xsd};

use cache::SwxCache;

pub(super) type Cfb = cfb::CompoundFile<std::io::Cursor<Vec<u8>>>;

/// Minimum timeout to open a copy: includes version upgrade.
const UI_OPEN_TIMEOUT: Duration = Duration::from_secs(180);

struct Instance {
    id: ProjectId,
    pid: u32,
    /// `None` once closed.
    ui: Mutex<Option<UiProject>>,
    /// Path to the working copy's `.SwxCF` (immutable for the lifetime of the instance).
    swx_path: PathBuf,
    /// Per-instance working directory (exports); deleted on close.
    work: PathBuf,
    path: Mutex<Option<PathBuf>>,
    name: Mutex<String>,
    /// There are changes not yet written to the `.vdz` (the working copy is saved after each operation).
    unsaved: AtomicBool,
    /// The Vijeo UI has in-memory changes not yet saved to `.SwxCF` (e.g., `defer_save=true` or `probe_node_command`).
    needs_ui_sync: AtomicBool,
}

impl Instance {
    fn path(&self) -> Option<PathBuf> {
        self.path.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn name(&self) -> String {
        self.name.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn mark_unsaved(&self) {
        self.unsaved.store(true, Ordering::SeqCst);
    }

    fn mark_needs_ui_sync(&self) {
        self.needs_ui_sync.store(true, Ordering::SeqCst);
    }

    fn clear_needs_ui_sync(&self) {
        self.needs_ui_sync.store(false, Ordering::SeqCst);
    }

    /// Runs `f` against the project's Vijeo instance (one operation at a time).
    fn with_ui<R>(&self, op: &str, f: impl FnOnce(&mut UiProject) -> VijeoResult<R>) -> VijeoResult<R> {
        let mut guard = self.ui.lock().unwrap_or_else(|e| e.into_inner());
        let ui = guard.as_mut().ok_or(VijeoError::ProjectNotFound(self.id.0))?;
        if !ui.is_alive() {
            return Err(VijeoError::ServerCrashed {
                op: format!("{op}: Vijeo (PID {}) for project {} is no longer running; close it with project_close and reopen it", self.pid, self.id),
            });
        }
        f(ui)
    }

    /// Closes Vijeo without saving and deletes the working copy. Returns a warning if anything could not be deleted.
    fn shutdown(&self) -> Option<String> {
        let ui = self.ui.lock().unwrap_or_else(|e| e.into_inner()).take();
        let warning = ui.and_then(UiProject::close);
        let _ = std::fs::remove_dir_all(&self.work);
        warning
    }
}

#[derive(Default)]
struct Pool {
    map: BTreeMap<ProjectId, Arc<Instance>>,
    starting: usize,
}

/// Reserved pool slot for a starting instance; released on drop.
struct Slot<'a>(&'a Mutex<Pool>);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut pool = self.0.lock().unwrap_or_else(|e| e.into_inner());
        pool.starting = pool.starting.saturating_sub(1);
    }
}

pub struct Vd63Backend {
    profile: &'static Vd6xProfile,
    inst: Installation,
    support: Support,
    /// `true` when started without a Vijeo-Designer installation (offline `.vdz` operations only).
    offline_only: bool,
    cfg: BackendConfig,
    caps: CapabilitySet,
    catalog: LazyCatalog,
    drivers: Vec<DriverInfo>,
    /// `--probe-models` cache file for this installation (`None` without a cache directory).
    probe_cache: Option<PathBuf>,
    workspace: PathBuf,
    protected: Vec<PathBuf>,
    pool: Mutex<Pool>,
    /// One launch at a time: multiple instances starting simultaneously interfere with each other (dialogs, `Vijeo-Manager`).
    launching: Mutex<()>,
    next_id: AtomicU32,
    /// Cached index of Toolchest libraries and parts (loaded on first use).
    toolchest: OnceLock<toolchest::ToolchestIndex>,
    /// Bounded in-memory `.SwxCF` cache to avoid decompressing the same `.vdz` on consecutive reads.
    swx_cache: SwxCache,
}

/// `%PUBLIC%\Documents\Vijeo-Designer <x.y>\Vijeo-Manager`: the user's real projects.
fn workspace_dir(v: Version) -> PathBuf {
    let public = std::env::var_os("PUBLIC").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"));
    public.join("Documents").join(format!("Vijeo-Designer {}", v.short())).join("Vijeo-Manager")
}

fn temp_dir(kind: &str) -> VijeoResult<PathBuf> {
    static N: AtomicU32 = AtomicU32::new(0);
    let d = std::env::temp_dir().join("vijeo-mcp").join(format!("{kind}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&d).map_err(|e| VijeoError::io(&d, e))?;
    Ok(d)
}

fn check_vdz_input(field: &str, vdz: &Path) -> VijeoResult<()> {
    if !vdz.is_absolute() || !vdz.extension().is_some_and(|e| e.eq_ignore_ascii_case("vdz")) {
        return Err(VijeoError::invalid(field, "must be the absolute path to a .vdz file"));
    }
    if !vdz.is_file() {
        return Err(VijeoError::invalid(field, format!("{} does not exist", vdz.display())));
    }
    Ok(())
}

/// Display resolution (`HMIDT351 (800x480)` → `800x480`).
fn display_resolution(display: &str) -> Option<String> {
    let inner = display.rsplit_once('(')?.1.strip_suffix(')')?;
    Some(inner.replace(' ', ""))
}

/// Keeps only the requested target (case-insensitive).
fn select_target(targets: Vec<TargetConfig>, target: Option<&str>) -> VijeoResult<Vec<TargetConfig>> {
    let Some(t) = target else { return Ok(targets) };
    let found: Vec<TargetConfig> = targets.into_iter().filter(|x| x.name.eq_ignore_ascii_case(t)).collect();
    if found.is_empty() {
        return Err(VijeoError::TargetNotFound(t.to_owned()));
    }
    Ok(found)
}

/// Counts build errors and warnings (for the entire project or only for `target`).
fn build_result(lines: &[String], target: Option<&str>, duration_ms: u64, notes: Vec<String>) -> BuildResult {
    let log = feedback::parse(lines);
    let count = |m: &[BuildMessage], s| m.iter().filter(|x| x.severity == s).count() as i32;
    let (mut messages, (mut errors, warnings)) = match target {
        Some(tg) => {
            let m = feedback::only_target(log.messages, tg);
            let c = (count(&m, MessageSeverity::Error), count(&m, MessageSeverity::Warning));
            (m, c)
        }
        None => {
            let c = feedback::summary(lines)
                .map(|s| (s.errors, s.warnings))
                .unwrap_or_else(|| (count(&log.messages, MessageSeverity::Error), count(&log.messages, MessageSeverity::Warning)));
            (log.messages, c)
        }
    };
    // The compiler can abort after a successful validation, without a numbered diagnostic
    // or a build summary. This is a project-wide failure, even for filtered results.
    if let Some(line) = log.output.iter().rev().take_while(|l| !l.trim_start().starts_with("Build Complete"))
        .find(|l| l.trim_start().starts_with("Error aborting build"))
    {
        errors = errors.max(1);
        messages.push(BuildMessage { severity: MessageSeverity::Error, code: None, text: line.clone(), context: None });
    }
    BuildResult { errors, warnings, duration_ms, messages, output: log.output, output_note: None, notes }
}

/// Sets `name` in `<Project Name>` of a `.vxml` exported from temporary copy `temp`.
fn rename_exported_project(xml: &str, temp: &str, name: &str) -> String {
    let attr = format!("Name=\"{temp}\"");
    match (xml.find("<Project"), xml.find(&attr)) {
        (Some(p), Some(a)) if a > p && !xml[p..a].contains('>') => {
            format!("{}Name=\"{}\"{}", &xml[..a], validate::xml_escape(name), &xml[a + attr.len()..])
        }
        _ => xml.to_owned(),
    }
}

/// Same path, ignoring case and slash style.
fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\");
    norm(a).eq_ignore_ascii_case(&norm(b))
}

impl Vd63Backend {
    pub fn new(inst: &Installation, support: Support, cfg: &BackendConfig) -> VijeoResult<Self> {
        Self::with_profile(&VD63_PROFILE, inst, support, cfg)
    }

    pub fn with_profile(profile: &'static Vd6xProfile, inst: &Installation, support: Support, cfg: &BackendConfig) -> VijeoResult<Self> {
        if !inst.frame_dir.join("Vijeo-Frame.exe").is_file() {
            return Err(VijeoError::NotInstalled(format!("Vijeo-Frame.exe not found in {}", inst.frame_dir.display())));
        }
        let probe_cache = cfg.cache_dir.clone().or_else(probe::default_dir).map(|d| probe::cache_file(&d, inst));
        let has_target_info = inst.frame_dir.join("TargetInfo").is_dir();
        let catalog = LazyCatalog::new(inst.clone(), cfg.cache_dir.clone());
        let workspace = workspace_dir(inst.product_version);
        let mut protected = vec![workspace.clone(), inst.root_dir()];
        protected.extend(cfg.protected_dirs.iter().cloned());

        // Menus, dialogs, and binary formats verified only for the profile's exact version.
        let gate = |caps: CapabilitySet, cap| match support {
            Support::Exact => caps.supported(cap),
            _ => caps.with(
                cap,
                CapabilityState::Gated {
                    option: format!(
                        "unverified version {}: verified backend is {} ({}); wait for an exact profile or verify UI/binary compatibility first",
                        inst.product_version, profile.id, profile.ui.version_label
                    ),
                },
            ),
        };
        let mut caps = CapabilitySet::new();
        for cap in [
            Capability::ProjectLifecycle,
            Capability::TargetManage,
            Capability::Build,
            Capability::Reports,
            Capability::VariableLookup,
            // Written binary format is only verified for the exact profile version.
            Capability::ConfigEdit,
            Capability::VdzFiles,
            Capability::VariableCsv,
            Capability::ScriptLint,
            Capability::PanelOpen,
            Capability::PanelCreate,
            Capability::EquipmentAdd,
            Capability::PanelManage,
            Capability::VariableImport,
            // Binary format of objects and editor commands verified for the exact profile version.
            Capability::PanelObjects,
        ]
        .into_iter()
        .chain(Capability::OFFLINE_CAPABILITIES)
        {
            caps = gate(caps, cap);
        }
        // Installation tools and schema: work with any 6.x version.
        caps = if inst.frame_dir.join(profile.public_xsd).is_file() {
            caps.supported(Capability::XmlValidate)
        } else {
            caps.unsupported(Capability::XmlValidate, format!("{} not found in the installation", profile.public_xsd))
        };
        caps = if inst.frame_dir.join(dataconv::EXE).is_file() {
            caps.supported(Capability::DataConvert)
        } else {
            caps.unsupported(Capability::DataConvert, format!("{} not found in the installation", dataconv::EXE))
        };
        caps = if has_target_info {
            caps.supported(Capability::ModelCatalog)
        } else {
            caps.unsupported(Capability::ModelCatalog, "TargetInfo directory not found in the installation")
        };
        // Without the catalog we cannot know which family and model to pick in the wizard.
        if !has_target_info {
            caps = caps.unsupported(Capability::TargetManage, "cannot select targets without the model catalog");
        }
        // Read directly from .vdz, without Vijeo: does not depend on version verification.
        caps = caps.supported(Capability::ProjectConfig);
        // Parts use the version's object format: gated on unverified versions.
        caps = if !toolchest::root(&inst.frame_dir).is_dir() {
            caps.unsupported(Capability::Toolchest, "Toolchest directory not found in the installation")
        } else {
            gate(caps, Capability::Toolchest)
        };
        let drivers = drivers::load(&inst.frame_dir);
        caps = match &drivers {
            Ok(d) if !d.is_empty() => caps.supported(Capability::DriverCatalog),
            Ok(_) => caps.unsupported(Capability::DriverCatalog, "no *_PDL.dll found in HMI IO"),
            Err(e) => caps.unsupported(Capability::DriverCatalog, format!("failed to read HMI IO: {e}")),
        };
        Ok(Self {
            profile,
            inst: inst.clone(),
            support,
            offline_only: false,
            cfg: cfg.clone(),
            caps,
            catalog,
            drivers: drivers.unwrap_or_default(),
            probe_cache,
            workspace,
            protected,
            pool: Mutex::new(Pool::default()),
            launching: Mutex::new(()),
            next_id: AtomicU32::new(1),
            toolchest: OnceLock::new(),
            swx_cache: SwxCache::default(),
        })
    }

    /// Creates a 6.3 backend in offline-only mode, without requiring a Vijeo-Designer installation on disk.
    ///
    /// Advertises only capabilities that operate on `.vdz`/`.SwxCF` files without `frame_dir`
    /// (`ScriptLint` in static Rust mode) and disables `projects()`, `targets()`, `build()`, `catalog()`, and `panels()`.
    pub fn new_offline(cfg: &BackendConfig) -> VijeoResult<Arc<dyn Backend>> {
        Self::new_offline_with_profile(&VD63_PROFILE, cfg)
    }

    pub fn new_offline_with_profile(profile: &'static Vd6xProfile, cfg: &BackendConfig) -> VijeoResult<Arc<dyn Backend>> {
        let inst = Installation {
            product_version: profile.offline_version(),
            frame_dir: PathBuf::new(),
            registry_key: String::new(),
        };
        let catalog = LazyCatalog::new(inst.clone(), cfg.cache_dir.clone());
        let workspace = workspace_dir(inst.product_version);
        let mut protected = vec![workspace.clone()];
        protected.extend(cfg.protected_dirs.iter().cloned());

        const EXTRA_OFFLINE_CAPS: &[Capability] = &[
            Capability::VdzFiles,
            Capability::ConfigEdit,
            Capability::ProjectConfig,
            Capability::VariableLookup,
            Capability::VariableCsv,
            Capability::VariableImport,
            Capability::PanelCreate,
            Capability::PanelManage,
            Capability::PanelObjects,
            Capability::ScriptLint,
        ];
        const REASON: &str = "Vijeo-Designer is not installed (offline mode)";

        let mut caps = CapabilitySet::new();
        for cap in Capability::ALL {
            caps = if Capability::OFFLINE_CAPABILITIES.contains(&cap) || EXTRA_OFFLINE_CAPS.contains(&cap) {
                caps.supported(cap)
            } else {
                caps.unsupported(cap, REASON)
            };
        }

        Ok(Arc::new(Self {
            profile,
            inst,
            support: Support::Exact,
            offline_only: true,
            cfg: cfg.clone(),
            caps,
            catalog,
            drivers: Vec::new(),
            probe_cache: None,
            workspace,
            protected,
            pool: Mutex::new(Pool::default()),
            launching: Mutex::new(()),
            next_id: AtomicU32::new(1),
            toolchest: OnceLock::new(),
            swx_cache: SwxCache::default(),
        }))
    }

    /// Clears the in-memory `.SwxCF` cache (useful for `--bench`).
    pub fn clear_swx_cache(&self) {
        self.swx_cache.clear();
    }

    fn require(&self, cap: Capability) -> VijeoResult<()> {
        match self.caps.state(cap) {
            CapabilityState::Supported => Ok(()),
            CapabilityState::Gated { option } => Err(VijeoError::Unsupported { capability: cap, version: self.inst.product_version.to_string(), reason: option }),
            CapabilityState::Unsupported { reason } => Err(VijeoError::Unsupported { capability: cap, version: self.inst.product_version.to_string(), reason }),
        }
    }

    fn catalog_ref(&self) -> VijeoResult<&Catalog> {
        self.require(Capability::ModelCatalog)?;
        self.catalog.get()
    }

    fn timeouts(&self) -> Timeouts {
        Timeouts { open: self.cfg.start_timeout.max(UI_OPEN_TIMEOUT), build: self.cfg.build_timeout, call: self.cfg.call_timeout, dialog_grace: self.cfg.dialog_grace }
    }

    fn get(&self, p: ProjectId) -> VijeoResult<Arc<Instance>> {
        self.pool.lock().unwrap_or_else(|e| e.into_inner()).map.get(&p).cloned().ok_or(VijeoError::ProjectNotFound(p.0))
    }

    /// Reserves an additional Vijeo instance slot (`--max-instances`) for `what`.
    fn reserve(&self, what: &str) -> VijeoResult<Slot<'_>> {
        let mut pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        let used = pool.map.len() + pool.starting;
        if used >= self.cfg.max_instances {
            return Err(VijeoError::Limit(format!(
                "{what} needs another Vijeo instance and {used} are already running (max {}, --max-instances); close a project with project_close",
                self.cfg.max_instances
            )));
        }
        pool.starting += 1;
        Ok(Slot(&self.pool))
    }

    /// Unused temporary project name in the workspace.
    fn temp_name(&self) -> VijeoResult<String> {
        let name = vdz::temp_project_name();
        if self.workspace.join(&name).exists() {
            return Err(VijeoError::Internal(format!("Vijeo-Manager\\{name} already exists")));
        }
        Ok(name)
    }

    /// Launches Vijeo with `start(work_dir, temp_name, timeouts)` and registers the project.
    fn launch(&self, path: Option<PathBuf>, name: String, start: impl FnOnce(&Path, &str, Timeouts) -> VijeoResult<UiProject>) -> VijeoResult<Arc<Instance>> {
        let _slot = self.reserve("opening a project")?;
        let _one_at_a_time = self.launching.lock().unwrap_or_else(|e| e.into_inner());
        let temp = self.temp_name()?;
        let work = temp_dir("project")?;
        let ui = match start(&work, &temp, self.timeouts()) {
            Ok(u) => u,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&work);
                return Err(e);
            }
        };
        let swx_path = ui.swx();
        let id = ProjectId(self.next_id.fetch_add(1, Ordering::SeqCst));
        let inst = Arc::new(Instance {
            id,
            pid: ui.pid(),
            ui: Mutex::new(Some(ui)),
            swx_path,
            work,
            path: Mutex::new(path),
            name: Mutex::new(name),
            unsaved: AtomicBool::new(false),
            needs_ui_sync: AtomicBool::new(false),
        });
        self.pool.lock().unwrap_or_else(|e| e.into_inner()).map.insert(id, inst.clone());
        tracing::info!(project = %id, pid = inst.pid, "project opened");
        Ok(inst)
    }

    /// Removes the project from the pool and shuts down its Vijeo instance.
    fn discard(&self, inst: &Instance) {
        self.pool.lock().unwrap_or_else(|e| e.into_inner()).map.remove(&inst.id);
        self.swx_cache.invalidate(&inst.swx_path);
        if let Some(w) = inst.shutdown() {
            tracing::warn!("{w}");
        }
    }

    fn hmi_type(&self, model: &str, resolution: Option<&str>) -> String {
        self.catalog.get().ok().map(|c| c.hmi_type_of(model, resolution)).unwrap_or_else(|| model.to_owned())
    }

    fn target_info(&self, t: &TargetConfig) -> TargetInfo {
        let hmi_type = t.hmi_type.clone().unwrap_or_default();
        let model = self.catalog.get().ok().and_then(|c| c.identify(&hmi_type));
        TargetInfo { name: t.name.clone(), hmi_type, model }
    }

    /// Targets from the working copy (as last saved by Vijeo; MCP operations save upon completion).
    fn read_project(&self, inst: &Instance, _op: &str) -> VijeoResult<Vec<TargetConfig>> {
        let mut c = self.swx_cache.open_swx(&inst.swx_path)?;
        let mut targets = swx::read_targets(&mut c, None);
        for t in &mut targets {
            t.hmi_type = t.model.as_deref().map(|m| self.hmi_type(m, t.resolution.as_deref()));
        }
        Ok(targets)
    }

    fn targets_of(&self, inst: &Instance) -> VijeoResult<Vec<TargetConfig>> {
        self.read_project(inst, "read targets")
    }

    fn info_of(&self, inst: &Instance) -> VijeoResult<ProjectInfo> {
        let targets = self.read_project(inst, "project_info")?;
        Ok(ProjectInfo {
            id: inst.id,
            name: inst.name(),
            path: inst.path(),
            dirty: inst.unsaved.load(Ordering::SeqCst),
            targets: targets.iter().map(|t| self.target_info(t)).collect(),
            notes: Vec::new(),
        })
    }

    /// Wizard parameters for the `resolved` model.
    fn new_target(&self, name: &str, resolved: &ResolvedModel) -> VijeoResult<NewTarget> {
        let display = (!resolved.model.display_units.is_empty()).then(|| split_hmi_type(&resolved.hmi_type).1.map(str::to_owned)).flatten();
        let model = self
            .profile
            .wizard_model_names
            .iter()
            .find(|(internal, _)| internal.eq_ignore_ascii_case(&resolved.model.internal_name))
            .map(|(_, shown)| (*shown).to_owned())
            .unwrap_or_else(|| resolved.model.name.clone());
        Ok(NewTarget { name: name.to_owned(), family: self.catalog_ref()?.family_name(&resolved.model), model, display })
    }

    /// Verifies the target just created by the wizard (the one not in `before`): renames it to `name`
    /// if Vijeo did not apply it, and checks model and display unit.
    fn check_new_target(&self, inst: &Instance, before: &[String], name: &str, resolved: &ResolvedModel) -> VijeoResult<TargetInfo> {
        let targets = self.targets_of(inst)?;
        let new: Vec<&TargetConfig> = targets.iter().filter(|t| !before.iter().any(|b| b.eq_ignore_ascii_case(&t.name))).collect();
        let [t] = new.as_slice() else {
            let names: Vec<&str> = targets.iter().map(|t| t.name.as_str()).collect();
            return Err(VijeoError::Internal(format!("Vijeo wizard did not create the target (targets: {})", names.join(", "))));
        };
        let mut t = (*t).clone();
        if t.name != name {
            let got = inst.with_ui("set target name", |u| u.rename_target(&t.name, name))?;
            if got != name {
                return Err(VijeoError::invalid("name", format!("Vijeo created the target as \"{}\" and rejected \"{name}\"", t.name)));
            }
            t.name = got;
        }
        // iPC `Document` streams do not store properties in the known order and do not expose the model:
        // cannot be verified, but Vijeo created the target with what was chosen in the wizard (--probe-models).
        if t.model.is_none() {
            tracing::warn!(target = %t.name, model = %resolved.model.internal_name, "could not read new target model from .SwxCF: skipping check");
            return Ok(self.target_info(&t));
        }
        let model_ok = t.model.as_deref().is_some_and(|m| m.eq_ignore_ascii_case(&resolved.model.internal_name));
        let want_res = split_hmi_type(&resolved.hmi_type).1.filter(|_| !resolved.model.display_units.is_empty()).and_then(display_resolution);
        let display_ok = match (&want_res, &t.resolution) {
            (Some(w), Some(got)) => w == got,
            _ => true,
        };
        if !model_ok || !display_ok {
            return Err(VijeoError::invalid(
                "model",
                format!(
                    "Vijeo created target \"{}\" as {} ({}) instead of {}",
                    t.name,
                    t.model.as_deref().unwrap_or("?"),
                    t.resolution.as_deref().unwrap_or("?"),
                    resolved.hmi_type
                ),
            ));
        }
        Ok(self.target_info(&t))
    }

    /// New project (New Project wizard) with its first target already verified; no `.vdz` yet.
    fn launch_new(&self, name: &str, target: &str, resolved: &ResolvedModel) -> VijeoResult<Arc<Instance>> {
        let nt = self.new_target(target, resolved)?;
        let (frame, ws, ui_profile) = (self.inst.frame_dir.clone(), self.workspace.clone(), &self.profile.ui);
        let inst = self.launch(None, name.to_owned(), |_, temp, t| UiProject::create(&frame, &ws, temp, &nt, t, ui_profile))?;
        let mut check = self.check_new_target(&inst, &[], target, resolved);
        // On a cold start, the first Save can arrive before Vijeo finishes creating the project and leave
        // `.SwxCF` without the target (seen once with HMIG3U in --probe-models): save again and re-check.
        if matches!(check, Err(VijeoError::Internal(_))) && self.targets_of(&inst).is_ok_and(|t| t.is_empty()) {
            tracing::warn!("new project was saved without targets: saving again");
            check = inst.with_ui("project_new", |u| u.save()).and_then(|_| self.check_new_target(&inst, &[], target, resolved));
        }
        if let Err(e) = check {
            self.discard(&inst);
            return Err(e);
        }
        Ok(inst)
    }

    /// New Target with an already resolved model. If the resulting target does not match, it is undone.
    fn add_resolved(&self, inst: &Instance, name: &str, resolved: &ResolvedModel) -> VijeoResult<TargetInfo> {
        let before: Vec<String> = self.targets_of(inst)?.into_iter().map(|t| t.name).collect();
        if before.len() >= validate::MAX_TARGETS {
            return Err(VijeoError::Limit(format!("the project already has {} targets (Vijeo allows {})", before.len(), validate::MAX_TARGETS)));
        }
        if before.iter().any(|x| x.eq_ignore_ascii_case(name)) {
            return Err(VijeoError::invalid("name", format!("a target named \"{name}\" already exists")));
        }
        let nt = self.new_target(name, resolved)?;
        inst.with_ui("New Target", |u| u.add_target(&nt))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        match self.check_new_target(inst, &before, name, resolved) {
            Ok(t) => Ok(t),
            Err(e) => {
                // Undo: the new target is whichever was not present before.
                if let Ok(ts) = self.targets_of(inst) {
                    for t in ts.iter().filter(|t| !before.iter().any(|b| b.eq_ignore_ascii_case(&t.name))) {
                        let _ = inst.with_ui("undo New Target", |u| u.delete_target(&t.name));
                    }
                }
                Err(e)
            }
        }
    }

    /// Temporary directories left behind by dead processes: Vijeo's `M5DTemPHolder*` (cleaned up
    /// on its next launch) and the MCP's `MCP_TMP_<mcp_pid>_*`.
    fn orphan_temp_dirs(&self) -> Vec<PathBuf> {
        let Ok(rd) = std::fs::read_dir(&self.workspace) else { return Vec::new() };
        rd.filter_map(Result::ok)
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let pid = match (name.strip_prefix("M5DTemPHolder"), name.strip_prefix(vdz::TEMP_PREFIX)) {
                    (Some(hex), _) => u32::from_str_radix(hex, 16).ok()?,
                    (_, Some(rest)) => rest.split('_').next()?.parse().ok()?,
                    _ => return None,
                };
                (!process::is_alive(pid)).then(|| e.path())
            })
            .collect()
    }
}

impl Drop for Vd63Backend {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

impl Backend for Vd63Backend {
    fn info(&self) -> BackendInfo {
        BackendInfo {
            id: if self.offline_only { self.profile.offline_id.into() } else { self.profile.id.into() },
            product_version: self.inst.product_version,
            support: self.support,
            frame_dir: self.inst.frame_dir.clone(),
            protected_dirs: self.protected.clone(),
        }
    }

    fn capabilities(&self) -> &CapabilitySet {
        &self.caps
    }

    fn status(&self) -> BackendStatus {
        if self.offline_only {
            return BackendStatus { instances: Vec::new(), max_instances: 0, orphan_temp_dirs: Vec::new() };
        }
        let instances = {
            let pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
            let mut instances: Vec<InstanceStatus> = pool
                .map
                .values()
                .map(|i| InstanceStatus {
                    project: Some(i.id),
                    project_name: Some(i.name()),
                    pid: Some(i.pid),
                    state: match i.ui.try_lock() {
                        Err(TryLockError::WouldBlock) => InstanceState::Busy,
                        Err(TryLockError::Poisoned(_)) => InstanceState::Crashed,
                        Ok(mut g) => match g.as_mut().map(UiProject::is_alive) {
                            Some(true) => InstanceState::Ready,
                            _ => InstanceState::Crashed,
                        },
                    },
                })
                .collect();
            instances.extend((0..pool.starting).map(|_| InstanceStatus { project: None, project_name: None, pid: None, state: InstanceState::Starting }));
            instances
        };
        BackendStatus { instances, max_instances: self.cfg.max_instances, orphan_temp_dirs: self.orphan_temp_dirs() }
    }

    fn projects(&self) -> Option<&dyn ProjectOps> {
        (!self.offline_only).then_some(self)
    }
    fn targets(&self) -> Option<&dyn TargetOps> {
        (!self.offline_only).then_some(self)
    }
    fn build(&self) -> Option<&dyn BuildOps> {
        (!self.offline_only).then_some(self)
    }
    fn reports(&self) -> Option<&dyn ReportOps> {
        Some(self)
    }
    fn variables(&self) -> Option<&dyn VariableOps> {
        Some(self)
    }
    fn catalog(&self) -> Option<&dyn CatalogOps> {
        (!self.offline_only).then_some(self)
    }
    fn config(&self) -> Option<&dyn ConfigOps> {
        Some(self)
    }
    fn offline_variables(&self) -> Option<&dyn OfflineVariableOps> {
        Some(self)
    }
    fn offline_panels(&self) -> Option<&dyn OfflinePanelOps> {
        Some(self)
    }
    fn offline_io(&self) -> Option<&dyn OfflineIoOps> {
        Some(self)
    }
    fn offline_subsystems(&self) -> Option<&dyn OfflineSubsystemOps> {
        Some(self)
    }
    fn offline_analysis(&self) -> Option<&dyn OfflineAnalysisOps> {
        Some(self)
    }
    fn files(&self) -> Option<&dyn FileOps> {
        Some(self)
    }
    fn panels(&self) -> Option<&dyn PanelOps> {
        (!self.offline_only).then_some(self)
    }

    fn clear_caches(&self) {
        self.clear_swx_cache();
    }

    fn shutdown(&self) -> VijeoResult<()> {
        let all: Vec<Arc<Instance>> = std::mem::take(&mut self.pool.lock().unwrap_or_else(|e| e.into_inner()).map).into_values().collect();
        for inst in all {
            tracing::info!(project = %inst.id, "closing instance (without saving)");
            self.swx_cache.invalidate(&inst.swx_path);
            if let Some(w) = inst.shutdown() {
                tracing::warn!("{w}");
            }
        }
        script::shutdown_worker();
        xsd::shutdown_worker();
        Ok(())
    }
}

/// Profile-driven factory for any Vijeo-Designer 6.x release (`6.2`, `6.3`, `6.4`, …).
#[derive(Debug, Clone, Copy)]
pub struct Vd6xFactory {
    profile: &'static Vd6xProfile,
}

impl Vd6xFactory {
    pub const fn new(profile: &'static Vd6xProfile) -> Self {
        Self { profile }
    }

    pub const fn profile(&self) -> &'static Vd6xProfile {
        self.profile
    }
}

impl BackendFactory for Vd6xFactory {
    fn id(&self) -> &'static str {
        self.profile.id
    }

    fn supports(&self, inst: &Installation) -> Support {
        self.profile.support_for(inst.product_version)
    }

    fn create(&self, inst: &Installation, support: Support, cfg: &BackendConfig) -> VijeoResult<Arc<dyn Backend>> {
        Ok(Arc::new(Vd63Backend::with_profile(self.profile, inst, support, cfg)?))
    }

    fn supports_offline(&self, version: Option<Version>) -> Support {
        match version {
            None => Support::Exact,
            Some(v) => self.profile.support_for(v),
        }
    }

    fn create_offline(&self, cfg: &BackendConfig) -> Option<VijeoResult<Arc<dyn Backend>>> {
        Some(Vd63Backend::new_offline_with_profile(self.profile, cfg))
    }
}

/// Factory for the verified Vijeo-Designer 6.2 backend (wrapper around [`Vd6xFactory::new(&VD62_PROFILE)`]).
pub struct Vd62Factory;

impl Vd62Factory {
    /// Creates a 6.2 backend in offline mode when Vijeo-Designer is not installed on the machine.
    pub fn create_offline(cfg: &BackendConfig) -> VijeoResult<Arc<dyn Backend>> {
        Vd63Backend::new_offline_with_profile(&VD62_PROFILE, cfg)
    }
}

impl BackendFactory for Vd62Factory {
    fn id(&self) -> &'static str {
        Vd6xFactory::new(&VD62_PROFILE).id()
    }

    fn supports(&self, inst: &Installation) -> Support {
        Vd6xFactory::new(&VD62_PROFILE).supports(inst)
    }

    fn create(&self, inst: &Installation, support: Support, cfg: &BackendConfig) -> VijeoResult<Arc<dyn Backend>> {
        Vd6xFactory::new(&VD62_PROFILE).create(inst, support, cfg)
    }

    fn supports_offline(&self, version: Option<Version>) -> Support {
        Vd6xFactory::new(&VD62_PROFILE).supports_offline(version)
    }

    fn create_offline(&self, cfg: &BackendConfig) -> Option<VijeoResult<Arc<dyn Backend>>> {
        Vd6xFactory::new(&VD62_PROFILE).create_offline(cfg)
    }
}

/// Factory for the verified Vijeo-Designer 6.3 backend (wrapper around [`Vd6xFactory::new(&VD63_PROFILE)`]).
pub struct Vd63Factory;

impl Vd63Factory {
    /// Creates a 6.3 backend in offline mode when Vijeo-Designer is not installed on the machine.
    pub fn create_offline(cfg: &BackendConfig) -> VijeoResult<Arc<dyn Backend>> {
        Vd63Backend::new_offline_with_profile(&VD63_PROFILE, cfg)
    }
}

impl BackendFactory for Vd63Factory {
    fn id(&self) -> &'static str {
        Vd6xFactory::new(&VD63_PROFILE).id()
    }

    fn supports(&self, inst: &Installation) -> Support {
        Vd6xFactory::new(&VD63_PROFILE).supports(inst)
    }

    fn create(&self, inst: &Installation, support: Support, cfg: &BackendConfig) -> VijeoResult<Arc<dyn Backend>> {
        Vd6xFactory::new(&VD63_PROFILE).create(inst, support, cfg)
    }

    fn supports_offline(&self, version: Option<Version>) -> Support {
        Vd6xFactory::new(&VD63_PROFILE).supports_offline(version)
    }

    fn create_offline(&self, cfg: &BackendConfig) -> Option<VijeoResult<Arc<dyn Backend>>> {
        Vd6xFactory::new(&VD63_PROFILE).create_offline(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::cache::unique_tmp_path;
    use super::project_ops::{find_screen, screen_path};
    use super::*;
    use crate::vxml;

    #[test]
    fn compiler_abort_after_validation_is_a_failure() {
        let mut lines = vec!["Validation Complete - 5 Warning(s)".to_owned(), "Error aborting build due to compiler errors.".to_owned()];
        for target in [None, Some("HMIs")] {
            let result = build_result(&lines, target, 1, vec![]);
            assert_eq!(result.errors, 1);
            assert_eq!(result.messages.last().unwrap().severity, MessageSeverity::Error);
        }
        lines.push("Build Complete".to_owned());
        assert_eq!(build_result(&lines, None, 1, vec![]).errors, 0);
    }

    #[test]
    fn finds_screens_by_path_or_name() {
        let s = |popup: bool, path: &str, number: u32| vxml::Screen {
            popup,
            path: path.into(),
            name: path.rsplit('\\').next().unwrap().into(),
            number,
            panel_ids: vec![format!("P{number}")],
        };
        let all = [s(false, "Start", 1), s(false, r"A\Motor", 2), s(false, r"B\Motor", 3), s(false, r"B\Bomba", 4), s(true, "Motor", 1)];
        let find = |kind, w: &str| find_screen(&all, kind, w).map(|s| s.number).map_err(|e| e.to_string());
        assert_eq!(find(PanelKind::Base, r"BP:\Start"), Ok(1));
        assert_eq!(find(PanelKind::Base, r"bp:\b\motor"), Ok(3));
        assert_eq!(find(PanelKind::Base, "bomba"), Ok(4));
        assert!(find(PanelKind::Base, "Motor").unwrap_err().contains("ambiguous"));
        assert_eq!(find(PanelKind::Popup, "motor"), Ok(1));
        assert!(find(PanelKind::Popup, "Start").unwrap_err().contains("available: Motor"));
        assert_eq!(screen_path(PanelKind::Base, r"B\Bomba"), r"BP:\B\Bomba");
    }

    #[test]
    fn renames_exported_project() {
        let xml = "<?xml version=\"1.0\"?>\n<Project Name=\"MCP_TMP_1_0\" Version=\"6.3\"><Target Name=\"MCP_TMP_1_0\"/></Project>";
        assert_eq!(
            rename_exported_project(xml, "MCP_TMP_1_0", "A&B"),
            "<?xml version=\"1.0\"?>\n<Project Name=\"A&amp;B\" Version=\"6.3\"><Target Name=\"MCP_TMP_1_0\"/></Project>"
        );
        assert_eq!(rename_exported_project("<Project Version=\"1\"><X Name=\"T\"/></Project>", "T", "N"), "<Project Version=\"1\"><X Name=\"T\"/></Project>");
    }

    #[test]
    fn display_resolutions() {
        assert_eq!(display_resolution("HMIDT351 (800x480)").as_deref(), Some("800x480"));
        assert_eq!(display_resolution("HMIDT351"), None);
    }

    #[test]
    fn unique_tmp_paths_never_collide() {
        let p = Path::new(r"C:\tmp\demo.vdz");
        let a = unique_tmp_path(p);
        let b = unique_tmp_path(p);
        assert_ne!(a, b);
        assert!(a.file_name().unwrap().to_string_lossy().starts_with("demo.vdz.mcp-tmp-"));
    }

    #[test]
    fn swx_cache_hits_and_invalidates() {
        let dir = temp_dir("swxcache").unwrap();
        let file = dir.join("sample.SwxCF");
        std::fs::write(&file, b"payload-1").unwrap();
        let cache = SwxCache::default();
        let mut loads = 0usize;
        let a = cache
            .get_or_load(&file, |p| {
                loads += 1;
                std::fs::read(p).map_err(|e| VijeoError::io(p, e))
            })
            .unwrap();
        let b = cache
            .get_or_load(&file, |p| {
                loads += 1;
                std::fs::read(p).map_err(|e| VijeoError::io(p, e))
            })
            .unwrap();
        assert_eq!(loads, 1);
        assert_eq!(a.as_slice(), b"payload-1");
        assert!(Arc::ptr_eq(&a, &b));

        cache.invalidate(&file);
        let _c = cache
            .get_or_load(&file, |p| {
                loads += 1;
                std::fs::read(p).map_err(|e| VijeoError::io(p, e))
            })
            .unwrap();
        assert_eq!(loads, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn progress_hook_scopes_per_thread() {
        let log: Arc<Mutex<Vec<(u64, u64, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let log2 = log.clone();
        let cb: ProgressCallback = Arc::new(move |p, t, m| {
            log2.lock().unwrap().push((p, t, m.to_owned()));
        });
        report_progress(0, 1, "outside");
        with_progress(cb, || {
            report_progress(1, 2, "step1");
            report_progress(2, 2, "step2");
        });
        report_progress(3, 3, "after");
        let events = log.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], (1, 2, "step1".into()));
        assert_eq!(events[1], (2, 2, "step2".into()));
    }

    #[test]
    fn offline_backend_capabilities_and_ops() {
        let cfg = BackendConfig::default();
        let backend = Vd63Backend::new_offline(&cfg).expect("new_offline succeeds without Vijeo installation");
        let info = backend.info();
        assert_eq!(info.id, "vd63-offline");
        assert!(info.frame_dir.as_os_str().is_empty());
        assert!(!script::is_available(&info.frame_dir));

        let status = backend.status();
        assert!(status.instances.is_empty());
        assert_eq!(status.max_instances, 0);
        assert!(status.orphan_temp_dirs.is_empty());

        assert!(backend.projects().is_none());
        assert!(backend.targets().is_none());
        assert!(backend.build().is_none());
        assert!(backend.catalog().is_none());
        assert!(backend.panels().is_none());
        assert!(backend.config().is_some());
        assert!(backend.offline_variables().is_some());
        assert!(backend.offline_panels().is_some());
        assert!(backend.offline_io().is_some());
        assert!(backend.offline_subsystems().is_some());
        assert!(backend.offline_analysis().is_some());
        assert!(backend.files().is_some());
        assert!(backend.reports().is_some());
        assert!(backend.variables().is_some());

        let expected_supported: Vec<Capability> = Capability::OFFLINE_CAPABILITIES
            .into_iter()
            .chain([
                Capability::VdzFiles,
                Capability::ConfigEdit,
                Capability::ProjectConfig,
                Capability::VariableLookup,
                Capability::VariableCsv,
                Capability::VariableImport,
                Capability::PanelCreate,
                Capability::PanelManage,
                Capability::PanelObjects,
                Capability::ScriptLint,
            ])
            .collect();
        let caps = backend.capabilities();
        for cap in Capability::ALL {
            let should_be_supported = expected_supported.contains(&cap);
            assert_eq!(
                caps.is_supported(cap),
                should_be_supported,
                "capability {cap} expected supported={should_be_supported}"
            );
        }

        // Factory helper delegates cleanly as well.
        let via_factory = Vd63Factory::create_offline(&cfg).expect("create_offline succeeds");
        assert_eq!(via_factory.info().id, "vd63-offline");

        let vd62_offline = Vd62Factory::create_offline(&cfg).expect("vd62 create_offline succeeds");
        assert_eq!(vd62_offline.info().id, "vd62-offline");
        assert_eq!(vd62_offline.info().product_version, Version::new(6, 2, 0, 0));

        // Multi-version registry selects vd62 Exact for 6.2.9.36, vd63 Exact for 6.3.x,
        // and defaults to vd63 in pure offline mode without --vijeo-version.
        let reg = BackendRegistry::new()
            .register(Box::new(Vd62Factory))
            .register(Box::new(Vd63Factory));
        let inst62 = Installation {
            product_version: Version::new(6, 2, 9, 36),
            frame_dir: PathBuf::from(r"C:\vd62\Vijeo-Frame"),
            registry_key: r"HKLM\SOFTWARE\Schneider Electric\Vijeo-Designer62B\06.20".into(),
        };
        let inst63 = Installation {
            product_version: Version::new(6, 3, 0, 103),
            frame_dir: PathBuf::from(r"C:\vd63\Vijeo-Frame"),
            registry_key: r"HKLM\SOFTWARE\Schneider Electric\Vijeo-Designer63\06.30".into(),
        };
        let sel62 = reg.select(std::slice::from_ref(&inst62), None).unwrap();
        assert_eq!(sel62.factory.id(), "vd62");
        assert_eq!(sel62.support, Support::Exact);

        let sel_both = reg.select(&[inst62.clone(), inst63.clone()], None).unwrap();
        assert_eq!(sel_both.factory.id(), "vd63");
        assert_eq!(sel_both.support, Support::Exact);

        let sel_pin62 = reg.select(&[inst62, inst63], Some("6.2")).unwrap();
        assert_eq!(sel_pin62.factory.id(), "vd62");
        assert_eq!(sel_pin62.support, Support::Exact);

        let (off_default, _) = reg.create_offline(None, &cfg).unwrap();
        assert_eq!(off_default, "vd63");
        let (off_62, _) = reg.create_offline(Some("6.2"), &cfg).unwrap();
        assert_eq!(off_62, "vd62");
    }

    #[test]
    fn vdz_subsystems_result_strongly_typed_roundtrip() {
        let original = VdzSubsystemsResult {
            target: "Target1".into(),
            section: SubsystemSection::All,
            security: Some(SecurityReport {
                enabled: true,
                key_encrypted: "abc".into(),
                groups: vec![SecurityGroup { name: "Admin".into(), level: 100, raw_flags: [100, 0, 0, 0, 0, 0, 0, 0] }],
                users: vec![SecurityUser {
                    id: 1,
                    name: "op".into(),
                    description: "Operator".into(),
                    password_hash: "0123456789abcdef0123456789abcdef01234567".into(),
                    has_password: true,
                    group: Some("Admin".into()),
                }],
                config: None,
                password_policy: Some(PasswordPolicy {
                    expire_after_days: 90,
                    max_attempts: 5,
                    min_length: 8,
                    compare_previous: 3,
                    min_uppercase: 1,
                    min_lowercase: 1,
                    min_digits_or_special: 1,
                }),
            }),
            security_target_flags: None,
            recipes: Some(RecipesReport {
                project_identifier: None,
                download_to: None,
                groups: vec![RecipeGroup {
                    stream_name: "UniqueName0".into(),
                    id: 1,
                    name: "Mix".into(),
                    label: Some("Mixtures".into()),
                    is_parison: false,
                    group_type: None,
                    send_mode: None,
                    access_rights: None,
                    recipe_control_id: None,
                    folder_id: None,
                    ingredients: vec![RecipeIngredient {
                        index: 0,
                        label_id: 10,
                        label: Some("Water".into()),
                        variable_id_str: None,
                        variable: None,
                        data_type: None,
                        min: None,
                        max: None,
                        editable: None,
                        sub_index: None,
                    }],
                    recipes: vec![Recipe {
                        id: 1,
                        name: "R1".into(),
                        label: None,
                        access_rights: None,
                        values: vec!["42".into()],
                    }],
                }],
                controls: vec![RecipeControl { name: "RC1".into(), is_parison: false, control_index: 0 }],
            }),
            data_logging: Some(DataLoggingReport {
                flush_time: "00:00".into(),
                start_of_day: "00:00".into(),
                groups: vec![DataLogGroup {
                    name: "Log1".into(),
                    sampling_type: "Periodic".into(),
                    deviation: 0.5,
                    trigger_condition: None,
                    trigger_variable: None,
                    status_variable: None,
                    interval_seconds: 10,
                    storage_type: "SRAM".into(),
                    ram_records: 500,
                    file_limit: "Days".into(),
                    num_days: 7,
                    num_files_to_keep: 10,
                }],
            }),
            alarms: None,
            backup_alarm_group: None,
            resources: None,
        };

        let json = serde_json::to_string(&original).expect("serialize VdzSubsystemsResult");
        let decoded: VdzSubsystemsResult = serde_json::from_str(&json).expect("deserialize VdzSubsystemsResult");
        assert_eq!(decoded, original);
    }
}
