//! `Vd63Backend`: cada proyecto abierto es una instancia normal de Vijeo-Frame (D2, inventario §12.10),
//! con una copia del proyecto en `Vijeo-Manager\MCP_TMP_*` ([`UiProject`]).
//!
//! El MCP no usa la API COM: por COM Vijeo trabaja en modo SoMachine (§12.9), la validación añade a cada
//! target una red SoMachine sin dirección (falso `Error 1331`) y `Save` la guarda. Aquí todo pasa por la
//! interfaz: menús, asistentes, el Navigator y Export Project para leer variables, paneles y acciones del
//! `.vxml`. El nombre del proyecto es sólo el de la entrada `.SwxCF` del `.vdz`: lo pone el MCP al empaquetar.

mod batch;
mod cache;
mod file_ops;
mod offline_ops;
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
use crate::ui_project::{NewTarget, Timeouts, UiProject};
use crate::{dataconv, drivers, feedback, probe, script, swx, toolchest, validate, vdz, xsd};

use cache::SwxCache;

pub(super) type Cfb = cfb::CompoundFile<std::io::Cursor<Vec<u8>>>;

/// Esquema público del XML de proyecto, relativo a `Vijeo-Frame`.
const PUBLIC_XSD: &str = r"XML\public.xsd";

/// Modelos que el asistente New Target muestra con otro nombre que el del catálogo (los dos de tablets se
/// llaman «Tablet» en `Models_Tablets`; el nombre del asistente sale de sus recursos). Visto con --probe-models.
const WIZARD_MODEL_NAMES: &[(&str, &str)] = &[("Model_Tablets", "Android"), ("Model_iOS", "iOS"), ("TARGET_HMI_P6", "Harmony P6 Box PN")];

/// Mínimo para abrir una copia: incluye actualizarla de versión.
const UI_OPEN_TIMEOUT: Duration = Duration::from_secs(180);

struct Instance {
    id: ProjectId,
    pid: u32,
    /// `None` cuando ya se cerró.
    ui: Mutex<Option<UiProject>>,
    /// Ruta del `.SwxCF` de la copia de trabajo (inmutable durante la vida de la instancia).
    swx_path: PathBuf,
    /// Carpeta de trabajo propia (exports); se borra al cerrar.
    work: PathBuf,
    path: Mutex<Option<PathBuf>>,
    name: Mutex<String>,
    /// Hay cambios que no están en el `.vdz` (la copia de trabajo se guarda tras cada operación).
    unsaved: AtomicBool,
    /// La UI de Vijeo tiene cambios en memoria aún no guardados en `.SwxCF` (p.ej. `defer_save=true` o `probe_node_command`).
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

    /// Ejecuta `f` con la instancia de Vijeo del proyecto (una operación a la vez).
    fn with_ui<R>(&self, op: &str, f: impl FnOnce(&mut UiProject) -> VijeoResult<R>) -> VijeoResult<R> {
        let mut guard = self.ui.lock().unwrap_or_else(|e| e.into_inner());
        let ui = guard.as_mut().ok_or(VijeoError::ProjectNotFound(self.id.0))?;
        if !ui.is_alive() {
            return Err(VijeoError::ServerCrashed {
                op: format!("{op}: Vijeo (PID {}) del proyecto {} ya no existe; ciérralo con project_close y vuelve a abrirlo", self.pid, self.id),
            });
        }
        f(ui)
    }

    /// Cierra Vijeo sin guardar y borra la copia de trabajo. Devuelve un aviso si quedó algo sin borrar.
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

/// Plaza reservada en el pool para una instancia que arranca; se libera al soltarla.
struct Slot<'a>(&'a Mutex<Pool>);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut pool = self.0.lock().unwrap_or_else(|e| e.into_inner());
        pool.starting = pool.starting.saturating_sub(1);
    }
}

pub struct Vd63Backend {
    inst: Installation,
    support: Support,
    /// `true` cuando se arranca sin instalación de Vijeo-Designer (sólo operaciones offline sobre `.vdz`).
    offline_only: bool,
    cfg: BackendConfig,
    caps: CapabilitySet,
    catalog: LazyCatalog,
    drivers: Vec<DriverInfo>,
    /// Fichero de `--probe-models` de esta instalación (`None` sin carpeta de caché).
    probe_cache: Option<PathBuf>,
    workspace: PathBuf,
    protected: Vec<PathBuf>,
    pool: Mutex<Pool>,
    /// Un arranque a la vez: varias instancias arrancando a la vez se estorban (diálogos, `Vijeo-Manager`).
    launching: Mutex<()>,
    next_id: AtomicU32,
    /// Índice cacheado de bibliotecas y piezas de la Toolchest (se carga la primera vez que hace falta).
    toolchest: OnceLock<toolchest::ToolchestIndex>,
    /// Caché en memoria acotada de `.SwxCF` para evitar descomprimir el mismo `.vdz` en lecturas seguidas.
    swx_cache: SwxCache,
}

/// `%PUBLIC%\Documents\Vijeo-Designer <x.y>\Vijeo-Manager`: proyectos reales del usuario.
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
        return Err(VijeoError::invalid(field, "debe ser la ruta absoluta de un .vdz"));
    }
    if !vdz.is_file() {
        return Err(VijeoError::invalid(field, format!("{} no existe", vdz.display())));
    }
    Ok(())
}

/// Resolución de una pantalla (`HMIDT351 (800x480)` → `800x480`).
fn display_resolution(display: &str) -> Option<String> {
    let inner = display.rsplit_once('(')?.1.strip_suffix(')')?;
    Some(inner.replace(' ', ""))
}

/// Deja sólo el target pedido (sin distinguir mayúsculas).
fn select_target(targets: Vec<TargetConfig>, target: Option<&str>) -> VijeoResult<Vec<TargetConfig>> {
    let Some(t) = target else { return Ok(targets) };
    let found: Vec<TargetConfig> = targets.into_iter().filter(|x| x.name.eq_ignore_ascii_case(t)).collect();
    if found.is_empty() {
        return Err(VijeoError::TargetNotFound(t.to_owned()));
    }
    Ok(found)
}

/// Cuenta errores y warnings de una compilación (de todo el proyecto o sólo de `target`).
fn build_result(lines: &[String], target: Option<&str>, duration_ms: u64, notes: Vec<String>) -> BuildResult {
    let log = feedback::parse(lines);
    let count = |m: &[BuildMessage], s| m.iter().filter(|x| x.severity == s).count() as i32;
    let (messages, (errors, warnings)) = match target {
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
    BuildResult { errors, warnings, duration_ms, messages, output: log.output, output_note: None, notes }
}

/// Pone `name` en el `<Project Name>` de un `.vxml` exportado de la copia `temp`.
fn rename_exported_project(xml: &str, temp: &str, name: &str) -> String {
    let attr = format!("Name=\"{temp}\"");
    match (xml.find("<Project"), xml.find(&attr)) {
        (Some(p), Some(a)) if a > p && !xml[p..a].contains('>') => {
            format!("{}Name=\"{}\"{}", &xml[..a], validate::xml_escape(name), &xml[a + attr.len()..])
        }
        _ => xml.to_owned(),
    }
}

/// Misma ruta, sin distinguir mayúsculas ni el tipo de barra.
fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\");
    norm(a).eq_ignore_ascii_case(&norm(b))
}

impl Vd63Backend {
    pub fn new(inst: &Installation, support: Support, cfg: &BackendConfig) -> VijeoResult<Self> {
        if !inst.frame_dir.join("Vijeo-Frame.exe").is_file() {
            return Err(VijeoError::NotInstalled(format!("no está Vijeo-Frame.exe en {}", inst.frame_dir.display())));
        }
        let probe_cache = cfg.cache_dir.clone().or_else(probe::default_dir).map(|d| probe::cache_file(&d, inst));
        let has_target_info = inst.frame_dir.join("TargetInfo").is_dir();
        let catalog = LazyCatalog::new(inst.clone(), cfg.cache_dir.clone());
        let workspace = workspace_dir(inst.product_version);
        let mut protected = vec![workspace.clone(), inst.root_dir()];
        protected.extend(cfg.protected_dirs.iter().cloned());

        // Menús, diálogos y formatos verificados sólo con 6.3.
        let gate = |caps: CapabilitySet, cap| match support {
            Support::Exact => caps.supported(cap),
            _ => caps.with(cap, CapabilityState::Gated { option: "versión no verificada: usa --vijeo-version para forzar el backend 6.3".into() }),
        };
        let mut caps = CapabilitySet::new();
        for cap in [
            Capability::ProjectLifecycle,
            Capability::TargetManage,
            Capability::Build,
            Capability::Reports,
            Capability::VariableLookup,
            // El formato de lo que se escribe sólo está verificado con 6.3.
            Capability::ConfigEdit,
            Capability::OfflineVariables,
            Capability::VdzFiles,
            Capability::VariableCsv,
            Capability::ScriptLint,
            Capability::PanelOpen,
            Capability::PanelCreate,
            Capability::EquipmentAdd,
            Capability::PanelManage,
            Capability::VariableImport,
            // Formato binario de los objetos y comandos del editor verificados con 6.3 (inventario §13.2).
            Capability::PanelObjects,
        ] {
            caps = gate(caps, cap);
        }
        // Herramientas y esquema de la propia instalación: valen para la versión que sea.
        caps = if inst.frame_dir.join(PUBLIC_XSD).is_file() {
            caps.supported(Capability::XmlValidate)
        } else {
            caps.unsupported(Capability::XmlValidate, format!("no está {PUBLIC_XSD} en la instalación"))
        };
        caps = if inst.frame_dir.join(dataconv::EXE).is_file() {
            caps.supported(Capability::DataConvert)
        } else {
            caps.unsupported(Capability::DataConvert, format!("no está {} en la instalación", dataconv::EXE))
        };
        caps = if has_target_info {
            caps.supported(Capability::ModelCatalog)
        } else {
            caps.unsupported(Capability::ModelCatalog, "no está la carpeta TargetInfo en la instalación")
        };
        // Sin catálogo no se sabe qué familia y modelo elegir en el asistente.
        if !has_target_info {
            caps = caps.unsupported(Capability::TargetManage, "sin catálogo de modelos no se pueden elegir los targets");
        }
        // Se lee del .vdz, sin Vijeo: no depende de que la versión esté verificada.
        caps = caps.supported(Capability::ProjectConfig);
        // Las piezas usan el formato de objetos de 6.3: sólo con esa versión.
        caps = if !toolchest::root(&inst.frame_dir).is_dir() {
            caps.unsupported(Capability::Toolchest, "no está la carpeta Toolchest en la instalación")
        } else {
            gate(caps, Capability::Toolchest)
        };
        let drivers = drivers::load(&inst.frame_dir);
        caps = match &drivers {
            Ok(d) if !d.is_empty() => caps.supported(Capability::DriverCatalog),
            Ok(_) => caps.unsupported(Capability::DriverCatalog, "no hay ningún *_PDL.dll en HMI IO"),
            Err(e) => caps.unsupported(Capability::DriverCatalog, format!("no se pudo leer HMI IO: {e}")),
        };
        Ok(Self {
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

    /// Crea un backend 6.3 en modo exclusivamente offline, sin requerir instalación de Vijeo-Designer en disco.
    ///
    /// Anuncia únicamente las capacidades que operan sobre ficheros `.vdz`/`.SwxCF` sin `frame_dir`
    /// (`ScriptLint` en modo estático de Rust) y desactiva `projects()`, `targets()`, `build()`, `catalog()` y `panels()`.
    pub fn new_offline(cfg: &BackendConfig) -> VijeoResult<Arc<dyn Backend>> {
        let inst = Installation {
            product_version: Version::new(6, 3, 0, 0),
            frame_dir: PathBuf::new(),
            registry_key: String::new(),
        };
        let catalog = LazyCatalog::new(inst.clone(), cfg.cache_dir.clone());
        let workspace = workspace_dir(inst.product_version);
        let protected = cfg.protected_dirs.clone();

        const OFFLINE_CAPS: &[Capability] = &[
            Capability::OfflineVariables,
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
        const REASON: &str = "Vijeo-Designer no está instalado (modo offline)";

        let mut caps = CapabilitySet::new();
        for cap in Capability::ALL {
            caps = if OFFLINE_CAPS.contains(&cap) {
                caps.supported(cap)
            } else {
                caps.unsupported(cap, REASON)
            };
        }

        Ok(Arc::new(Self {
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

    /// Limpia la caché en memoria de `.SwxCF` (útil para `--bench`).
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

    /// Reserva una instancia de Vijeo más (`--max-instances`) para `what`.
    fn reserve(&self, what: &str) -> VijeoResult<Slot<'_>> {
        let mut pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        let used = pool.map.len() + pool.starting;
        if used >= self.cfg.max_instances {
            return Err(VijeoError::Limit(format!(
                "{what} necesita una instancia de Vijeo más y ya hay {used} (máximo {}, --max-instances); cierra algún proyecto con project_close",
                self.cfg.max_instances
            )));
        }
        pool.starting += 1;
        Ok(Slot(&self.pool))
    }

    /// Nombre temporal libre en el workspace.
    fn temp_name(&self) -> VijeoResult<String> {
        let name = vdz::temp_project_name();
        if self.workspace.join(&name).exists() {
            return Err(VijeoError::Internal(format!("ya existe Vijeo-Manager\\{name}")));
        }
        Ok(name)
    }

    /// Arranca Vijeo con `start(carpeta de trabajo, nombre temporal, tiempos)` y registra el proyecto.
    fn launch(&self, path: Option<PathBuf>, name: String, start: impl FnOnce(&Path, &str, Timeouts) -> VijeoResult<UiProject>) -> VijeoResult<Arc<Instance>> {
        let _slot = self.reserve("abrir un proyecto")?;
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
        tracing::info!(project = %id, pid = inst.pid, "proyecto abierto");
        Ok(inst)
    }

    /// Quita el proyecto del pool y cierra su Vijeo.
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

    /// Targets de la copia de trabajo (lo último guardado por Vijeo: las operaciones del MCP guardan al terminar).
    fn read_project(&self, inst: &Instance, _op: &str) -> VijeoResult<Vec<TargetConfig>> {
        let mut c = self.swx_cache.open_swx(&inst.swx_path)?;
        let mut targets = swx::read_targets(&mut c, None);
        for t in &mut targets {
            t.hmi_type = t.model.as_deref().map(|m| self.hmi_type(m, t.resolution.as_deref()));
        }
        Ok(targets)
    }

    fn targets_of(&self, inst: &Instance) -> VijeoResult<Vec<TargetConfig>> {
        self.read_project(inst, "leer los targets")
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

    /// Lo que se pide al asistente para el modelo `resolved`.
    fn new_target(&self, name: &str, resolved: &ResolvedModel) -> VijeoResult<NewTarget> {
        let display = (!resolved.model.display_units.is_empty()).then(|| split_hmi_type(&resolved.hmi_type).1.map(str::to_owned)).flatten();
        let model = WIZARD_MODEL_NAMES
            .iter()
            .find(|(internal, _)| internal.eq_ignore_ascii_case(&resolved.model.internal_name))
            .map(|(_, shown)| (*shown).to_owned())
            .unwrap_or_else(|| resolved.model.name.clone());
        Ok(NewTarget { name: name.to_owned(), family: self.catalog_ref()?.family_name(&resolved.model), model, display })
    }

    /// Comprueba el target que acaba de crear el asistente (el que no estaba en `before`): le pone `name`
    /// si Vijeo no lo tomó y verifica modelo y pantalla.
    fn check_new_target(&self, inst: &Instance, before: &[String], name: &str, resolved: &ResolvedModel) -> VijeoResult<TargetInfo> {
        let targets = self.targets_of(inst)?;
        let new: Vec<&TargetConfig> = targets.iter().filter(|t| !before.iter().any(|b| b.eq_ignore_ascii_case(&t.name))).collect();
        let [t] = new.as_slice() else {
            let names: Vec<&str> = targets.iter().map(|t| t.name.as_str()).collect();
            return Err(VijeoError::Internal(format!("el asistente de Vijeo no creó el target (targets: {})", names.join(", "))));
        };
        let mut t = (*t).clone();
        if t.name != name {
            let got = inst.with_ui("poner el nombre del target", |u| u.rename_target(&t.name, name))?;
            if got != name {
                return Err(VijeoError::invalid("name", format!("Vijeo creó el target como «{}» y no aceptó «{name}»", t.name)));
            }
            t.name = got;
        }
        // El `Document` de los iPC no tiene las propiedades en el orden conocido y no da el modelo: no se
        // puede comprobar, pero Vijeo creó el target con lo elegido en el asistente (--probe-models).
        if t.model.is_none() {
            tracing::warn!(target = %t.name, model = %resolved.model.internal_name, "no se pudo leer el modelo del target nuevo en el .SwxCF: no se comprueba");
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
                    "Vijeo creó el target «{}» como {} ({}) en vez de {}",
                    t.name,
                    t.model.as_deref().unwrap_or("?"),
                    t.resolution.as_deref().unwrap_or("?"),
                    resolved.hmi_type
                ),
            ));
        }
        Ok(self.target_info(&t))
    }

    /// Proyecto nuevo (asistente New Project) con su primer target ya comprobado; todavía sin `.vdz`.
    fn launch_new(&self, name: &str, target: &str, resolved: &ResolvedModel) -> VijeoResult<Arc<Instance>> {
        let nt = self.new_target(target, resolved)?;
        let (frame, ws) = (self.inst.frame_dir.clone(), self.workspace.clone());
        let inst = self.launch(None, name.to_owned(), |_, temp, t| UiProject::create(&frame, &ws, temp, &nt, t))?;
        let mut check = self.check_new_target(&inst, &[], target, resolved);
        // En frío, el primer Save puede llegar antes de que Vijeo acabe de crear el proyecto y dejar el
        // `.SwxCF` sin el target (visto una vez con HMIG3U en --probe-models): se guarda otra vez y se mira.
        if matches!(check, Err(VijeoError::Internal(_))) && self.targets_of(&inst).is_ok_and(|t| t.is_empty()) {
            tracing::warn!("el proyecto nuevo se guardó sin targets: se guarda otra vez");
            check = inst.with_ui("project_new", |u| u.save()).and_then(|_| self.check_new_target(&inst, &[], target, resolved));
        }
        if let Err(e) = check {
            self.discard(&inst);
            return Err(e);
        }
        Ok(inst)
    }

    /// New Target con un modelo ya resuelto. Si el target no queda como se pidió, se deshace.
    fn add_resolved(&self, inst: &Instance, name: &str, resolved: &ResolvedModel) -> VijeoResult<TargetInfo> {
        let before: Vec<String> = self.targets_of(inst)?.into_iter().map(|t| t.name).collect();
        if before.len() >= validate::MAX_TARGETS {
            return Err(VijeoError::Limit(format!("el proyecto ya tiene {} targets (Vijeo admite {})", before.len(), validate::MAX_TARGETS)));
        }
        if before.iter().any(|x| x.eq_ignore_ascii_case(name)) {
            return Err(VijeoError::invalid("name", format!("ya existe un target «{name}»")));
        }
        let nt = self.new_target(name, resolved)?;
        inst.with_ui("New Target", |u| u.add_target(&nt))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        match self.check_new_target(inst, &before, name, resolved) {
            Ok(t) => Ok(t),
            Err(e) => {
                // Se deshace: el target nuevo es el que no estaba antes.
                if let Ok(ts) = self.targets_of(inst) {
                    for t in ts.iter().filter(|t| !before.iter().any(|b| b.eq_ignore_ascii_case(&t.name))) {
                        let _ = inst.with_ui("deshacer New Target", |u| u.delete_target(&t.name));
                    }
                }
                Err(e)
            }
        }
    }

    /// Carpetas temporales que quedaron de procesos que ya no existen: `M5DTemPHolder*` de Vijeo (las borra
    /// en su próximo arranque) y `MCP_TMP_<pid del MCP>_*` del MCP.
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
            id: if self.offline_only { "vd63-offline".into() } else { "vd63".into() },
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
    fn files(&self) -> Option<&dyn FileOps> {
        Some(self)
    }
    fn panels(&self) -> Option<&dyn PanelOps> {
        (!self.offline_only).then_some(self)
    }

    fn shutdown(&self) -> VijeoResult<()> {
        let all: Vec<Arc<Instance>> = std::mem::take(&mut self.pool.lock().unwrap_or_else(|e| e.into_inner()).map).into_values().collect();
        for inst in all {
            tracing::info!(project = %inst.id, "cerrando instancia (sin guardar)");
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

/// Factoría del backend 6.3.
pub struct Vd63Factory;

impl Vd63Factory {
    /// Crea un backend 6.3 en modo offline cuando no hay instalación de Vijeo-Designer en el equipo.
    pub fn create_offline(cfg: &BackendConfig) -> VijeoResult<Arc<dyn Backend>> {
        Vd63Backend::new_offline(cfg)
    }
}

impl BackendFactory for Vd63Factory {
    fn id(&self) -> &'static str {
        "vd63"
    }

    fn supports(&self, inst: &Installation) -> Support {
        let v = inst.product_version;
        match (v.major, v.minor) {
            (6, 3) => Support::Exact,
            (6, m) if m > 3 => Support::Compatible,
            _ => Support::No,
        }
    }

    fn create(&self, inst: &Installation, support: Support, cfg: &BackendConfig) -> VijeoResult<Arc<dyn Backend>> {
        Ok(Arc::new(Vd63Backend::new(inst, support, cfg)?))
    }
}

#[cfg(test)]
mod tests {
    use super::cache::unique_tmp_path;
    use super::project_ops::{find_screen, screen_path};
    use super::*;
    use crate::vxml;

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
        assert!(find(PanelKind::Base, "Motor").unwrap_err().contains("ambiguo"));
        assert_eq!(find(PanelKind::Popup, "motor"), Ok(1));
        assert!(find(PanelKind::Popup, "Start").unwrap_err().contains("hay: Motor"));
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
        assert!(backend.files().is_some());
        assert!(backend.reports().is_some());
        assert!(backend.variables().is_some());

        let expected_supported = [
            Capability::OfflineVariables,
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
            recipes: Some(RecipesReport {
                groups: vec![RecipeGroup {
                    stream_name: "UniqueName0".into(),
                    id: 1,
                    name: "Mix".into(),
                    label: Some("Mixtures".into()),
                    is_parison: false,
                    ingredients: vec![RecipeIngredient { index: 0, label_id: 10, label: Some("Water".into()) }],
                    recipes: vec![Recipe { id: 1, name: "R1".into(), label: None, values: vec!["42".into()] }],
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
        };

        let json = serde_json::to_string(&original).expect("serialize VdzSubsystemsResult");
        let decoded: VdzSubsystemsResult = serde_json::from_str(&json).expect("deserialize VdzSubsystemsResult");
        assert_eq!(decoded, original);
    }
}
