//! `Vd63Backend`: cada proyecto abierto es una instancia normal de Vijeo-Frame (D2, inventario §12.10),
//! con una copia del proyecto en `Vijeo-Manager\MCP_TMP_*` ([`UiProject`]).
//!
//! El MCP no usa la API COM: por COM Vijeo trabaja en modo SoMachine (§12.9), la validación añade a cada
//! target una red SoMachine sin dirección (falso `Error 1331`) y `Save` la guarda. Aquí todo pasa por la
//! interfaz: menús, asistentes, el Navigator y Export Project para leer variables, paneles y acciones del
//! `.vxml`. El nombre del proyecto es sólo el de la entrada `.SwxCF` del `.vdz`: lo pone el MCP al empaquetar.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, TryLockError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use vijeo_core::*;
use vijeo_ui::process;

use crate::catalog::{split_hmi_type, Catalog, LazyCatalog};
use crate::ui_project::{self, NewEquipment, NewTarget, Timeouts, UiProject};
use crate::{actions, dataconv, drivers, feedback, langdb, lint, objects, panel_ops, probe, reports, script, screens, swx, tagdb, toolchest, usage, validate, varcsv, vdz, vdz_validate, vxml, xsd};
use crate::widgets::build::{self, RefKind};

/// Caché acotada en memoria de bytes `.SwxCF` (ya descomprimidos de `.vdz` o leídos de disco),
/// indexada por `(ruta normalizada, tamaño, mtime)`. Evita descomprimir el mismo ZIP varias veces
/// en lecturas offline consecutivas.
const SWX_CACHE_CAP: usize = 6;

struct SwxCacheEntry {
    key: String,
    size: u64,
    mtime_nanos: u128,
    bytes: Arc<Vec<u8>>,
    last_used: u64,
}

#[derive(Default)]
struct SwxCache {
    entries: Mutex<Vec<SwxCacheEntry>>,
    clock: AtomicU64,
}

impl SwxCache {
    fn norm_key(path: &Path) -> String {
        path.to_string_lossy().replace('/', "\\").to_ascii_lowercase()
    }

    fn stamp(path: &Path) -> Option<(u64, u128)> {
        let meta = std::fs::metadata(path).ok()?;
        let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
        Some((meta.len(), mtime))
    }

    fn get_or_load(&self, path: &Path, loader: impl FnOnce(&Path) -> VijeoResult<Vec<u8>>) -> VijeoResult<Arc<Vec<u8>>> {
        let key = Self::norm_key(path);
        let stamp = Self::stamp(path);
        if let Some((size, mtime_nanos)) = stamp {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = entries.iter_mut().find(|e| e.key == key && e.size == size && e.mtime_nanos == mtime_nanos) {
                hit.last_used = self.clock.fetch_add(1, Ordering::Relaxed);
                return Ok(hit.bytes.clone());
            }
        }
        let bytes = Arc::new(loader(path)?);
        if let Some((size, mtime_nanos)) = stamp {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let tick = self.clock.fetch_add(1, Ordering::Relaxed);
            if let Some(existing) = entries.iter_mut().find(|e| e.key == key) {
                existing.size = size;
                existing.mtime_nanos = mtime_nanos;
                existing.bytes = bytes.clone();
                existing.last_used = tick;
            } else {
                if entries.len() >= SWX_CACHE_CAP {
                    if let Some((idx, _)) = entries.iter().enumerate().min_by_key(|(_, e)| e.last_used) {
                        entries.remove(idx);
                    }
                }
                entries.push(SwxCacheEntry { key, size, mtime_nanos, bytes: bytes.clone(), last_used: tick });
            }
        }
        Ok(bytes)
    }

    fn open_vdz(&self, vdz: &Path) -> VijeoResult<Cfb> {
        let bytes = self.get_or_load(vdz, vdz::read_swx_bytes)?;
        cfb::CompoundFile::open(Cursor::new(bytes.as_ref().clone()))
            .map_err(|e| VijeoError::io(vdz, format!("el .SwxCF dentro del .vdz no es un compound file válido: {e}")))
    }

    fn open_swx(&self, swx_path: &Path) -> VijeoResult<Cfb> {
        let bytes = self.get_or_load(swx_path, |p| std::fs::read(p).map_err(|e| VijeoError::io(p, e)))?;
        cfb::CompoundFile::open(Cursor::new(bytes.as_ref().clone()))
            .map_err(|e| VijeoError::io(swx_path, format!("no es un compound file válido: {e}")))
    }

    fn invalidate(&self, path: &Path) {
        let key = Self::norm_key(path);
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|e| e.key != key);
    }
}

/// Nombre temporal único junto a `dest` (`<dest>.mcp-tmp-<pid>-<n>`) para evitar colisiones concurrentes.
fn unique_tmp_path(dest: &Path) -> PathBuf {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let base = dest.file_name().unwrap_or_default().to_string_lossy();
    dest.with_file_name(format!("{base}.mcp-tmp-{}-{n}", std::process::id()))
}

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

    /// Prueba un modelo: crea un proyecto con él si no hay ninguno (`project`), o le añade un target y lo
    /// borra. Tras un error que no sea del modelo, el proyecto se descarta: puede haber quedado a medias.
    fn probe_one(&self, project: &mut Option<Arc<Instance>>, m: &ModelInfo) -> ModelProbe {
        const PROJECT: &str = "MCP_PROBE";
        const BASE: &str = "Base";
        const TRIAL: &str = "Prueba";
        let resolved = ResolvedModel { model: m.clone(), hmi_type: m.hmi_type.clone() };
        let t0 = Instant::now();
        let r = match project.clone() {
            None => self.launch_new(PROJECT, BASE, &resolved).map(|inst| *project = Some(inst)),
            Some(inst) => self.add_resolved(&inst, TRIAL, &resolved).and_then(|_| {
                // Si no se puede borrar, el modelo sí se creó: sólo se descarta el proyecto.
                if let Err(e) = inst.with_ui("borrar el target de prueba", |u| u.delete_target(TRIAL)) {
                    tracing::warn!(model = %m.internal_name, "no se pudo borrar el target de prueba: {e}");
                    self.discard(&inst);
                    *project = None;
                }
                Ok(())
            }),
        };
        let (outcome, detail) = match r {
            Ok(()) => (ProbeOutcome::Created, None),
            // Vijeo no ofrece el modelo, crea otro o lo rechaza con un aviso.
            Err(e @ (VijeoError::InvalidArgument { .. } | VijeoError::ModalDialog { .. })) => {
                if matches!(e, VijeoError::ModalDialog { .. }) {
                    self.drop_probe_project(project);
                }
                (ProbeOutcome::Rejected, Some(e.to_string()))
            }
            Err(e) => {
                self.drop_probe_project(project);
                (ProbeOutcome::Failed, Some(e.to_string()))
            }
        };
        ModelProbe { internal_name: m.internal_name.clone(), hmi_type: m.hmi_type.clone(), outcome, detail, duration_ms: t0.elapsed().as_millis() as u64 }
    }

    fn drop_probe_project(&self, project: &mut Option<Arc<Instance>>) {
        if let Some(inst) = project.take() {
            self.discard(&inst);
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
            id: "vd63".into(),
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
        Some(self)
    }
    fn targets(&self) -> Option<&dyn TargetOps> {
        Some(self)
    }
    fn build(&self) -> Option<&dyn BuildOps> {
        Some(self)
    }
    fn reports(&self) -> Option<&dyn ReportOps> {
        Some(self)
    }
    fn variables(&self) -> Option<&dyn VariableOps> {
        Some(self)
    }
    fn catalog(&self) -> Option<&dyn CatalogOps> {
        Some(self)
    }
    fn config(&self) -> Option<&dyn ConfigOps> {
        Some(self)
    }
    fn files(&self) -> Option<&dyn FileOps> {
        Some(self)
    }
    fn panels(&self) -> Option<&dyn PanelOps> {
        Some(self)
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

impl ProjectOps for Vd63Backend {
    fn new_project(&self, name: &str, save_as: &Path, overwrite: bool, target: &str, model: &ModelSelector) -> VijeoResult<ProjectInfo> {
        self.require(Capability::ProjectLifecycle)?;
        self.require(Capability::TargetManage)?;
        validate::name("name", name)?;
        validate::name("target.name", target)?;
        let dest = validate::vdz_path("save_as", save_as, &self.protected)?;
        if dest.exists() && !overwrite {
            return Err(VijeoError::invalid("save_as", format!("{} ya existe (usa overwrite=true para reemplazarlo)", dest.display())));
        }
        if !dest.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid("save_as", "la carpeta de destino no existe"));
        }
        let resolved = self.catalog_ref()?.resolve(model)?;
        report_progress(1, 3, "Creando proyecto en Vijeo-Designer...");
        let inst = self.launch_new(name, target, &resolved)?;
        report_progress(2, 3, "Empaquetando .vdz...");
        let finish = (|| {
            inst.with_ui("project_save", |u| u.package(&dest, name))?;
            self.swx_cache.invalidate(&dest);
            *inst.path.lock().unwrap_or_else(|e| e.into_inner()) = Some(dest.clone());
            Ok(())
        })();
        if let Err(e) = finish {
            self.discard(&inst);
            return Err(e);
        }
        report_progress(3, 3, "Proyecto creado");
        let mut info = self.info_of(&inst)?;
        info.notes = saved_notes(&dest, name);
        info.notes.push(
            "queda abierto en el MCP (copia de trabajo temporal Vijeo-Manager\\MCP_TMP_*, que en la lista de Vijeo sale con ese nombre y se borra con project_close)".into(),
        );
        Ok(info)
    }

    fn open(&self, vdz: &Path) -> VijeoResult<ProjectInfo> {
        self.require(Capability::ProjectLifecycle)?;
        let path = validate::vdz_path("path", vdz, &self.protected)?;
        if !path.is_file() {
            return Err(VijeoError::invalid("path", format!("{} no existe", path.display())));
        }
        let name = swx::project_name(&path)?;
        report_progress(1, 3, "Abriendo proyecto en Vijeo-Designer...");
        let (frame, ws, src) = (self.inst.frame_dir.clone(), self.workspace.clone(), path.clone());
        let inst = self.launch(Some(path), name, |work, temp, t| UiProject::open(&frame, &ws, &src, work, temp, t))?;
        report_progress(2, 3, "Leyendo targets del proyecto...");
        let mut info = self.info_of(&inst)?;
        info.notes = inst.with_ui("project_open", |u| Ok(u.notes().to_vec()))?;
        report_progress(3, 3, "Proyecto abierto");
        Ok(info)
    }

    fn save(&self, p: ProjectId, to: Option<&Path>, overwrite: bool) -> VijeoResult<ProjectInfo> {
        self.require(Capability::ProjectLifecycle)?;
        let inst = self.get(p)?;
        let current = inst.path();
        let dest = match to {
            Some(t) => {
                let d = validate::vdz_path("save_as", t, &self.protected)?;
                let same = current.as_deref().is_some_and(|c| c.to_string_lossy().eq_ignore_ascii_case(&d.to_string_lossy()));
                if d.exists() && !same && !overwrite {
                    return Err(VijeoError::invalid("save_as", format!("{} ya existe (usa overwrite=true para reemplazarlo)", d.display())));
                }
                d
            }
            None => current.ok_or_else(|| VijeoError::invalid("save_as", "el proyecto no tiene ruta todavía: indica save_as"))?,
        };
        // Revalida por si la ruta actual vino de otra configuración.
        validate::vdz_path("save_as", &dest, &self.protected)?;
        if !dest.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid("save_as", format!("la carpeta de {} no existe", dest.display())));
        }
        let name = inst.name();
        report_progress(1, 2, "Guardando y empaquetando .vdz...");
        inst.with_ui("project_save", |u| {
            // Lo que el usuario haya cambiado a mano en la ventana de Vijeo también se guarda.
            u.save()?;
            u.package(&dest, &name)
        })?;
        inst.clear_needs_ui_sync();
        self.swx_cache.invalidate(&inst.swx_path);
        self.swx_cache.invalidate(&dest);
        let notes = saved_notes(&dest, &name);
        *inst.path.lock().unwrap_or_else(|e| e.into_inner()) = Some(dest);
        inst.unsaved.store(false, Ordering::SeqCst);
        let mut info = self.info_of(&inst)?;
        info.notes = notes;
        report_progress(2, 2, "Proyecto guardado");
        Ok(info)
    }

    fn close(&self, p: ProjectId, discard: bool) -> VijeoResult<()> {
        let inst = self.get(p)?;
        // Sólo cuenta lo que cambió el MCP: lo editado a mano en la ventana de Vijeo no se detecta.
        if !discard && inst.unsaved.load(Ordering::SeqCst) {
            return Err(VijeoError::Refused("el proyecto tiene cambios sin guardar: guárdalo con project_save o ciérralo con discard=true".into()));
        }
        self.discard(&inst);
        Ok(())
    }

    fn info(&self, p: ProjectId) -> VijeoResult<ProjectInfo> {
        let inst = self.get(p)?;
        self.info_of(&inst)
    }

    fn list(&self) -> Vec<ProjectSummary> {
        self.pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map
            .values()
            .map(|i| ProjectSummary { id: i.id, name: i.name(), path: i.path(), pid: Some(i.pid) })
            .collect()
    }

    fn rename(&self, p: ProjectId, name: &str) -> VijeoResult<ProjectInfo> {
        self.require(Capability::ProjectLifecycle)?;
        validate::name("name", name)?;
        let inst = self.get(p)?;
        // El nombre sólo existe en el .vdz (la entrada .SwxCF): se aplica al guardar.
        if inst.name() != name {
            *inst.name.lock().unwrap_or_else(|e| e.into_inner()) = name.to_owned();
            inst.mark_unsaved();
        }
        self.info_of(&inst)
    }

    fn show_in_vijeo(&self, path: Option<&Path>, project: Option<ProjectId>) -> VijeoResult<ShownProject> {
        self.require(Capability::ProjectLifecycle)?;
        let mut notes = Vec::new();
        let (field, vdz) = match (path, project) {
            (Some(p), None) => ("path", p.to_path_buf()),
            (None, Some(id)) => {
                let inst = self.get(id)?;
                let p = inst.path().ok_or_else(|| VijeoError::invalid("project", "el proyecto no tiene .vdz todavía: guárdalo con project_save"))?;
                if inst.unsaved.load(Ordering::SeqCst) {
                    notes.push("el proyecto tiene cambios del MCP sin guardar, que no están en el .vdz (project_save antes para verlos)".to_owned());
                }
                ("project", p)
            }
            _ => return Err(VijeoError::invalid("path", "indica path (un .vdz) o project (un proyecto abierto), uno de los dos")),
        };
        let vdz = validate::vdz_path(field, &vdz, &self.protected)?;
        if !vdz.is_file() {
            return Err(VijeoError::invalid(field, format!("{} no existe", vdz.display())));
        }
        let name = swx::project_name(&vdz)?;
        if self.workspace.join(&name).exists() {
            return Err(VijeoError::Refused(format!(
                "Vijeo ya tiene un proyecto «{name}» en su lista (Vijeo-Manager): al importar éste preguntaría si reemplazarlo. \
                 Ábrelo desde Vijeo si es el mismo, o cambia el nombre (project_open + project_rename + project_save) y vuelve a intentarlo"
            )));
        }
        let exe = self.inst.frame_dir.join("Vijeo-Frame.exe");
        let pid = vijeo_ui::process::launch_detached(&exe, &[std::ffi::OsStr::new("/Import"), vdz.as_os_str()])?;
        notes.insert(0, format!("Vijeo importa el proyecto a su lista de proyectos como «{name}» y lo abre en una ventana nueva, que es del usuario: el MCP no la controla ni la cierra"));
        notes.push("lo que se cambie y guarde en esa ventana queda en la lista de Vijeo (Vijeo-Manager), no en el .vdz".to_owned());
        Ok(ShownProject { path: vdz, name, pid, notes })
    }
}

/// Notas de un proyecto recién guardado en un `.vdz`: dónde está y que Vijeo no lo lista hasta abrirlo.
fn saved_notes(dest: &Path, name: &str) -> Vec<String> {
    vec![format!(
        "el proyecto «{name}» está en {}: Vijeo no lo muestra en su lista de proyectos (Vijeo-Manager) hasta abrir ese .vdz; \
         project_show_in_vijeo lo abre en Vijeo para el usuario",
        dest.display()
    )]
}

impl TargetOps for Vd63Backend {
    fn list(&self, p: ProjectId) -> VijeoResult<Vec<TargetInfo>> {
        self.require(Capability::TargetManage)?;
        let inst = self.get(p)?;
        Ok(self.targets_of(&inst)?.iter().map(|t| self.target_info(t)).collect())
    }

    fn add(&self, p: ProjectId, name: &str, model: &ModelSelector) -> VijeoResult<TargetInfo> {
        self.require(Capability::TargetManage)?;
        validate::name("name", name)?;
        let resolved = self.catalog_ref()?.resolve(model)?;
        let inst = self.get(p)?;
        self.add_resolved(&inst, name, &resolved)
    }

    fn delete(&self, p: ProjectId, target: &str) -> VijeoResult<()> {
        self.require(Capability::TargetManage)?;
        let inst = self.get(p)?;
        let t = select_target(self.targets_of(&inst)?, Some(target))?.remove(0);
        inst.with_ui("Delete Target", |u| u.delete_target(&t.name))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        Ok(())
    }

    fn rename(&self, p: ProjectId, target: &str, new_name: &str) -> VijeoResult<TargetInfo> {
        self.require(Capability::TargetManage)?;
        validate::name("new_name", new_name)?;
        let inst = self.get(p)?;
        let targets = self.targets_of(&inst)?;
        let old = select_target(targets.clone(), Some(target))?.remove(0);
        if old.name == new_name {
            return Ok(self.target_info(&old));
        }
        if targets.iter().any(|x| x.name != old.name && x.name.eq_ignore_ascii_case(new_name)) {
            return Err(VijeoError::invalid("new_name", format!("ya existe un target «{new_name}»")));
        }
        let got = inst.with_ui("Rename Target", |u| u.rename_target(&old.name, new_name))?;
        self.swx_cache.invalidate(&inst.swx_path);
        if got != new_name {
            return Err(VijeoError::invalid("new_name", format!("Vijeo dejó el nombre «{got}» en vez de «{new_name}»")));
        }
        inst.mark_unsaved();
        let t = select_target(self.targets_of(&inst)?, Some(new_name))?.remove(0);
        Ok(self.target_info(&t))
    }

    fn open_panel(&self, p: ProjectId, target: &str, panel: &str) -> VijeoResult<PanelRef> {
        self.require(Capability::PanelOpen)?;
        let (inst, t, found) = self.resolve_panel(p, target, panel, "panel")?;
        let path = panel_path(&found);
        inst.with_ui("abrir el panel", |u| u.open_panel(&t, &path))?;
        Ok(found)
    }

    fn create_panel(&self, p: ProjectId, target: &str, kind: PanelKind, name: Option<&str>) -> VijeoResult<CreatedPanel> {
        self.require(Capability::PanelCreate)?;
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        if let Some(n) = name {
            validate::identifier("name", n)?;
        }
        let inst = self.get(p)?;
        let t = select_target(self.targets_of(&inst)?, Some(target))?.remove(0).name;
        let popup = kind == PanelKind::Popup;
        if let Some(n) = name {
            let (_, existing) = self.swx_screens_of_target(&inst, &t)?;
            if let Some(s) = existing.iter().find(|s| s.popup == popup && s.name.eq_ignore_ascii_case(n)) {
                return Err(VijeoError::invalid("name", format!("ya hay {} con ese nombre: {}", kind_label(kind), screen_path(kind, &s.path))));
            }
        }
        let (panel_id, got) = inst.with_ui("crear el panel", |u| u.new_panel(&t, name, popup))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        Ok(CreatedPanel { path: screen_path(kind, &got), name: got, panel_id })
    }

    fn add_equipment(&self, req: &EquipmentAddRequest) -> VijeoResult<EquipmentAddResult> {
        self.require(Capability::EquipmentAdd)?;
        let opt = |s: &Option<String>| s.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let (name, driver_name) = (opt(&req.name), opt(&req.driver_name));
        for (field, v) in [("name", &name), ("driver_name", &driver_name)] {
            if let Some(v) = v {
                validate::identifier(field, v)?;
            }
        }
        let driver = req.driver.trim();
        if driver.is_empty() {
            return Err(VijeoError::invalid("driver", "no puede estar vacío"));
        }
        let ip = match opt(&req.ip_address) {
            Some(s) => Some(s.parse::<std::net::Ipv4Addr>().map_err(|_| VijeoError::invalid("ip_address", format!("«{s}» no es una IPv4")))?.octets()),
            None => None,
        };
        let inst = self.get(req.project)?;
        let t = select_target(self.targets_of(&inst)?, Some(&req.target))?.remove(0);
        if let Some(n) = &name {
            if let Some(d) = t.drivers.iter().find(|d| d.equipment.iter().any(|e| e.name.eq_ignore_ascii_case(n))) {
                return Err(VijeoError::invalid("name", format!("ya hay un equipo «{n}» (driver «{}»)", d.name)));
            }
        }
        let existing = t.drivers.iter().find(|d| d.name.eq_ignore_ascii_case(driver)).map(|d| d.name.clone());
        if let (Some(e), Some(_)) = (&existing, &driver_name) {
            return Err(VijeoError::invalid("driver_name", format!("«{e}» ya existe: driver_name sólo sirve al crear un driver")));
        }
        if let Some(n) = &driver_name {
            if t.drivers.iter().any(|d| d.name.eq_ignore_ascii_case(n)) {
                return Err(VijeoError::invalid("driver_name", format!("ya hay un driver «{n}»")));
            }
        }
        let spec = NewEquipment {
            existing_driver: existing.clone(),
            manufacturer: opt(&req.manufacturer).unwrap_or_else(|| "Schneider Electric Industries SAS".into()),
            driver: driver.to_owned(),
            equipment_type: opt(&req.equipment_type),
            driver_name,
            name,
            ip,
            unit_id: req.unit_id,
        };
        let (drv, eq) = inst.with_ui("añadir el equipo", |u| u.add_equipment(&t.name, &spec))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        let after = select_target(self.targets_of(&inst)?, Some(&t.name))?.remove(0);
        let config = after.drivers.into_iter().find(|d| d.name.eq_ignore_ascii_case(&drv)).ok_or_else(|| VijeoError::Internal(format!("el driver «{drv}» no aparece en la configuración del proyecto")))?;
        let mut notes = Vec::new();
        if existing.is_none() {
            notes.push("el driver nuevo quedó con su configuración por defecto (puerto serie, velocidad…): cámbiala en Vijeo si hace falta".into());
        }
        notes.push("el proyecto queda con cambios sin guardar en el .vdz: project_save para conservarlos".into());
        Ok(EquipmentAddResult { target: t.name, created_driver: existing.is_none(), equipment: eq, driver: config, notes })
    }

    fn rename_panel(&self, p: ProjectId, target: &str, kind: PanelKind, panel: &str, new_name: &str) -> VijeoResult<RenamedPanel> {
        self.require(Capability::PanelManage)?;
        let new = new_name.trim();
        validate::identifier("new_name", new)?;
        let inst = self.get(p)?;
        let t = select_target(self.targets_of(&inst)?, Some(target))?.remove(0).name;
        let (_, screens) = self.swx_screens_of_target(&inst, &t)?;
        let s = find_screen(&screens, kind, panel)?;
        if s.name == new {
            return Err(VijeoError::invalid("new_name", format!("«{}» ya se llama así", screen_path(kind, &s.path))));
        }
        if let Some(o) = screens.iter().find(|o| o.popup == s.popup && o.path != s.path && o.name.eq_ignore_ascii_case(new)) {
            return Err(VijeoError::invalid("new_name", format!("ya hay {} con ese nombre: {}", kind_label(kind), screen_path(kind, &o.path))));
        }
        let got = inst.with_ui("renombrar la pantalla", |u| u.rename_screen(&t, s.popup, &s.path, new))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        let path = match s.path.rsplit_once('\\') {
            Some((folder, _)) => format!("{folder}\\{got}"),
            None => got.clone(),
        };
        let notes = vec![
            "las acciones que abren la pantalla (cambiar de panel, abrir/cerrar el popup, panel inicial) guardan su id, que no cambia: siguen valiendo".into(),
            "el proyecto queda con cambios sin guardar en el .vdz: project_save para conservarlos".into(),
        ];
        Ok(RenamedPanel { target: t, kind, old_path: screen_path(kind, &s.path), path: screen_path(kind, &path), name: got, id: s.number, notes })
    }

    fn delete_panel(&self, p: ProjectId, target: &str, kind: PanelKind, panel: &str, force: bool) -> VijeoResult<DeletedPanel> {
        self.require(Capability::PanelManage)?;
        let inst = self.get(p)?;
        let t = select_target(self.targets_of(&inst)?, Some(target))?.remove(0).name;
        let (target_idx, screens) = self.swx_screens_of_target(&inst, &t)?;
        let s = find_screen(&screens, kind, panel)?;
        let path = screen_path(kind, &s.path);
        if !s.popup && screens.iter().filter(|o| !o.popup).count() == 1 {
            return Err(VijeoError::invalid("panel", format!("«{path}» es el único panel base del target")));
        }
        let ids: Vec<u32> = s.panel_ids.iter().filter_map(|id| id.strip_prefix('P').and_then(|n| n.parse::<u32>().ok())).collect();
        let refs = {
            let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
            screens::panel_id_references(&mut cfb, target_idx, &ids)
        };
        if !refs.is_empty() && !force {
            return Err(VijeoError::invalid(
                "panel",
                format!(
                    "«{path}» se usa en {} sitio(s): {}. Cambia esas referencias antes, o borra con force: true y quedarán sin destino (project_build da el error 2010 «invalid selection» en cada una)",
                    refs.len(),
                    refs.join("; ")
                ),
            ));
        }
        inst.with_ui("borrar la pantalla", |u| u.delete_screen(&t, s.popup, &s.path))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        let mut notes = Vec::new();
        if !refs.is_empty() {
            notes.push("quedaron referencias sin destino (dangling_references): cámbialas con panel_edit; project_build da el error 2010 «invalid selection» en cada una".into());
        }
        notes.push("los scripts que cambian de pantalla escribiendo un número (_CurPanelID…) no se comprueban".into());
        notes.push("el proyecto queda con cambios sin guardar en el .vdz: project_save para conservarlos".into());
        Ok(DeletedPanel { target: t, kind, path, dangling_references: refs, notes })
    }
}

/// Ruta de una pantalla como la muestran las herramientas: `BP:\Carpeta\Panel` o, en los popups, `Carpeta\Ventana`.
fn screen_path(kind: PanelKind, path: &str) -> String {
    match kind {
        PanelKind::Base => format!("BP:\\{path}"),
        PanelKind::Popup => path.to_owned(),
    }
}

fn kind_label(kind: PanelKind) -> &'static str {
    match kind {
        PanelKind::Base => "un panel base",
        PanelKind::Popup => "una ventana emergente",
    }
}

/// Pantalla del tipo `kind` por su ruta (`BP:\Carpeta\Panel`, `Carpeta\Panel`; en los popups, `Carpeta\Ventana`)
/// o por su nombre si no hay otra igual.
fn find_screen(screens: &[vxml::Screen], kind: PanelKind, want: &str) -> VijeoResult<vxml::Screen> {
    let popup = kind == PanelKind::Popup;
    let mut w = want.trim();
    if !popup && w.len() >= 3 && w[..3].eq_ignore_ascii_case("BP:") {
        w = &w[3..];
    }
    let w = w.trim_matches('\\');
    let all: Vec<&vxml::Screen> = screens.iter().filter(|s| s.popup == popup).collect();
    if let Some(s) = all.iter().find(|s| s.path.eq_ignore_ascii_case(w)) {
        return Ok((*s).clone());
    }
    let by_name: Vec<&&vxml::Screen> = all.iter().filter(|s| s.name.eq_ignore_ascii_case(w)).collect();
    match by_name.as_slice() {
        [s] => Ok((**s).clone()),
        [] if all.is_empty() => Err(VijeoError::invalid("panel", format!("«{want}» no es {}: el target no tiene ninguna", kind_label(kind)))),
        [] => Err(VijeoError::invalid(
            "panel",
            format!("«{want}» no es {} (hay: {})", kind_label(kind), all.iter().map(|s| screen_path(kind, &s.path)).collect::<Vec<_>>().join(", ")),
        )),
        many => Err(VijeoError::invalid("panel", format!("«{want}» es ambiguo, usa la ruta: {}", many.iter().map(|s| screen_path(kind, &s.path)).collect::<Vec<_>>().join(", ")))),
    }
}

/// Ruta de un panel base sin `BP:\` (`Carpeta\Panel`), como la usa el Navigator.
fn panel_path(r: &PanelRef) -> String {
    r.path.trim_start_matches("BP:\\").to_owned()
}

/// PanelID como texto (`P2` → `2`, `P10001` → `10001`) de un panel base («cambiar de panel») o de una ventana
/// emergente (abrir/cerrar popup), buscado por ruta (`Carpeta\Panel`; en los popups `Carpeta\Ventana\Panel`) o por
/// nombre si no hay otro igual. Un popup también se encuentra por el nombre de su ventana si ésta tiene un solo panel.
fn find_panel(ids: &[vxml::PanelId], kind: RefKind, want: &str) -> Result<String, String> {
    let (group, what) = match kind {
        RefKind::Base => ("Base Panels", "un panel base"),
        RefKind::Popup => ("Popup Windows", "un panel de ventana emergente"),
        RefKind::Script => return Err("find_panel no busca scripts".into()),
    };
    let w = want.trim();
    let w = if kind == RefKind::Base { w.trim_start_matches("BP:").trim_start_matches("bp:") } else { w }.trim_matches('\\');
    let all: Vec<&vxml::PanelId> = ids.iter().filter(|p| p.group == group).collect();
    let unique = |f: &dyn Fn(&vxml::PanelId) -> bool| {
        let m: Vec<&vxml::PanelId> = all.iter().copied().filter(|p| f(p)).collect();
        (m.len() == 1).then(|| m[0])
    };
    let hit = all
        .iter()
        .copied()
        .find(|p| p.path.eq_ignore_ascii_case(w))
        .or_else(|| unique(&|p| p.name.eq_ignore_ascii_case(w)))
        .or_else(|| unique(&|p| !p.window.is_empty() && p.window.eq_ignore_ascii_case(w)));
    match hit {
        Some(p) => p.id.strip_prefix('P').map(str::to_owned).ok_or_else(|| format!("id de panel inesperado «{}»", p.id)),
        None if all.is_empty() => Err(format!("«{want}» no es {what}: el target no tiene ninguna")),
        None => Err(format!("«{want}» no es {what} (hay: {})", all.iter().map(|p| p.path.as_str()).collect::<Vec<_>>().join(", "))),
    }
}

/// Referencias de las acciones: paneles por su id ([`find_panel`]) y scripts por su Java ya compilado.
fn resolve_ref(ids: &[vxml::PanelId], compiled: &BTreeMap<String, String>, kind: RefKind, want: &str) -> Result<String, String> {
    match kind {
        RefKind::Script => compiled.get(want).cloned().ok_or_else(|| "script sin compilar".to_owned()),
        _ => find_panel(ids, kind, want),
    }
}

fn uses_change_panel(l: &[SwitchAction]) -> bool {
    build::uses_panels(l)
}

/// El portapapeles es uno para todo el sistema: una operación de objetos a la vez.
static CLIPBOARD: Mutex<()> = Mutex::new(());

fn clip_error(e: String) -> VijeoError {
    VijeoError::Internal(format!("no se entendió el contenido del portapapeles de Vijeo: {e}"))
}

/// Comprueba que existen `vars` entre las variables `known` del target (del XML). Las del sistema (`_CurPanelID`…)
/// no salen en el XML y los índices de matriz (`Var[3]`) no se comprueban.
fn check_variables(known: &[String], vars: &[String], target: &str) -> VijeoResult<()> {
    let exists = |v: &str| known.iter().any(|k| *k == v.split('[').next().unwrap_or(v));
    let missing: Vec<String> = vars
        .iter()
        .filter(|v| !v.starts_with('_') && !exists(v))
        .map(|v| match known.iter().find(|k| k.eq_ignore_ascii_case(v)) {
            Some(k) => format!("{v} (¿{k}?)"),
            None => v.to_string(),
        })
        .collect();
    if !missing.is_empty() {
        return Err(VijeoError::invalid("variables", format!("no existen en «{target}»: {} (vdz_variable_list las lista)", missing.join(", "))));
    }
    Ok(())
}

fn read_clip(raw: Option<Vec<u8>>) -> VijeoResult<Option<objects::Clip>> {
    raw.map(|b| objects::Clip::from_bytes(&b).map_err(clip_error)).transpose()
}

impl Vd63Backend {
    /// Pantallas del target `target` leídas directamente del `.SwxCF` (sin Export Project `.vxml`),
    /// en el mismo formato que `vxml::screens` (un `Screen` por panel base y uno por ventana popup).
    fn swx_screens_of_target(&self, inst: &Instance, target: &str) -> VijeoResult<(usize, Vec<vxml::Screen>)> {
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, Some(target))?;
        let raw = screens::list_screens(&mut cfb, k, false);
        let mut out = Vec::new();
        let mut popups: BTreeMap<String, vxml::Screen> = BTreeMap::new();
        for s in raw {
            match s.group {
                screens::BASE => {
                    out.push(vxml::Screen {
                        popup: false,
                        path: s.path(),
                        name: s.name.clone(),
                        number: s.id,
                        panel_ids: vec![format!("P{}", s.id)],
                    });
                }
                screens::POPUP => {
                    if let Some((wname, wid)) = &s.window {
                        let mut parts = s.folders.clone();
                        parts.push(wname.clone());
                        let wpath = parts.join("\\");
                        let key = wpath.to_ascii_lowercase();
                        let entry = popups.entry(key).or_insert_with(|| vxml::Screen {
                            popup: true,
                            path: wpath,
                            name: wname.clone(),
                            number: *wid,
                            panel_ids: Vec::new(),
                        });
                        entry.panel_ids.push(format!("P{}", s.id));
                    }
                }
                _ => {}
            }
        }
        out.extend(popups.into_values());
        Ok((k, out))
    }

    /// Todos los `PanelId` (paneles base y popups) del target leídos directamente del `.SwxCF`.
    fn swx_panel_ids(&self, inst: &Instance, target: &str) -> VijeoResult<Vec<vxml::PanelId>> {
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, Some(target))?;
        Ok(screens::list_screens(&mut cfb, k, false)
            .into_iter()
            .map(|s| vxml::PanelId {
                group: s.group.to_owned(),
                path: s.path(),
                name: s.name.clone(),
                window: s.window.map(|(w, _)| w).unwrap_or_default(),
                id: format!("P{}", s.id),
            })
            .collect())
    }

    /// Nombres de todas las variables (incluyendo miembros de estructuras) del target leídos de `TagDatabase`.
    fn swx_variable_names(&self, inst: &Instance, target: &str) -> VijeoResult<Vec<String>> {
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        let (db, _) = read_tagdb(&mut cfb, Some(target))?;
        Ok(db.variables(target, true, true).into_iter().map(|v| v.name).collect())
    }

    /// Proyecto, nombre real del target y panel base (leído del `.SwxCF`, sin Export Project).
    /// `field` es el argumento que da el panel, para el error.
    fn resolve_panel(&self, p: ProjectId, target: &str, panel: &str, field: &str) -> VijeoResult<(Arc<Instance>, String, PanelRef)> {
        let inst = self.get(p)?;
        let t = select_target(self.targets_of(&inst)?, Some(target))?.remove(0);
        let want = panel.trim().trim_start_matches("BP:").trim_start_matches("bp:").trim_matches('\\').to_lowercase();
        let (_, all_screens) = self.swx_screens_of_target(&inst, &t.name)?;
        let panels: Vec<PanelRef> = all_screens
            .into_iter()
            .filter(|s| !s.popup)
            .map(|s| PanelRef { path: format!("BP:\\{}", s.path) })
            .collect();
        let found = panels.iter().find(|r| r.path.trim_start_matches("BP:\\").eq_ignore_ascii_case(&want)).or_else(|| {
            // Sólo el nombre, si no hay otro igual en otra carpeta.
            let by_name: Vec<&PanelRef> = panels.iter().filter(|r| r.path.rsplit('\\').next().is_some_and(|n| n.eq_ignore_ascii_case(&want))).collect();
            (by_name.len() == 1).then(|| by_name[0])
        });
        let Some(found) = found.cloned() else {
            let all: Vec<&str> = panels.iter().map(|r| r.path.as_str()).collect();
            return Err(VijeoError::invalid(field, format!("«{panel}» no es un panel base de «{}» (hay: {})", t.name, all.join(", "))));
        };
        Ok((inst, t.name, found))
    }

    /// Comprueba en el `.SwxCF` del proyecto que existen `vars` y devuelve los paneles (para «cambiar de panel») si
    /// `need_panels`. Sin exportar `.vxml`.
    fn object_context(&self, p: ProjectId, target: &str, vars: &[String], need_panels: bool) -> VijeoResult<Vec<vxml::PanelId>> {
        let inst = self.get(p)?;
        if vars.iter().any(|v| !v.starts_with('_')) {
            check_variables(&self.swx_variable_names(&inst, target)?, vars, target)?;
        }
        if need_panels {
            self.swx_panel_ids(&inst, target)
        } else {
            Ok(Vec::new())
        }
    }

    /// Compila con el compilador de Vijeo los scripts de acción de una operación (fuente normalizada → Java), con las
    /// variables del target sacadas de `TagDatabase` (sin `.vxml`). Si alguno no compila, nada se toca y se devuelven sus errores.
    fn compile_scripts(&self, p: ProjectId, target: &str, sources: &[String]) -> VijeoResult<BTreeMap<String, String>> {
        let mut out = BTreeMap::new();
        if sources.is_empty() {
            return Ok(out);
        }
        let inst = self.get(p)?;
        let symbols = {
            let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
            let (db, _) = read_tagdb(&mut cfb, Some(target))?;
            script::symbols_from_tagdb(&db)
        };
        let results = script::compile(&self.inst.frame_dir, &symbols, sources)?;
        let mut bad = Vec::new();
        for (i, (src, r)) in sources.iter().zip(results).enumerate() {
            match r.compiled {
                Some(c) if r.errors.is_empty() => {
                    out.insert(src.clone(), c);
                }
                _ => bad.push(format!("script {}: {}", i + 1, script::describe(&r.errors))),
            }
        }
        if !bad.is_empty() {
            return Err(VijeoError::invalid("script", format!("no compila con el compilador de Vijeo: {}", bad.join(" | "))));
        }
        Ok(out)
    }

    fn toolchest_index(&self) -> VijeoResult<&toolchest::ToolchestIndex> {
        self.require(Capability::Toolchest)?;
        Ok(self.toolchest.get_or_init(|| {
            let cache_file = self.cfg.cache_dir.clone().or_else(probe::default_dir).map(|d| probe::toolchest_cache_file(&d, &self.inst));
            toolchest::ToolchestIndex::load(&self.inst.frame_dir, cache_file)
        }))
    }
}

/// Lo que Vijeo desplaza cada Paste respecto al anterior después de un Copy (verificado en vivo: +5, +10…;
/// tras un Cut, el primer Paste no se desplaza).
const PASTE_STEP: i32 = 5;

/// Piezas como mucho en una respuesta de toolchest_list.
const MAX_TOOLCHEST_PARTS: usize = 300;

impl PanelOps for Vd63Backend {
    fn objects(&self, p: ProjectId, target: &str, panel: &str) -> VijeoResult<PanelObjectsResult> {
        self.require(Capability::PanelObjects)?;
        let (inst, t, found) = self.resolve_panel(p, target, panel, "panel")?;
        let path = panel_path(&found);
        let raw = {
            let _one = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
            let mut backup = vijeo_ui::clipboard::TextBackup::take();
            let r = inst.with_ui("copiar los objetos del panel", |u| u.copy_objects(&t, &path, false));
            backup.restore();
            r
        };
        let objects = raw?.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()?.map(|c| panel_ops::to_objects(&c)).unwrap_or_default();
        let mut notes = Vec::new();
        if objects.is_empty() {
            notes.push("el panel no tiene objetos".into());
        }
        Ok(PanelObjectsResult { target: t, panel: found.path, count: panel_ops::count(&objects), objects, notes })
    }

    fn edit(&self, req: &PanelEditRequest) -> VijeoResult<PanelChangeResult> {
        self.require(Capability::PanelObjects)?;
        if req.operations.is_empty() {
            return Err(VijeoError::invalid("operations", "no hay ninguna operación"));
        }
        let (inst, t, found) = self.resolve_panel(req.project, &req.target, &req.panel, "panel")?;
        let path = panel_path(&found);
        let need_panels = req.operations.iter().any(|op| match op {
            PanelEditOp::SetActions { on_touch, on_release, while_pressed, .. } => {
                [on_touch, on_release, while_pressed].into_iter().flatten().any(|l| uses_change_panel(l))
            }
            _ => false,
        });
        let ids = self.object_context(req.project, &t, &panel_ops::edit_variables(&req.operations), need_panels)?;
        let sources: Vec<String> = req
            .operations
            .iter()
            .flat_map(|op| match op {
                PanelEditOp::SetActions { on_touch, on_release, while_pressed, .. } => {
                    [on_touch, on_release, while_pressed].into_iter().flatten().flat_map(|l| build::scripts(l)).collect()
                }
                _ => Vec::new(),
            })
            .collect();
        let compiled = self.compile_scripts(req.project, &t, &sources)?;
        let lookup = |k: RefKind, p: &str| resolve_ref(&ids, &compiled, k, p);
        // Las propiedades de los smart objects sólo se sabe si son variables tras copiar el panel: se comprueban
        // contra TagDatabase (.SwxCF), sin exportar .vxml.
        let known = if panel_ops::has_property_edits(&req.operations) { Some(self.swx_variable_names(&inst, &t)?) } else { None };
        let mut touched = false;
        let r = {
            let _one = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
            let mut backup = vijeo_ui::clipboard::TextBackup::take();
            let res = inst.with_ui("editar los objetos del panel", |u| {
                // 1. Copiar una vez, validar y aplicar las operaciones en memoria (un solo apply).
                let orig_bytes = u.copy_objects(&t, &path, false)?.ok_or_else(|| VijeoError::invalid("panel", "el panel no tiene objetos"))?;
                let mut edited = objects::Clip::from_bytes(&orig_bytes).map_err(clip_error)?;
                if let Some(known) = &known {
                    check_variables(known, &panel_ops::edit_property_variables(&edited, &req.operations)?, &t)?;
                }
                let changes = panel_ops::apply(&mut edited, &req.operations, &lookup)?;
                if req.dry_run {
                    let objs = if req.return_objects { panel_ops::to_objects(&edited) } else { Vec::new() };
                    return Ok((false, changes, objs, Vec::new()));
                }
                let edited_cfb = edited.to_cfb().map_err(clip_error)?;
                // 2. Cortar todo y pegar directamente el Clip editado (sin segundo apply/parse).
                touched = true;
                let cut = u.copy_objects(&t, &path, true)?;
                let rollback = cut.as_deref().unwrap_or(&orig_bytes);
                let pasted = u.paste_objects(&edited_cfb);
                // 3. Comprobar lo que quedó; si el panel quedó vacío, se vuelve a pegar el original.
                let after = u.copy_objects(&t, &path, false)?;
                let Some(after) = after.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()? else {
                    let _ = u.paste_objects(rollback);
                    return Err(pasted.err().unwrap_or_else(|| VijeoError::Internal("Vijeo no pegó los objetos editados: se volvió a pegar el contenido original del panel".into())));
                };
                pasted?;
                let warnings = panel_ops::differences(&edited.objects, &after.objects);
                let objs = if req.return_objects { panel_ops::to_objects(&after) } else { Vec::new() };
                Ok((true, changes, objs, warnings))
            });
            backup.restore();
            res
        };
        if touched {
            inst.mark_unsaved();
        }
        let (applied, changes, objects, warnings) = r?;
        if applied && !req.defer_save {
            inst.with_ui("guardar tras editar el panel", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        } else if applied && req.defer_save {
            inst.mark_needs_ui_sync();
        }
        let mut notes = Vec::new();
        if applied {
            notes.push("Vijeo renumera los ObjectID de los objetos del panel al pegarlos".into());
            if req.defer_save {
                notes.push("defer_save=true: cambios sin Ctrl+S todavía en la copia de trabajo (guarda al terminar con project_save o una edición sin defer_save)".into());
            } else {
                notes.push("el proyecto queda con cambios sin guardar en el .vdz: project_save para conservarlos".into());
            }
        }
        Ok(PanelChangeResult { target: t, panel: found.path, applied, changes, objects, warnings, notes })
    }

    fn insert(&self, req: &PanelInsertRequest) -> VijeoResult<PanelChangeResult> {
        self.require(Capability::PanelObjects)?;
        if req.items.is_empty() {
            return Err(VijeoError::invalid("items", "no hay nada que insertar"));
        }
        let (inst, t, found) = self.resolve_panel(req.project, &req.target, &req.panel, "panel")?;
        let path = panel_path(&found);
        // Lo que no necesita Vijeo se resuelve antes: piezas de la Toolchest y rutas de los paneles de origen.
        enum Source {
            Part(String, objects::Clip),
            Panel(String, String),
            New,
        }
        let mut sources = Vec::new();
        let mut vars = Vec::new();
        let mut need_panels = false;
        let tc_libs = if req.items.iter().any(|i| i.toolchest.is_some()) {
            Some(self.toolchest_index()?.as_libraries())
        } else {
            None
        };
        for (i, item) in req.items.iter().enumerate() {
            let field = format!("items[{i}]");
            vars.extend(panel_ops::insert_variables(item));
            let s = match (&item.create, &item.toolchest, &item.from_panel, &item.object) {
                (Some(o), None, None, None) => {
                    if let NewObject::Switch { on_touch, on_release, while_pressed, .. } = o {
                        need_panels |= uses_change_panel(on_touch) || uses_change_panel(on_release) || uses_change_panel(while_pressed);
                    }
                    Source::New
                }
                (None, Some(id), None, None) => {
                    let (d, clip) = toolchest::find(tc_libs.as_deref().unwrap_or(&[]), id).map_err(|e| VijeoError::invalid(&field, e))?;
                    vars.extend(panel_ops::insert_property_variables(&clip.objects, &item.properties).map_err(|e| VijeoError::invalid(format!("{field}.properties"), e))?);
                    Source::Part(d.id, clip)
                }
                (None, None, Some(panel), Some(object)) => {
                    let (_, _, src) = self.resolve_panel(req.project, &t, panel, &format!("{field}.from_panel"))?;
                    Source::Panel(panel_path(&src), object.clone())
                }
                _ => return Err(VijeoError::invalid(&field, "indica `create`, `toolchest`, o `from_panel` y `object`")),
            };
            if item.create.is_none() && (item.width.is_some() || item.height.is_some()) {
                return Err(VijeoError::invalid(&field, "`width` y `height` sólo valen con `create`"));
            }
            if item.toolchest.is_none() && !item.properties.is_empty() {
                return Err(VijeoError::invalid(&field, "`properties` sólo vale con `toolchest` (para otro smart object, panel_edit con set_properties)"));
            }
            sources.push(s);
        }
        let ids = self.object_context(req.project, &t, &vars, need_panels)?;
        let scripts: Vec<String> = req
            .items
            .iter()
            .filter_map(|i| match &i.create {
                Some(NewObject::Switch { on_touch, on_release, while_pressed, .. }) => {
                    Some([on_touch, on_release, while_pressed].into_iter().flat_map(|l| build::scripts(l)).collect::<Vec<_>>())
                }
                _ => None,
            })
            .flatten()
            .collect();
        let compiled = self.compile_scripts(req.project, &t, &scripts)?;
        let lookup = |k: RefKind, p: &str| resolve_ref(&ids, &compiled, k, p);
        let mut touched = false;
        let r = {
            let _one = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
            let mut backup = vijeo_ui::clipboard::TextBackup::take();
            let res = inst.with_ui("insertar objetos en el panel", |u| {
                let mut slots: Vec<Option<objects::Clip>> = Vec::new();
                let mut changes: Vec<Option<String>> = Vec::new();
                let mut copied: Vec<(String, objects::Clip)> = Vec::new();
                for (i, (item, src)) in req.items.iter().zip(sources).enumerate() {
                    let field = format!("items[{i}]");
                    let (nodes, tags, what) = match src {
                        Source::New => {
                            slots.push(None);
                            changes.push(None);
                            continue;
                        }
                        Source::Part(id, clip) => (clip.objects, clip.tags, format!("pieza {id}")),
                        Source::Panel(src_path, object) => {
                            if !copied.iter().any(|(p, _)| *p == src_path) {
                                let c = read_clip(u.copy_objects(&t, &src_path, false)?)?.ok_or_else(|| VijeoError::invalid(format!("{field}.from_panel"), "el panel no tiene objetos"))?;
                                copied.push((src_path.clone(), c));
                            }
                            let c = &copied.iter().find(|(p, _)| *p == src_path).unwrap().1;
                            let at = c.resolve(&object).map_err(|e| VijeoError::invalid(format!("{field}.object"), e))?;
                            (vec![c.node(&at).clone()], c.tags.clone(), format!("«{object}» de {src_path}"))
                        }
                    };
                    let clip = panel_ops::prepare_insert(nodes, tags, item, &field)?;
                    let names: Vec<String> = clip.objects.iter().map(|n| n.name()).collect();
                    changes.push(Some(format!("{what} insertada como «{}» en ({}, {})", names.join(", "), item.x, item.y)));
                    slots.push(Some(clip));
                }
                // Lo que ya hay en el panel (copiado al final: el panel de destino queda activo para pegar).
                let current = read_clip(u.copy_objects(&t, &path, false)?)?;
                let before = current.as_ref().map(|c| c.objects.len()).unwrap_or(0);
                let mut taken: Vec<String> = current.as_ref().map(|c| c.walk().into_iter().map(|(_, p)| p.rsplit('/').next().unwrap_or(&p).to_owned()).collect()).unwrap_or_default();
                for (i, item) in req.items.iter().enumerate() {
                    if slots[i].is_none() {
                        let field = format!("items[{i}]");
                        let clip = panel_ops::create_insert(item, &field, &lookup, &mut taken)?;
                        let o = &clip.objects[0];
                        changes[i] = Some(format!("{} nuevo «{}» en ({}, {})", o.kind(), o.name(), item.x, item.y));
                        slots[i] = Some(clip);
                    }
                }
                let prepared: Vec<objects::Clip> = slots.into_iter().flatten().collect();
                let changes: Vec<String> = changes.into_iter().flatten().collect();
                touched = true;
                // Agrupación en un solo Paste cuando todos los clips comparten un DetachedTagSet compatible.
                if let Some(merged) = merge_clips(&prepared) {
                    u.paste_objects(&panel_ops::shifted(&merged, -PASTE_STEP, -PASTE_STEP)?.to_cfb().map_err(clip_error)?)?;
                } else {
                    // Tras un Copy, Vijeo desplaza cada Paste 5 px más que el anterior (+5, +10…): se compensa.
                    for (i, clip) in prepared.iter().enumerate() {
                        let k = PASTE_STEP * (i as i32 + 1);
                        u.paste_objects(&panel_ops::shifted(clip, -k, -k)?.to_cfb().map_err(clip_error)?)?;
                    }
                }
                let want: Vec<objects::Node> = prepared.iter().flat_map(|c| c.objects.iter().cloned()).collect();
                let mut after = u.copy_objects(&t, &path, false)?.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()?.ok_or_else(|| VijeoError::Internal("tras pegar, el panel no tiene objetos".into()))?;
                let mut notes = Vec::new();
                if after.objects.len() >= before && !panel_ops::differences(&want, &after.objects[before..]).is_empty() {
                    // Si aún quedó algo fuera de sitio: cortar todo, recolocarlo y pegarlo de una vez (tras un Cut, el
                    // primer Paste no se desplaza).
                    let cut = u.copy_objects(&t, &path, true)?.ok_or_else(|| VijeoError::Internal("Vijeo no cortó los objetos del panel".into()))?;
                    let mut fixed = objects::Clip::from_bytes(&cut).map_err(clip_error)?;
                    if panel_ops::realign(&mut fixed, before, &want)? {
                        notes.push("Vijeo dejó desplazado lo pegado y se recolocó (cortando y pegando el panel)".to_string());
                        let pasted = fixed.to_cfb().map_err(clip_error).and_then(|b| u.paste_objects(&b));
                        match u.copy_objects(&t, &path, false)?.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()? {
                            Some(c) => after = c,
                            None => {
                                u.paste_objects(&cut)?;
                                return Err(pasted.err().unwrap_or_else(|| VijeoError::Internal("Vijeo no pegó los objetos recolocados: se volvió a pegar lo que había".into())));
                            }
                        }
                        pasted?;
                    } else {
                        u.paste_objects(&cut)?;
                        after = u.copy_objects(&t, &path, false)?.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()?.unwrap_or(fixed);
                    }
                }
                let warnings = if after.objects.len() >= before { panel_ops::differences(&want, &after.objects[before..]) } else { vec!["el panel tiene menos objetos que antes de pegar".into()] };
                let objs = if req.return_objects { panel_ops::to_objects(&after) } else { Vec::new() };
                Ok((changes, objs, warnings, notes))
            });
            backup.restore();
            res
        };
        if touched {
            inst.mark_unsaved();
        }
        let (changes, objects, warnings, mut notes) = r?;
        if !req.defer_save {
            inst.with_ui("guardar tras insertar objetos", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        } else {
            inst.mark_needs_ui_sync();
        }
        if req.items.iter().any(|i| i.toolchest.is_some() && i.properties.is_empty()) {
            notes.push("las piezas de la Toolchest sin `properties` llegan como al arrastrarlas (los smart objects, con las variables vacías): panel_objects muestra sus propiedades y panel_edit set_properties las cambia".into());
        }
        if req.items.iter().any(|i| !i.properties.is_empty()) {
            notes.push("las variables de las propiedades se enlazan por nombre al pegar: project_build confirma que el smart object compila".into());
        }
        if req.items.iter().any(|i| i.create.is_some()) {
            notes.push("los objetos nuevos enlazan sus variables por nombre al pegarlos: project_build confirma que todo compila".into());
        }
        if req.defer_save {
            notes.push("defer_save=true: cambios sin Ctrl+S todavía en la copia de trabajo (guarda al terminar con project_save o una edición sin defer_save)".into());
        } else {
            notes.push("el proyecto queda con cambios sin guardar en el .vdz: project_save para conservarlos".into());
        }
        Ok(PanelChangeResult { target: t, panel: found.path, applied: true, changes, objects, warnings, notes })
    }

    fn toolchest(&self, f: &ToolchestFilter) -> VijeoResult<ToolchestResult> {
        let idx = self.toolchest_index()?;
        let lib_f = f.library.as_deref().map(|s| s.trim().replace('/', "\\")).filter(|s| !s.is_empty());
        let text_f = f.text.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let mut notes = Vec::new();
        if lib_f.is_none() && text_f.is_none() {
            notes.push("indica `library` o `text` para ver las piezas".into());
            return Ok(ToolchestResult { libraries: idx.libraries(), parts: Vec::new(), notes });
        }
        let res = idx.search(lib_f.as_deref(), text_f, MAX_TOOLCHEST_PARTS);
        if res.legacy > 0 {
            notes.push(format!("{} pieza(s) con un formato antiguo (Image Library y algunas plantillas) no se listan: no se pueden insertar", res.legacy));
        }
        if res.panels > 0 {
            notes.push(format!("{} pieza(s) son paneles enteros: no se listan", res.panels));
        }
        if res.failed > 0 {
            notes.push(format!("{} pieza(s) no se pudieron leer", res.failed));
        }
        if res.total_matching > MAX_TOOLCHEST_PARTS {
            notes.push(format!("hay {} piezas: se muestran las {MAX_TOOLCHEST_PARTS} primeras (afina con library o text)", res.total_matching));
        }
        Ok(ToolchestResult { libraries: Vec::new(), parts: res.parts, notes })
    }
}

/// Combina varios `Clip` en uno solo para un único Paste cuando comparten un `DetachedTagSet` compatible
/// (todos vacíos o un único bloque no vacío compartido).
fn merge_clips(clips: &[objects::Clip]) -> Option<objects::Clip> {
    if clips.is_empty() {
        return None;
    }
    let mut non_empty_tags: Option<&[u8]> = None;
    for c in clips {
        if c.tags.as_slice() != objects::EMPTY_TAGS {
            match non_empty_tags {
                None => non_empty_tags = Some(&c.tags),
                Some(prev) if prev == c.tags.as_slice() => {}
                Some(_) => return None,
            }
        }
    }
    let tags = non_empty_tags.map(|b| b.to_vec()).unwrap_or_else(|| objects::EMPTY_TAGS.to_vec());
    let objects: Vec<objects::Node> = clips.iter().flat_map(|c| c.objects.iter().cloned()).collect();
    let mut merged = objects::Clip { anchor: (0, 0), objects, tags };
    merged.reanchor();
    Some(merged)
}

impl Vd63Backend {
    /// Controles de los diálogos que abre el comando de menú `cmd` con el nodo `node` del target seleccionado
    /// (diagnóstico para las pruebas en vivo; los diálogos se cancelan).
    pub fn probe_command(&self, p: ProjectId, target: &str, node: &str, cmd: u16) -> VijeoResult<Vec<String>> {
        self.get(p)?.with_ui("probar un comando", |u| u.probe_command(target, node, cmd))
    }

    #[doc(hidden)]
    pub fn cancel_dialogs(&self, p: ProjectId) -> VijeoResult<()> {
        self.get(p)?.with_ui("cancelar diálogos", |u| {
            u.cancel_dialogs();
            Ok(())
        })
    }

    /// Diagnóstico (pruebas en vivo): ver `UiProject::probe_node_command`.
    #[doc(hidden)]
    pub fn probe_node_command(&self, p: ProjectId, target: &str, path: &[&str], cmd: u16) -> VijeoResult<Vec<String>> {
        let inst = self.get(p)?;
        let out = inst.with_ui("probar un comando", |u| u.probe_node_command(target, path, cmd))?;
        inst.mark_needs_ui_sync();
        Ok(out)
    }

    /// Navigator bajo un target (`depth` niveles), para diagnosticar `open_panel` en las pruebas en vivo.
    pub fn navigator_outline(&self, p: ProjectId, target: &str, depth: usize) -> VijeoResult<Vec<String>> {
        self.get(p)?.with_ui("Navigator", |u| u.navigator_outline(target, depth))
    }

    /// Contenido del portapapeles de objetos (compound file) tras Select All + Copy en el panel `panel`, sin
    /// interpretar: diagnóstico para las pruebas en vivo y para ampliar el corpus. Guarda y devuelve el texto
    /// del portapapeles como `panel_objects`.
    #[doc(hidden)]
    pub fn copy_panel_raw(&self, p: ProjectId, target: &str, panel: &str) -> VijeoResult<Option<Vec<u8>>> {
        let (inst, t, found) = self.resolve_panel(p, target, panel, "panel")?;
        let path = panel_path(&found);
        let _one = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
        let mut backup = vijeo_ui::clipboard::TextBackup::take();
        let raw = inst.with_ui("copiar los objetos del panel", |u| u.copy_objects(&t, &path, false));
        backup.restore();
        raw
    }

    /// Variables y grupos de escaneo del target `target` del proyecto `p` (o del único que tenga),
    /// leídos directamente del `.SwxCF` sin Export Project.
    fn csv_context(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<(Option<String>, Vec<VariableInfo>, Vec<String>)> {
        let inst = self.get(p)?;
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        let (db, name) = read_tagdb(&mut cfb, target)?;
        let lang = langdb::load(&mut cfb, db.active).and_then(|(_, r)| r.ok()).and_then(|t| t.language_names().first().map(|s| (*s).to_owned()));
        let vars = db.variables(&name, true, false);
        let mut groups: Vec<String> = Vec::new();
        for c in select_target(swx::read_targets(&mut cfb, None), Some(&name))? {
            for d in c.drivers {
                for e in d.equipment {
                    groups.push(e.name.clone());
                    groups.extend(e.scan_groups);
                }
            }
        }
        Ok((lang, vars, groups))
    }
}

/// CSV de variables listo para escribir, con lo que se vio al compararlo con el proyecto.
struct GeneratedCsv {
    bytes: Vec<u8>,
    variables: usize,
    folders: usize,
    language: String,
    /// Variables que ya existen en el target.
    repeated: Vec<String>,
    warnings: Vec<String>,
    notes: Vec<String>,
}

impl Vd63Backend {
    /// Genera el CSV de `variables`; con `project` toma de él el idioma y avisa de nombres repetidos y de
    /// grupos de escaneo que no son de ningún equipo del target.
    fn generate_csv(
        &self,
        variables: &[VariableSpec],
        language: Option<&str>,
        encoding: CsvEncoding,
        project: Option<(ProjectId, Option<&str>)>,
    ) -> VijeoResult<GeneratedCsv> {
        let mut warnings = Vec::new();
        let mut notes = Vec::new();
        let context = match project {
            Some((p, target)) => Some(self.csv_context(p, target)?),
            None => None,
        };
        let language = match (language, context.as_ref().and_then(|c| c.0.clone())) {
            (Some(l), Some(pl)) if !l.trim().eq_ignore_ascii_case(&pl) => {
                warnings.push(format!("el primer idioma del proyecto es «{pl}» y se pidió «{}»", l.trim()));
                l.trim().to_owned()
            }
            (Some(l), _) => l.trim().to_owned(),
            (None, Some(pl)) => pl,
            (None, None) => {
                notes.push("sin project, la columna del idioma se llama «Idioma1 ID»: si el proyecto tiene otro idioma (p.ej. Español), indícalo en language".into());
                "Idioma1".into()
            }
        };
        let v = self.inst.product_version;
        let csv = varcsv::build(variables, &language, &format!("{}.{}.{}", v.major, v.minor, v.patch))?;
        let mut repeated = Vec::new();
        if let Some((_, existing, groups)) = &context {
            let names: std::collections::BTreeSet<String> = existing.iter().map(|v| v.name.to_lowercase()).collect();
            repeated = csv.rows.iter().filter(|r| names.contains(&r.name.to_lowercase())).map(|r| r.name.clone()).collect();
            let mut unknown: Vec<&str> = csv.rows.iter().filter_map(|r| r.scan_group.as_deref()).filter(|g| !groups.iter().any(|x| x.eq_ignore_ascii_case(g))).collect();
            unknown.sort();
            unknown.dedup();
            if !unknown.is_empty() {
                warnings.push(format!("grupos de escaneo que no son de ningún equipo del target (Vijeo pedirá a cuál asignarlos): {}", unknown.join(", ")));
            }
        }
        let (bytes, lossy) = varcsv::encode(&csv.text, encoding == CsvEncoding::Unicode);
        if lossy {
            warnings.push(format!(
                "algunos caracteres no existen en la página de códigos OEM {} y se escribieron como «?»: usa encoding=unicode",
                vijeo_ui::text::oem_code_page()
            ));
        }
        Ok(GeneratedCsv { bytes, variables: csv.rows.len(), folders: csv.folders.len(), language, repeated, warnings, notes })
    }
}

impl FileOps for Vd63Backend {
    fn validate_xml(&self, path: &Path, max_issues: usize) -> VijeoResult<XmlValidation> {
        self.require(Capability::XmlValidate)?;
        // Sólo se lee: puede estar en cualquier carpeta.
        if !path.is_absolute() || !path.is_file() {
            return Err(VijeoError::invalid("path", format!("{} no es la ruta absoluta de un fichero que exista", path.display())));
        }
        let mut r = xsd::validate(path, &self.inst.frame_dir.join(PUBLIC_XSD), max_issues.clamp(1, 1000))?;
        if !r.valid && r.fatal.is_none() {
            r.notes.push(
                "los .vxml que exporta Vijeo 6.3 tampoco validan del todo contra public.xsd (p.ej. Download sin DHCP/UseNAT/DNS, PopPanel sin Condition, \
                 atributos RTN/UNACK/ACK de las alarmas): compara con el XML exportado del mismo proyecto antes de dar un error por bueno"
                    .into(),
            );
        }
        Ok(r)
    }

    fn variables_csv(&self, req: &VariableCsvRequest) -> VijeoResult<VariableCsvResult> {
        self.require(Capability::VariableCsv)?;
        if !req.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv")) {
            return Err(VijeoError::invalid("path", "tiene que ser un .csv"));
        }
        let dest = validate::output_dir("path", &req.path, &self.protected)?;
        if dest.exists() && !req.overwrite {
            return Err(VijeoError::invalid("path", format!("{} ya existe (usa overwrite=true para reemplazarlo)", dest.display())));
        }
        if !dest.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid("path", "la carpeta de destino no existe"));
        }
        let project = match req.project {
            Some(p) => Some((p, req.target.as_deref())),
            None if req.target.is_some() => return Err(VijeoError::invalid("target", "sólo con project")),
            None => None,
        };
        let g = self.generate_csv(&req.variables, req.language.as_deref(), req.encoding, project)?;
        let mut warnings = g.warnings;
        let mut notes = g.notes;
        if !g.repeated.is_empty() {
            warnings.push(format!(
                "{} variable(s) ya existen en el target y sólo se reemplazan si al importar eliges «Overwrite existing variables»: {}",
                g.repeated.len(),
                g.repeated.iter().take(20).cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        let tmp = unique_tmp_path(&dest);
        std::fs::write(&tmp, &g.bytes).and_then(|_| std::fs::rename(&tmp, &dest)).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            VijeoError::io(&dest, e)
        })?;
        notes.push("impórtalo con variables_import (csv) o en Vijeo con clic derecho en Variables › Import Variables (tipo CSV, delimitador coma)".into());
        if req.encoding == CsvEncoding::Unicode {
            notes.push("el CSV Unicode (UTF-16 con BOM) no se ha probado a importar; el OEM es el formato que exporta Vijeo".into());
        }
        Ok(VariableCsvResult { path: dest, variables: g.variables, folders: g.folders, encoding: req.encoding, language: g.language, warnings, notes })
    }

    fn convert_data(&self, req: &DataConvertRequest) -> VijeoResult<DataConvertResult> {
        self.require(Capability::DataConvert)?;
        if !req.input.is_absolute() || !req.input.exists() {
            return Err(VijeoError::invalid("input", format!("{} no es una ruta absoluta que exista", req.input.display())));
        }
        let output = validate::output_dir("output", &req.output, &self.protected)?;
        if let Some(rp) = &req.recipe_dir {
            if !rp.is_absolute() || !rp.is_dir() {
                return Err(VijeoError::invalid("recipe_dir", format!("{} no es una carpeta que exista", rp.display())));
            }
            if same_path(rp, &output) {
                return Err(VijeoError::invalid("recipe_dir", "tiene que ser distinta de output (DataConverter valida una contra otra)"));
            }
        }
        std::fs::create_dir_all(&output).map_err(|e| VijeoError::io(&output, e))?;
        let req = DataConvertRequest { output, ..req.clone() };
        dataconv::run(&self.inst.frame_dir.join(dataconv::EXE), &req, self.cfg.build_timeout)
    }

    fn copy_vdz(&self, src: &Path, dest: &Path, name: Option<&str>, overwrite: bool) -> VijeoResult<VdzFileResult> {
        self.require(Capability::VdzFiles)?;
        // El origen sólo se lee: vale cualquier .vdz (también los ejemplos de la instalación).
        check_vdz_input("path", src)?;
        let dest = self.vdz_target("dest", dest, overwrite, Some(src))?;
        if same_path(src, &dest) {
            return Err(VijeoError::invalid("dest", "es el mismo fichero que path"));
        }
        let old = swx::project_name(src)?;
        let (name, mut notes) = project_name_for(name, &dest, &old)?;
        write_vdz_copy(src, &dest, &name)?;
        self.swx_cache.invalidate(&dest);
        notes.extend(self.vijeo_list_note(&name));
        Ok(VdzFileResult { path: dest, name, from: Some(src.to_path_buf()), notes })
    }

    fn rename_vdz(&self, src: &Path, dest: Option<&Path>, name: Option<&str>, overwrite: bool) -> VijeoResult<VdzFileResult> {
        self.require(Capability::VdzFiles)?;
        check_vdz_input("path", src)?;
        let src = validate::vdz_path("path", src, &self.protected)?;
        if dest.is_none() && name.is_none() {
            return Err(VijeoError::invalid("dest", "indica dest (fichero nuevo), name (nombre de proyecto nuevo) o los dos"));
        }
        self.refuse_open("path", &src)?;
        let dest = match dest {
            Some(d) => self.vdz_target("dest", d, overwrite, Some(&src))?,
            None => src.clone(),
        };
        let old = swx::project_name(&src)?;
        let (new_name, mut notes) = match (name, dest != src) {
            (None, false) => (old.clone(), Vec::new()),
            _ => project_name_for(name, &dest, &old)?,
        };
        let moved = !same_path(&src, &dest);
        let case_only = moved && src.to_string_lossy().eq_ignore_ascii_case(&dest.to_string_lossy());
        if new_name == old && !moved && !case_only {
            return Err(VijeoError::invalid("name", format!("el proyecto ya se llama «{old}» y el fichero no cambia")));
        }
        if new_name != old {
            write_vdz_copy(&src, &dest, &new_name)?;
            if moved && !case_only {
                std::fs::remove_file(&src).map_err(|e| VijeoError::io(&src, format!("el nuevo .vdz quedó en {}, pero no se pudo borrar el original: {e}", dest.display())))?;
            }
        } else if std::fs::rename(&src, &dest).is_err() {
            // Otra unidad: copia, comprobación y borrado del original.
            write_vdz_copy(&src, &dest, &new_name)?;
            std::fs::remove_file(&src).map_err(|e| VijeoError::io(&src, format!("el .vdz se copió a {}, pero no se pudo borrar el original: {e}", dest.display())))?;
        }
        self.swx_cache.invalidate(&src);
        self.swx_cache.invalidate(&dest);
        if new_name != old {
            notes.push(format!("nombre de proyecto: «{old}» → «{new_name}»"));
        }
        notes.extend(self.vijeo_list_note(&new_name));
        Ok(VdzFileResult { path: dest, name: new_name, from: Some(src), notes })
    }

    fn delete_vdz(&self, path: &Path) -> VijeoResult<VdzFileResult> {
        self.require(Capability::VdzFiles)?;
        check_vdz_input("path", path)?;
        let path = validate::vdz_path("path", path, &self.protected)?;
        self.refuse_open("path", &path)?;
        let name = swx::project_name(&path)?;
        vijeo_ui::process::recycle(&path)?;
        self.swx_cache.invalidate(&path);
        Ok(VdzFileResult {
            path,
            name,
            from: None,
            notes: vec!["está en la Papelera de reciclaje: se recupera desde ahí (no se borró definitivamente)".into()],
        })
    }
}

/// Nombre de proyecto para una copia o un renombrado: el pedido o, si no, el del fichero destino si es un nombre válido
/// (si no, se deja el que tenía).
fn project_name_for(name: Option<&str>, dest: &Path, old: &str) -> VijeoResult<(String, Vec<String>)> {
    if let Some(n) = name.map(str::trim) {
        validate::name("name", n)?;
        return Ok((n.to_owned(), Vec::new()));
    }
    let stem = dest.file_stem().and_then(|s| s.to_str()).unwrap_or_default().trim().to_owned();
    if validate::name("name", &stem).is_ok() {
        Ok((stem, Vec::new()))
    } else {
        Ok((old.to_owned(), vec![format!("«{stem}» no vale como nombre de proyecto: se deja «{old}» (indica name para cambiarlo)")]))
    }
}

/// Escribe `src` con el proyecto `name` en `dest`: al lado, como temporal, y sólo lo pone en su sitio si se relee bien.
fn write_vdz_copy(src: &Path, dest: &Path, name: &str) -> VijeoResult<()> {
    let tmp = unique_tmp_path(dest);
    let r = (|| {
        vdz::copy_with_project_name(src, &tmp, name)?;
        swx::open_vdz(&tmp)?;
        let got = swx::project_name(&tmp)?;
        if got != name {
            return Err(VijeoError::Internal(format!("la copia quedó con el nombre «{got}» en vez de «{name}»")));
        }
        std::fs::rename(&tmp, dest).map_err(|e| VijeoError::io(dest, e))
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

impl Vd63Backend {
    /// Se niega si `p` está abierto como proyecto en el MCP (su ventana no vería el cambio y lo pisaría al guardar).
    fn refuse_open(&self, field: &str, p: &Path) -> VijeoResult<()> {
        for i in self.pool.lock().unwrap_or_else(|e| e.into_inner()).map.values() {
            if i.path().is_some_and(|q| same_path(&q, p)) {
                return Err(VijeoError::Refused(format!("{field}: {} está abierto como proyecto {}: ciérralo antes con project_close", p.display(), i.id)));
            }
        }
        Ok(())
    }

    /// Destino `.vdz` válido: fuera de las carpetas protegidas, con carpeta, no abierto en el MCP y, si existe, sólo con
    /// `overwrite` (salvo que sea `src`).
    fn vdz_target(&self, field: &str, dest: &Path, overwrite: bool, src: Option<&Path>) -> VijeoResult<PathBuf> {
        let d = validate::vdz_path(field, dest, &self.protected)?;
        if !d.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid(field, format!("la carpeta de {} no existe", d.display())));
        }
        let is_src = src.is_some_and(|s| same_path(s, &d));
        if d.exists() && !is_src && !overwrite {
            return Err(VijeoError::invalid(field, format!("{} ya existe (usa overwrite=true para reemplazarlo)", d.display())));
        }
        self.refuse_open(field, &d)?;
        Ok(d)
    }

    /// Aviso si Vijeo ya tiene en su lista un proyecto con ese nombre.
    fn vijeo_list_note(&self, name: &str) -> Option<String> {
        self.workspace.join(name).exists().then(|| {
            format!("Vijeo ya tiene un proyecto «{name}» en su lista: project_show_in_vijeo se negaría a abrir éste (cambia el nombre con name)")
        })
    }
}

impl Vd63Backend {
    fn build_open(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<BuildResult> {
        self.require(Capability::Build)?;
        let inst = self.get(p)?;
        if let Some(t) = target {
            select_target(self.targets_of(&inst)?, Some(t))?;
        }
        let t0 = Instant::now();
        report_progress(1, 2, "Compilando en Vijeo-Designer...");
        // Build All: los mensajes de un target se separan por su sección en la salida.
        let lines = inst.with_ui("Build All", |u| u.build())?;
        report_progress(2, 2, "Compilación terminada");
        Ok(build_result(&lines, target, t0.elapsed().as_millis() as u64, Vec::new()))
    }
}

impl BuildOps for Vd63Backend {
    fn build_project(&self, p: ProjectId) -> VijeoResult<BuildResult> {
        self.build_open(p, None)
    }

    fn build_target(&self, p: ProjectId, target: &str) -> VijeoResult<BuildResult> {
        self.build_open(p, Some(target))
    }

    fn build_file(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<BuildResult> {
        self.require(Capability::Build)?;
        // Se compila una copia: el original sólo se lee y puede estar en cualquier carpeta.
        check_vdz_input("path", vdz)?;
        if let Some(t) = target {
            select_target(swx::read_targets(&mut self.swx_cache.open_vdz(vdz)?, None), Some(t))?;
        }
        let name = self.temp_name()?;
        let _slot = self.reserve("compilar un .vdz")?;
        let _one_at_a_time = self.launching.lock().unwrap_or_else(|e| e.into_inner());
        let t0 = Instant::now();
        report_progress(1, 2, "Abriendo copia y compilando en Vijeo-Designer...");
        let b = temp_dir("build").and_then(|work| {
            let r = ui_project::build_copy(&self.inst.frame_dir, &self.workspace, vdz, &work, &name, self.timeouts());
            let _ = std::fs::remove_dir_all(&work);
            r
        })?;
        report_progress(2, 2, "Compilación terminada");
        Ok(build_result(&b.lines, target, t0.elapsed().as_millis() as u64, b.notes))
    }

    fn feedback(&self, p: ProjectId) -> VijeoResult<FeedbackLog> {
        self.require(Capability::Build)?;
        self.get(p)?.with_ui("project_messages", |u| u.feedback())
    }
}

impl ConfigOps for Vd63Backend {
    fn project_config(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<ProjectConfig> {
        self.require(Capability::ProjectConfig)?;
        let inst = self.get(p)?;
        let targets = self.read_project(&inst, "target_config")?;
        Ok(ProjectConfig { source: inst.swx_path.clone(), unsaved_changes: false, targets: select_target(targets, target)? })
    }

    fn file_config(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<ProjectConfig> {
        self.require(Capability::ProjectConfig)?;
        // Sólo lectura y sin Vijeo: se admite cualquier .vdz, también fuera de las carpetas de trabajo.
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        let mut targets = swx::read_targets(&mut cfb, None);
        for t in &mut targets {
            t.hmi_type = t.model.as_deref().map(|m| self.hmi_type(m, t.resolution.as_deref()));
        }
        Ok(ProjectConfig { source: vdz.to_path_buf(), unsaved_changes: false, targets: select_target(targets, target)? })
    }

    fn edit_file_config(
        &self,
        vdz: &Path,
        target: Option<&str>,
        changes: &TargetConfigChanges,
        save_as: Option<&Path>,
        overwrite: bool,
        dry_run: bool,
    ) -> VijeoResult<ConfigEditResult> {
        let ext = ExtendedTargetConfigChanges {
            download: changes.download.clone(),
            equipment: changes
                .equipment
                .iter()
                .map(|e| ExtendedEquipmentConfigChanges {
                    name: e.name.clone(),
                    driver: e.driver.clone(),
                    ip_address: e.ip_address.clone(),
                    port: e.port,
                    unit_id: e.unit_id,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        self.edit_file_config_extended(vdz, target, &ext, save_as, overwrite, dry_run)
    }

    fn edit_file_config_extended(
        &self,
        vdz: &Path,
        target: Option<&str>,
        changes: &ExtendedTargetConfigChanges,
        save_as: Option<&Path>,
        overwrite: bool,
        dry_run: bool,
    ) -> VijeoResult<ConfigEditResult> {
        self.require(Capability::ConfigEdit)?;
        check_vdz_input("path", vdz)?;
        if changes.download.is_none() && changes.eth2.is_none() && changes.props.is_none() && changes.drivers.is_empty() && changes.equipment.is_empty() {
            return Err(VijeoError::invalid("download/equipment", "no hay nada que cambiar"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(vdz, save_as, overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        let targets = swx::read_targets(&mut cfb, None);
        let t = match target {
            Some(n) => select_target(targets.clone(), Some(n))?.remove(0),
            None if targets.len() == 1 => targets[0].clone(),
            None => {
                let names: Vec<&str> = targets.iter().map(|t| t.name.as_str()).collect();
                return Err(VijeoError::invalid("target", format!("el proyecto tiene {} targets ({}): indica cuál", targets.len(), names.join(", "))));
            }
        };
        // Los modelos con ETH2 (HMIG2U, HMIG3U, HMIG3X) están todos en el catálogo. Uno que no esté (el
        // HMISTO531_532 de los ejemplos de Machine Expert) se trata como de una sola Ethernet.
        let dual = t.model.as_deref().and_then(|m| self.catalog.get().ok()?.dual_ethernet(m)).unwrap_or(false);
        let swx_changes = swx::ExtendedTargetChanges {
            download: changes.download.clone(),
            eth2: changes.eth2.as_ref().map(|e| swx::Eth2Changes {
                ip_address: e.ip_address.clone(),
                subnet_mask: e.subnet_mask.clone(),
                default_gateway: e.default_gateway.clone(),
            }),
            props: changes.props.as_ref().map(|p| swx::TargetPropsChanges {
                description: p.description.clone(),
                download_path: p.download_path.clone(),
                serial_port: p.serial_port.clone(),
                baud_rate: p.baud_rate,
                new_name: p.new_name.clone(),
            }),
            drivers: changes
                .drivers
                .iter()
                .map(|d| swx::DriverConfigChanges { driver: d.driver.clone(), settings: d.settings.clone() })
                .collect(),
            equipment: changes
                .equipment
                .iter()
                .map(|e| swx::ExtendedEquipmentChanges {
                    name: e.name.clone(),
                    driver: e.driver.clone(),
                    ip_address: e.ip_address.clone(),
                    port: e.port,
                    unit_id: e.unit_id,
                    transport: e.transport.clone(),
                    secondary_ip: e.secondary_ip.clone(),
                    frame_length: e.frame_length,
                    uses_iec_syntax: e.uses_iec_syntax,
                    word_order: e.word_order,
                    byte_order: e.byte_order,
                    iec_address_mode: e.iec_address_mode,
                    slave_address: e.slave_address,
                })
                .collect(),
        };
        let edit = swx::edit_target_extended(&mut cfb, &t, &swx_changes, dual)?;
        let with_hmi_type = |mut t: TargetConfig| {
            t.hmi_type = t.model.as_deref().map(|m| self.hmi_type(m, t.resolution.as_deref()));
            t
        };
        if edit.changes.is_empty() || dry_run {
            notes.push(if edit.changes.is_empty() { "ya tenía esos valores: no se escribió nada".into() } else { "dry_run: no se escribió nada".into() });
            return Ok(ConfigEditResult { path: dest, written: false, changes: edit.changes, target: with_hmi_type(edit.expected), notes });
        }

        // Se escribe al lado del destino y sólo se reemplaza si al releerlo todo es como se esperaba.
        let tmp = unique_tmp_path(&dest);
        let written = (|| {
            vdz::replace_swx(vdz, &tmp, &swx::into_bytes(cfb)?)?;
            let after = swx::read_targets(&mut swx::open_vdz(&tmp)?, None);
            let mut want = targets.clone();
            if let Some(w) = want.iter_mut().find(|x| x.storage == t.storage) {
                *w = edit.expected.clone();
            }
            let json = |v: &[TargetConfig]| serde_json::to_value(v).unwrap_or_default();
            if json(&after) != json(&want) {
                return Err(VijeoError::Internal("al releer el fichero escrito la configuración no es la esperada: no se reemplazó el destino".into()));
            }
            std::fs::rename(&tmp, &dest).map_err(|e| VijeoError::io(&dest, e))
        })();
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        self.swx_cache.invalidate(&dest);
        notes.push("compílalo con project_build (path) para comprobar que Vijeo lo acepta".into());
        Ok(ConfigEditResult { path: dest, written: true, changes: edit.changes, target: with_hmi_type(edit.expected), notes })
    }

    fn file_variables(&self, vdz: &Path, target: Option<&str>, elements: bool, system: bool) -> VijeoResult<Vec<VariableInfo>> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        variables_of(&mut self.swx_cache.open_vdz(vdz)?, target, elements, system)
    }

    fn project_variables(&self, p: ProjectId, target: Option<&str>, elements: bool, system: bool) -> VijeoResult<Vec<VariableInfo>> {
        self.project_variables_sync(p, target, elements, system, false)
    }

    fn project_variables_sync(&self, p: ProjectId, target: Option<&str>, elements: bool, system: bool, sync_from_ui: bool) -> VijeoResult<Vec<VariableInfo>> {
        self.require(Capability::OfflineVariables)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_variable_list", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        variables_of(&mut self.swx_cache.open_swx(&inst.swx_path)?, target, elements, system)
    }

    fn file_usage(&self, vdz: &Path, target: Option<&str>, system: bool) -> VijeoResult<VariableUsage> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        usage_of(&mut self.swx_cache.open_vdz(vdz)?, target, system)
    }

    fn project_usage(&self, p: ProjectId, target: Option<&str>, system: bool) -> VijeoResult<VariableUsage> {
        self.project_usage_sync(p, target, system, false)
    }

    fn project_usage_sync(&self, p: ProjectId, target: Option<&str>, system: bool, sync_from_ui: bool) -> VijeoResult<VariableUsage> {
        self.require(Capability::OfflineVariables)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_cross_references", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        usage_of(&mut self.swx_cache.open_swx(&inst.swx_path)?, target, system)
    }

    fn file_screens(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<Vec<ScreenInfo>> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        screens_of(&mut self.swx_cache.open_vdz(vdz)?, target)
    }

    fn project_screens(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<Vec<ScreenInfo>> {
        self.project_screens_sync(p, target, false)
    }

    fn project_screens_sync(&self, p: ProjectId, target: Option<&str>, sync_from_ui: bool) -> VijeoResult<Vec<ScreenInfo>> {
        self.require(Capability::OfflineVariables)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_panel_list", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        screens_of(&mut self.swx_cache.open_swx(&inst.swx_path)?, target)
    }

    fn edit_file_variables(&self, req: &VariablesEditRequest) -> VijeoResult<VariablesEditResult> {
        self.require(Capability::OfflineVariables)?;
        let vdz = req.path.as_path();
        check_vdz_input("path", vdz)?;
        if req.edits.is_empty() {
            return Err(VijeoError::invalid("edits", "no hay nada que cambiar"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(vdz, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        let (mut db, target) = read_tagdb(&mut cfb, req.target.as_deref())?;
        let need_streams = req.edits.iter().any(|e| matches!(e, VariableEdit::Delete { force: false, .. } | VariableEdit::Rename { .. } | VariableEdit::RenameFolder { .. } | VariableEdit::Move { .. } | VariableEdit::MoveFolder { .. }));
        let mut streams = if need_streams { target_streams(&mut cfb, db.active) } else { Vec::new() };
        // Streams que cambian al renombrar (además de TagDatabase y NameServer).
        let mut rewritten: BTreeSet<String> = BTreeSet::new();
        let mut changes = Vec::new();
        let mut touched: Vec<String> = Vec::new();
        let names = |n: &str| -> VijeoResult<()> {
            for seg in n.trim().split('.') {
                validate::identifier("name", seg)?;
            }
            Ok(())
        };
        // Tabla de textos del target (mensajes de alarma): se carga si alguna operación la necesita.
        let needs_lang = req.edits.iter().any(|e| {
            matches!(e, VariableEdit::DeleteAlarm { .. } | VariableEdit::Delete { .. })
                || matches!(e, VariableEdit::Add { settings, .. } | VariableEdit::Set { settings, .. } if settings.alarm.is_some())
        });
        let lang_loaded = if needs_lang { langdb::load(&mut cfb, db.active) } else { None };
        let (lang_path, mut lang, lang_missing) = match lang_loaded {
            Some((p, Ok(t))) => (Some(p), Some(t), String::new()),
            Some((_, Err(e))) => (None, None, e),
            None => (None, None, "el target no tiene tabla de textos (LangManager/LangManagerData): las alarmas no se cambian sin Vijeo".to_owned()),
        };
        let lang_before = lang.as_ref().map(|t| t.b.clone());

        // Modo lote O(N) en TagDb y LangTable + caché de usage::scan para evitar rescaneos redundantes.
        db.begin_batch();
        if let Some(t) = lang.as_mut() {
            let _ = t.begin_batch();
        }
        let mut usage_cache: Option<usage::Usage> = None;

        let apply_res: VijeoResult<()> = (|| {
            for (i, e) in req.edits.iter().enumerate() {
                let field = format!("edits[{i}]");
                let fail = |m: String| VijeoError::invalid(&field, m);
                match e {
                    VariableEdit::Add { name, data_type, settings } => {
                        names(name)?;
                        let extra = extra_settings_of(settings);
                        if has_extra_settings(&extra) {
                            db.add_variable_ext(name, data_type, &settings_of(settings), &extra).map_err(fail)?;
                        } else {
                            db.add_variable(name, data_type, &settings_of(settings)).map_err(fail)?;
                        }
                        let mut line = format!("creada {} ({data_type})", name.trim());
                        if let Some(a) = &settings.alarm {
                            let t = lang.as_mut().ok_or_else(|| fail(lang_missing.clone()))?;
                            line += &format!(", alarma: {}", db.set_alarm(name, &alarm_of(a), t).map_err(fail)?);
                        }
                        changes.push(line);
                        touched.push(name.trim().to_owned());
                    }
                    VariableEdit::Set { name, settings } => {
                        let mut line = format!("cambiada {}", name.trim());
                        let extra = extra_settings_of(settings);
                        let has_extra = has_extra_settings(&extra);
                        if has_plain_settings(settings) || (!has_extra && settings.alarm.is_none()) {
                            db.set_variable(name, &settings_of(settings)).map_err(fail)?;
                        }
                        if has_extra {
                            db.set_extra_settings(name, &extra).map_err(fail)?;
                        }
                        if let Some(a) = &settings.alarm {
                            let t = lang.as_mut().ok_or_else(|| fail(lang_missing.clone()))?;
                            line += &format!(", alarma: {}", db.set_alarm(name, &alarm_of(a), t).map_err(fail)?);
                        }
                        changes.push(line);
                        touched.push(name.trim().to_owned());
                    }
                    VariableEdit::DeleteAlarm { name } => {
                        let t = lang.as_mut().ok_or_else(|| fail(lang_missing.clone()))?;
                        db.delete_alarm(name, t).map_err(fail)?;
                        changes.push(format!("quitada la alarma de {}", name.trim()));
                        touched.push(name.trim().to_owned());
                    }
                    VariableEdit::Delete { name, force } => {
                        let v = db.find_var(name).cloned().ok_or_else(|| fail(format!("no hay ninguna variable «{}»", name.trim())))?;
                        if !force {
                            let u = usage_cache.get_or_insert_with(|| usage::scan(&db, &streams));
                            let used = usage::uses_of(u, &v.name);
                            if !used.is_empty() {
                                return Err(fail(format!(
                                    "«{}» se nombra en {} parte(s) del proyecto ({}): cámbialas antes, o borra con force: true (Vijeo dará error en lo que la use)",
                                    v.name,
                                    used.len(),
                                    used.join("; ")
                                )));
                            }
                        }
                        let texts = db.alarm_text_ids(&v);
                        db.delete_variable(&v.name).map_err(fail)?;
                        // Sus mensajes de alarma salen de la tabla de textos (si nadie más los usa).
                        let mut line = format!("borrada {}", v.name);
                        match lang.as_mut() {
                            Some(t) => {
                                let gone: Vec<u32> = texts.into_iter().filter(|&id| t.has(id) && !db.text_shared(id, v.id)).collect();
                                for id in gone {
                                    t.remove(id).map_err(fail)?;
                                    line += " (con su mensaje de alarma)";
                                }
                                db.messages = t.texts();
                            }
                            None if !texts.is_empty() => notes.push(format!("{}: el mensaje de alarma de «{}» queda en la tabla de textos ({lang_missing})", field, v.name)),
                            None => {}
                        }
                        changes.push(line);
                    }
                    VariableEdit::Rename { name, new_name } => {
                        validate::identifier(&format!("{field}.new_name"), new_name.trim())?;
                        let v = db.find_var(name).cloned().ok_or_else(|| fail(format!("no hay ninguna variable «{}»", name.trim())))?;
                        let before = usage_cache.take().unwrap_or_else(|| usage::scan(&db, &streams));
                        let old_uses = usage::uses_of(&before, &v.name);
                        if let Some(p) = old_uses.iter().find(|l| l.starts_with("Variables › Variable «")) {
                            return Err(fail(format!("«{}» se usa en {p}: el MCP todavía no reescribe parámetros de referencias indirectas; cámbiala en Vijeo", v.name)));
                        }
                        let new_full = db.rename_variable(&v.name, new_name).map_err(fail)?;
                        let rewritten_ind = db.rewrite_indirect_templates(&v.name, &new_full, false).map_err(fail)?;
                        let changed = usage::rename_in_streams(&mut streams, &|s| usage::rename_text(s, v.id, &v.name, &new_full)).map_err(fail)?;
                        // Mismos sitios que antes, ahora con el nombre nuevo, y ninguno con el viejo ni enlaces rotos a ella.
                        let after = usage::scan(&db, &streams);
                        let new_uses = usage::uses_of(&after, &new_full);
                        let left = usage::uses_of(&after, &v.name);
                        let broken: Vec<&usage::Broken> = after.broken.iter().filter(|b| b.id == v.id).collect();
                        let mut stale = usage::stale_links(&streams, v.id, new_name.trim());
                        stale.extend(usage::placeholder_leftovers(&streams, &v.name, false));
                        if new_uses != old_uses || !left.is_empty() || !broken.is_empty() || !stale.is_empty() {
                            return Err(fail(format!(
                                "no se pudo renombrar «{}» sin perder usos (antes: {}; después: {}; con el nombre viejo: {}; enlaces rotos: {}): no se escribió nada",
                                v.name,
                                old_uses.join("; "),
                                new_uses.join("; "),
                                left.join("; "),
                                broken.len()
                            )));
                        }
                        usage_cache = Some(after);
                        rewritten.extend(changed);
                        let mut line = format!("renombrada {} → {new_full} (en {} sitio(s): {})", v.name, new_uses.len(), new_uses.join("; "));
                        if !rewritten_ind.is_empty() {
                            line += &format!("; {} plantilla(s) indirecta(s) actualizada(s)", rewritten_ind.len());
                        }
                        changes.push(line);
                        touched.push(new_full);
                    }
                    VariableEdit::Move { name, to } => {
                        let to = to.trim().trim_matches('.');
                        if !to.is_empty() {
                            names(to)?;
                        }
                        let v = db.find_var(name).cloned().ok_or_else(|| fail(format!("no hay ninguna variable «{}»", name.trim())))?;
                        let before = usage_cache.take().unwrap_or_else(|| usage::scan(&db, &streams));
                        let old_uses = usage::uses_of(&before, &v.name);
                        if let Some(p) = old_uses.iter().find(|l| l.starts_with("Variables › Variable «")) {
                            return Err(fail(format!("«{}» se usa en {p}: el MCP todavía no reescribe parámetros de referencias indirectas; cámbiala en Vijeo", v.name)));
                        }
                        let from = v.name.rsplit_once('.').and_then(|(p, _)| db.find_folder(p)).map(|f| f.id).unwrap_or(0);
                        let old_dirs = db.ancestors(from);
                        let chains_before = usage::chain_errors(&db, &streams);
                        let new_full = db.move_variable(&v.name, to).map_err(fail)?;
                        let rewritten_ind = db.rewrite_indirect_templates(&v.name, &new_full, false).map_err(fail)?;
                        let dest_dir = new_full.rsplit_once('.').and_then(|(p, _)| db.find_folder(p)).map(|f| f.id).unwrap_or(0);
                        let new_dirs = db.ancestors(dest_dir);
                        let changed = usage::try_rename_in_streams(&mut streams, &|s| usage::move_text(s, v.id, &v.name, &new_full, &old_dirs, &new_dirs)).map_err(fail)?;
                        let after = usage::scan(&db, &streams);
                        let new_uses = usage::uses_of(&after, &new_full);
                        let left = usage::uses_of(&after, &v.name);
                        let broken = after.broken.iter().filter(|b| b.id == v.id).count();
                        let mut stale = usage::stale_links(&streams, v.id, new_full.rsplit('.').next().unwrap_or(&new_full));
                        stale.extend(usage::placeholder_leftovers(&streams, &v.name, false));
                        if usage::chain_errors(&db, &streams) > chains_before {
                            stale.push("cadenas de carpetas que no siguen la jerarquía nueva".into());
                        }
                        if new_uses != old_uses || !left.is_empty() || broken > 0 || !stale.is_empty() {
                            return Err(fail(format!(
                                "no se pudo mover «{}» sin perder usos (antes: {}; después: {}; con el nombre viejo: {}; enlaces rotos: {broken}): no se escribió nada",
                                v.name,
                                old_uses.join("; "),
                                new_uses.join("; "),
                                left.join("; ")
                            )));
                        }
                        usage_cache = Some(after);
                        rewritten.extend(changed);
                        let mut line = format!("movida {} → {new_full} (en {} sitio(s): {})", v.name, new_uses.len(), new_uses.join("; "));
                        if !rewritten_ind.is_empty() {
                            line += &format!("; {} plantilla(s) indirecta(s) actualizada(s)", rewritten_ind.len());
                        }
                        changes.push(line);
                        touched.push(new_full);
                    }
                    VariableEdit::RenameFolder { path, new_name } => {
                        validate::identifier(&format!("{field}.new_name"), new_name.trim())?;
                        let folder = db.find_folder(path.trim().trim_matches('.')).cloned().ok_or_else(|| fail(format!("no hay ninguna carpeta «{}»", path.trim())))?;
                        let inside = |db: &tagdb::TagDb, p: &str| -> Vec<String> {
                            let pre = format!("{p}.");
                            db.vars.iter().filter(|v| !v.system && v.name.starts_with(&pre)).map(|v| v.name.clone()).collect()
                        };
                        let before = usage_cache.take().unwrap_or_else(|| usage::scan(&db, &streams));
                        let old_vars = inside(&db, &folder.path);
                        let old_uses: Vec<Vec<String>> = old_vars.iter().map(|n| usage::uses_of(&before, n)).collect();
                        if let Some((n, p)) = old_vars.iter().zip(&old_uses).find_map(|(n, u)| u.iter().find(|l| l.starts_with("Variables › Variable «")).map(|p| (n, p))) {
                            return Err(fail(format!("«{n}» se usa en {p}: el MCP todavía no reescribe parámetros de referencias indirectas; cámbiala en Vijeo")));
                        }
                        let new_path = db.rename_folder(&folder.path, new_name).map_err(fail)?;
                        let rewritten_ind = db.rewrite_indirect_templates(&folder.path, &new_path, true).map_err(fail)?;
                        let changed = usage::rename_in_streams(&mut streams, &|s| usage::rename_folder_text(s, folder.id, &folder.path, &new_path)).map_err(fail)?;
                        let after = usage::scan(&db, &streams);
                        let moved = |n: &str| format!("{new_path}{}", &n[folder.path.len()..]);
                        let lost: Vec<String> = old_vars
                            .iter()
                            .zip(&old_uses)
                            .filter(|(n, u)| usage::uses_of(&after, &moved(n)) != **u || !usage::uses_of(&after, n).is_empty())
                            .map(|(n, _)| n.clone())
                            .collect();
                        let old_link = format!("{{F,2:1.{},{}}}", folder.id, folder.name);
                        let stale = streams.iter().filter(|(p, _)| !p.ends_with("TagDatabase") && !p.ends_with("NameServer")).any(|(_, b)| objects::strings_in(b, 0).iter().any(|s| s.contains(&old_link)));
                        let stale = stale || !usage::placeholder_leftovers(&streams, &folder.path, true).is_empty();
                        let broken = after.broken.len() > before.broken.len() || stale;
                        if !lost.is_empty() || broken {
                            return Err(fail(format!(
                                "no se pudo renombrar la carpeta «{}» sin perder usos ({}{}): no se escribió nada",
                                folder.path,
                                if lost.is_empty() { String::new() } else { format!("de {}", lost.join(", ")) },
                                if broken { "; quedarían enlaces rotos o con el nombre viejo" } else { "" }
                            )));
                        }
                        usage_cache = Some(after);
                        let sites: usize = old_uses.iter().map(Vec::len).sum();
                        rewritten.extend(changed);
                        let mut line = format!("renombrada la carpeta {} → {new_path} ({} variable(s), {sites} uso(s))", folder.path, old_vars.len());
                        if !rewritten_ind.is_empty() {
                            line += &format!("; {} plantilla(s) indirecta(s) actualizada(s)", rewritten_ind.len());
                        }
                        changes.push(line);
                        touched.extend(old_vars.iter().map(|n| moved(n)));
                    }
                    VariableEdit::MoveFolder { path, to } => {
                        let to = to.trim().trim_matches('.');
                        if !to.is_empty() {
                            names(to)?;
                        }
                        let folder = db.find_folder(path.trim().trim_matches('.')).cloned().ok_or_else(|| fail(format!("no hay ninguna carpeta «{}»", path.trim())))?;
                        let inside = |db: &tagdb::TagDb, p: &str| -> Vec<String> {
                            let pre = format!("{p}.");
                            db.vars.iter().filter(|v| !v.system && v.name.starts_with(&pre)).map(|v| v.name.clone()).collect()
                        };
                        let before = usage_cache.take().unwrap_or_else(|| usage::scan(&db, &streams));
                        let old_vars = inside(&db, &folder.path);
                        let old_uses: Vec<Vec<String>> = old_vars.iter().map(|n| usage::uses_of(&before, n)).collect();
                        if let Some((n, p)) = old_vars.iter().zip(&old_uses).find_map(|(n, u)| u.iter().find(|l| l.starts_with("Variables › Variable «")).map(|p| (n, p))) {
                            return Err(fail(format!("«{n}» se usa en {p}: el MCP todavía no reescribe parámetros de referencias indirectas; cámbiala en Vijeo")));
                        }
                        let old_dirs = db.ancestors(folder.parent);
                        let chains_before = usage::chain_errors(&db, &streams);
                        let new_path = db.move_folder(&folder.path, to).map_err(fail)?;
                        let rewritten_ind = db.rewrite_indirect_templates(&folder.path, &new_path, true).map_err(fail)?;
                        let parent = db.find_folder(&new_path).map(|f| f.parent).unwrap_or(0);
                        let new_dirs = db.ancestors(parent);
                        let changed =
                            usage::try_rename_in_streams(&mut streams, &|s| usage::move_folder_text(s, folder.id, &folder.path, &new_path, &old_dirs, &new_dirs)).map_err(fail)?;
                        let after = usage::scan(&db, &streams);
                        let moved = |n: &str| format!("{new_path}{}", &n[folder.path.len()..]);
                        let lost: Vec<String> = old_vars
                            .iter()
                            .zip(&old_uses)
                            .filter(|(n, u)| usage::uses_of(&after, &moved(n)) != **u || !usage::uses_of(&after, n).is_empty())
                            .map(|(n, _)| n.clone())
                            .collect();
                        // Ninguna cadena de enlaces que no siga la jerarquía nueva, ni nombres en placeholders con la ruta vieja.
                        let stale = usage::chain_errors(&db, &streams) > chains_before || !usage::placeholder_leftovers(&streams, &folder.path, true).is_empty();
                        let broken = after.broken.len() > before.broken.len() || stale;
                        if !lost.is_empty() || broken {
                            return Err(fail(format!(
                                "no se pudo mover la carpeta «{}» sin perder usos ({}{}): no se escribió nada",
                                folder.path,
                                if lost.is_empty() { String::new() } else { format!("de {}", lost.join(", ")) },
                                if broken { "; quedarían enlaces rotos o con la ruta vieja" } else { "" }
                            )));
                        }
                        usage_cache = Some(after);
                        let sites: usize = old_uses.iter().map(Vec::len).sum();
                        rewritten.extend(changed);
                        let mut line = format!("movida la carpeta {} → {new_path} ({} variable(s), {sites} uso(s))", folder.path, old_vars.len());
                        if !rewritten_ind.is_empty() {
                            line += &format!("; {} plantilla(s) indirecta(s) actualizada(s)", rewritten_ind.len());
                        }
                        changes.push(line);
                        touched.extend(old_vars.iter().map(|n| moved(n)));
                    }
                    VariableEdit::AddFolder { path } => {
                        names(path)?;
                        let created = db.add_folder(path).map_err(fail)?;
                        changes.push(if created { format!("creada la carpeta {}", path.trim()) } else { format!("la carpeta {} ya existía", path.trim()) });
                    }
                    VariableEdit::DeleteFolder { path } => {
                        db.delete_folder(path).map_err(fail)?;
                        changes.push(format!("borrada la carpeta {}", path.trim()));
                    }
                    VariableEdit::AddDataType { name, members } => {
                        validate::identifier(&format!("{field}.name"), name.trim())?;
                        let specs: Vec<tagdb::MemberSpec> = members
                            .iter()
                            .map(|m| tagdb::MemberSpec { name: m.name.clone(), data_type: m.data_type.clone(), string_bytes: m.string_bytes })
                            .collect();
                        let code = db.add_data_type(name, &specs).map_err(fail)?;
                        changes.push(format!("creado tipo estructurado {} (código {code}, {} miembro(s))", name.trim(), specs.len()));
                    }
                    VariableEdit::AddStructureVariable { name, data_type, settings, member_settings } => {
                        names(name)?;
                        let ms: BTreeMap<String, tagdb::Settings> = member_settings.iter().map(|(k, v)| (k.clone(), settings_of(v))).collect();
                        db.add_structure_variable(name, data_type, &settings_of(settings), &ms).map_err(fail)?;
                        changes.push(format!("creada estructura {} ({data_type})", name.trim()));
                        touched.push(name.trim().to_owned());
                    }
                    VariableEdit::AddIndirect { name, data_type, template, param_var, description } => {
                        names(name)?;
                        db.add_indirect_variable(name, data_type, template, param_var, description.as_deref()).map_err(fail)?;
                        changes.push(format!("creada variable indirecta {} ({data_type}, plantilla «{template}», parámetro {param_var})", name.trim()));
                        touched.push(name.trim().to_owned());
                    }
                    VariableEdit::SetIndirectTemplate { name, template } => {
                        db.set_indirect_template(name, template).map_err(fail)?;
                        changes.push(format!("cambiada plantilla indirecta de {} → «{template}»", name.trim()));
                        touched.push(name.trim().to_owned());
                    }
                    VariableEdit::RenameAlarmGroup { old_name, new_name } => {
                        validate::identifier(&format!("{field}.new_name"), new_name.trim())?;
                        let id = db.rename_alarm_group(old_name, new_name).map_err(fail)?;
                        changes.push(format!("renombrado grupo de alarmas «{}» → «{}» (id {id})", old_name.trim(), new_name.trim()));
                    }
                }
            }
            db.commit_batch().map_err(|e| VijeoError::Internal(format!("commit TagDb: {e}")))?;
            if let Some(t) = lang.as_mut() {
                t.commit_batch().map_err(|e| VijeoError::Internal(format!("commit LangTable: {e}")))?;
                db.messages = t.texts();
            }
            Ok(())
        })();
        if let Err(e) = apply_res {
            db.abort_batch();
            if let Some(t) = lang.as_mut() {
                t.abort_batch();
            }
            return Err(e);
        }

        let expected = db.variables(&target, true, false);
        let pick = |all: &[VariableInfo]| -> Vec<VariableInfo> { all.iter().filter(|v| touched.iter().any(|t| t.eq_ignore_ascii_case(&v.name))).cloned().collect() };
        if req.dry_run {
            notes.push("dry_run: no se escribió nada".into());
            return Ok(VariablesEditResult { path: dest, written: false, changes, variables: pick(&expected), notes });
        }
        let (tagdb_bytes, ns_bytes) = db.into_streams();
        swx::write_stream(&mut cfb, "/Services/TagDatabase", &tagdb_bytes)?;
        swx::write_stream(&mut cfb, "/Services/NameServer", &ns_bytes)?;
        if let (Some(p), Some(t)) = (&lang_path, &lang) {
            if Some(&t.b) != lang_before.as_ref() {
                swx::write_stream(&mut cfb, p, &t.b)?;
            }
        }
        for (path, bytes) in streams.iter().filter(|(p, _)| rewritten.contains(p)) {
            swx::write_stream(&mut cfb, &path.replace('\\', "/"), bytes)?;
        }
        // Se escribe al lado del destino y sólo se reemplaza si al releerlo las variables son las esperadas.
        let tmp = unique_tmp_path(&dest);
        let written = (|| {
            vdz::replace_swx(vdz, &tmp, &swx::into_bytes(cfb)?)?;
            let (again, _) = read_tagdb(&mut swx::open_vdz(&tmp)?, Some(&target))?;
            let json = |v: &[VariableInfo]| serde_json::to_value(v).unwrap_or_default();
            if json(&again.variables(&target, true, false)) != json(&expected) {
                return Err(VijeoError::Internal("al releer el fichero escrito las variables no son las esperadas: no se reemplazó el destino".into()));
            }
            std::fs::rename(&tmp, &dest).map_err(|e| VijeoError::io(&dest, e))?;
            Ok(again)
        })();
        let again = match written {
            Ok(a) => a,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        };
        self.swx_cache.invalidate(&dest);
        notes.push("compílalo con project_build (path) para comprobar que Vijeo lo acepta; project_show_in_vijeo lo abre en Vijeo".into());
        Ok(VariablesEditResult { path: dest, written: true, changes, variables: pick(&again.variables(&target, true, false)), notes })
    }

    fn file_panel_objects(&self, vdz: &Path, target: Option<&str>, group: Option<&str>, panel: &str) -> VijeoResult<PanelObjectsResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, target)?;
        let res = screens::read_panel_objects(&mut cfb, k, group, panel).map_err(|e| VijeoError::invalid("panel", e))?;
        let panel_path = if res.screen.group == screens::BASE {
            format!("BP:\\{}", res.screen.path())
        } else {
            res.screen.path()
        };
        let mut notes = Vec::new();
        if res.objects.is_empty() {
            notes.push("el panel no tiene objetos".into());
        }
        Ok(PanelObjectsResult { target: names[k].clone(), panel: panel_path, count: res.count, objects: res.objects, notes })
    }

    fn file_actions(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<Vec<ActionInfo>> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        actions_of(&mut cfb, target)
    }

    fn file_panel_reports(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<Vec<PanelReport>> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        panel_reports_of(&mut cfb, target)
    }

    fn validate_vdz(&self, vdz: &Path, opts: &ValidateOptions) -> VijeoResult<ValidationReport> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        report_progress(1, 2, "Validando proyecto offline...");
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        let vopts = vdz_validate::ValidateOptions {
            target: opts.target.clone(),
            include_unused: opts.include_unused,
            include_scripts: opts.include_scripts,
        };
        let rep = vdz_validate::validate_cfb(&mut cfb, self.catalog.get().ok(), &vopts)?;
        report_progress(2, 2, "Validación completada");
        Ok(map_validation_report(rep))
    }

    fn validate_project(&self, p: ProjectId, opts: &ValidateOptions, sync_from_ui: bool) -> VijeoResult<ValidationReport> {
        self.require(Capability::OfflineVariables)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_validate", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        let vopts = vdz_validate::ValidateOptions {
            target: opts.target.clone(),
            include_unused: opts.include_unused,
            include_scripts: opts.include_scripts,
        };
        let rep = vdz_validate::validate_cfb(&mut cfb, self.catalog.get().ok(), &vopts)?;
        Ok(map_validation_report(rep))
    }

    fn vdz_panel_create(&self, req: &VdzPanelCreateRequest) -> VijeoResult<VdzPanelCreateResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let created = screens::create_panel(&mut cfb, k, &req.name, req.folder.as_deref()).map_err(|e| VijeoError::invalid("name", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: no se escribió nada".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("compílalo con project_build (path) para comprobar que Vijeo lo acepta".into());
            true
        };
        Ok(VdzPanelCreateResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: created.group,
            panel_path: format!("BP:\\{}", created.path),
            name: created.name,
            id: created.id,
            notes,
        })
    }

    fn vdz_panel_clone(&self, req: &VdzPanelCloneRequest) -> VijeoResult<VdzPanelCreateResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let created = screens::clone_panel(&mut cfb, k, &req.source_panel, &req.new_name, req.dest_folder.as_deref(), req.empty)
            .map_err(|e| VijeoError::invalid("source_panel", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: no se escribió nada".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("compílalo con project_build (path) para comprobar que Vijeo lo acepta".into());
            true
        };
        Ok(VdzPanelCreateResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: created.group,
            panel_path: format!("BP:\\{}", created.path),
            name: created.name,
            id: created.id,
            notes,
        })
    }

    fn vdz_panel_rename(&self, req: &VdzPanelRenameRequest) -> VijeoResult<VdzPanelRenameResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let renamed = screens::rename_panel(&mut cfb, k, req.group.as_deref(), &req.panel, &req.new_name).map_err(|e| VijeoError::invalid("panel", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: no se escribió nada".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("el PanelID/WindowID no cambia: las acciones que abren el panel siguen valiendo".into());
            true
        };
        Ok(VdzPanelRenameResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: renamed.group,
            old_path: renamed.old_path,
            panel_path: renamed.path,
            name: renamed.name,
            id: renamed.id,
            notes,
        })
    }

    fn vdz_panel_delete(&self, req: &VdzPanelDeleteRequest) -> VijeoResult<VdzPanelDeleteResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let deleted = screens::delete_panel(&mut cfb, k, req.group.as_deref(), &req.panel, req.force).map_err(|e| VijeoError::invalid("panel", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: no se escribió nada".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            if !deleted.dangling_references.is_empty() {
                notes.push("quedaron referencias colgantes (dangling_references): project_build dará error 2010 en cada una".into());
            }
            true
        };
        Ok(VdzPanelDeleteResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: deleted.group,
            panel_path: deleted.path,
            name: deleted.name,
            id: deleted.id,
            dangling_references: deleted.dangling_references,
            notes,
        })
    }

    fn vdz_panel_folder_create(&self, req: &VdzPanelFolderCreateRequest) -> VijeoResult<VdzPanelFolderResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let created = screens::create_folder(&mut cfb, k, &req.folder).map_err(|e| VijeoError::invalid("folder", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: no se escribió nada".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            true
        };
        Ok(VdzPanelFolderResult {
            path: dest,
            written,
            target: names[k].clone(),
            folder: created.path,
            name: created.name,
            notes,
        })
    }

    fn vdz_variables_import(&self, req: &VdzVariablesImportRequest) -> VijeoResult<VdzVariablesImportResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let sources = usize::from(req.csv.is_some()) + usize::from(req.csv_text.is_some()) + usize::from(req.variables.is_some());
        if sources != 1 {
            return Err(VijeoError::invalid("csv", "indica exactamente uno de: csv, csv_text o variables"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        report_progress(1, 3, "Leyendo base de variables...");
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let (mut db, target) = read_tagdb(&mut cfb, req.target.as_deref())?;
        let lang_loaded = langdb::load(&mut cfb, db.active);
        let (lang_path, mut lang) = match lang_loaded {
            Some((p, Ok(t))) => (Some(p), Some(t)),
            _ => (None, None),
        };
        let lang_before = lang.as_ref().map(|t| t.b.clone());
        let opts = tagdb::CsvImportOptions { replace_existing: req.replace_existing, dry_run: req.dry_run };
        report_progress(2, 3, "Importando variables en TagDatabase...");
        let report = if let Some(csv_path) = &req.csv {
            if !csv_path.is_absolute() || !csv_path.is_file() {
                return Err(VijeoError::invalid("csv", format!("{} no es la ruta absoluta de un fichero existente", csv_path.display())));
            }
            let bytes = std::fs::read(csv_path).map_err(|e| VijeoError::io(csv_path, e))?;
            db.import_csv_bytes(&bytes, lang.as_mut(), &opts).map_err(|e| VijeoError::invalid("csv", e))?
        } else if let Some(text) = &req.csv_text {
            db.import_csv(text, lang.as_mut(), &opts).map_err(|e| VijeoError::invalid("csv_text", e))?
        } else {
            let vars = req.variables.as_deref().unwrap_or(&[]);
            let language = req
                .language
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| lang.as_ref().and_then(|t| t.language_names().first().map(|s| (*s).to_owned())))
                .unwrap_or_else(|| "Idioma1".into());
            let v = self.inst.product_version;
            let built = varcsv::build(vars, &language, &format!("{}.{}.{}", v.major, v.minor, v.patch))?;
            db.import_csv(&built.text, lang.as_mut(), &opts).map_err(|e| VijeoError::invalid("variables", e))?
        };
        let written = if req.dry_run {
            notes.push("dry_run: no se escribió nada".into());
            false
        } else {
            let (tagdb_bytes, ns_bytes) = db.into_streams();
            swx::write_stream(&mut cfb, "/Services/TagDatabase", &tagdb_bytes)?;
            swx::write_stream(&mut cfb, "/Services/NameServer", &ns_bytes)?;
            if let (Some(p), Some(t)) = (&lang_path, &lang) {
                if Some(&t.b) != lang_before.as_ref() {
                    swx::write_stream(&mut cfb, p, &t.b)?;
                }
            }
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("compílalo con project_build (path) para comprobar que Vijeo lo acepta".into());
            true
        };
        report_progress(3, 3, "Importación completada");
        Ok(VdzVariablesImportResult {
            path: dest,
            written,
            target,
            added: report.added,
            updated: report.updated,
            skipped: report.skipped,
            folders_created: report.folders_created,
            warnings: report.warnings,
            notes,
        })
    }

    fn vdz_panel_edit(&self, req: &VdzPanelEditRequest) -> VijeoResult<VdzPanelEditResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        if req.operations.is_empty() {
            return Err(VijeoError::invalid("operations", "no hay ninguna operación"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let res = panel_ops::edit_panel_offline_with_frame(
            &mut cfb,
            k,
            req.group.as_deref(),
            &req.panel,
            &req.operations,
            Some(&self.inst.frame_dir),
            req.dry_run,
        )
        .map_err(|e| VijeoError::invalid("operations", e))?;
        let written = if req.dry_run || !res.applied {
            if req.dry_run {
                notes.push("dry_run: no se escribió nada".into());
            }
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("compílalo con project_build (path) para comprobar que Vijeo lo acepta".into());
            true
        };
        notes.extend(res.notes);
        let panel_path = if res.screen.group == screens::BASE {
            format!("BP:\\{}", res.screen.path())
        } else {
            res.screen.path()
        };
        let objects = if req.return_objects { res.objects } else { Vec::new() };
        Ok(VdzPanelEditResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: res.screen.group.to_owned(),
            panel: panel_path,
            applied: res.applied,
            changes: res.changes,
            objects,
            warnings: res.warnings,
            notes,
        })
    }

    fn vdz_panel_insert(&self, req: &VdzPanelInsertRequest) -> VijeoResult<VdzPanelInsertResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        if req.items.is_empty() {
            return Err(VijeoError::invalid("items", "no hay nada que insertar"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let res = panel_ops::insert_panel_offline(
            &mut cfb,
            k,
            req.group.as_deref(),
            &req.panel,
            &req.items,
            Some(&self.inst.frame_dir),
            req.dry_run,
        )
        .map_err(|e| VijeoError::invalid("items", e))?;
        let written = if req.dry_run || !res.applied {
            if req.dry_run {
                notes.push("dry_run: no se escribió nada".into());
            }
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("compílalo con project_build (path) para comprobar que Vijeo lo acepta".into());
            true
        };
        notes.extend(res.notes);
        let panel_path = if res.screen.group == screens::BASE {
            format!("BP:\\{}", res.screen.path())
        } else {
            res.screen.path()
        };
        let objects = if req.return_objects { res.objects } else { Vec::new() };
        Ok(VdzPanelInsertResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: res.screen.group.to_owned(),
            panel: panel_path,
            applied: res.applied,
            changes: res.changes,
            objects,
            warnings: res.warnings,
            notes,
        })
    }
}

impl Vd63Backend {
    /// Valida el destino `.vdz` para una escritura offline y comprueba que ningún proyecto abierto lo use.
    fn prepare_vdz_write(&self, vdz: &Path, save_as: Option<&Path>, overwrite: bool) -> VijeoResult<(PathBuf, Vec<String>)> {
        let dest = match save_as {
            Some(s) => {
                let d = validate::vdz_path("save_as", s, &self.protected)?;
                if d.exists() && !same_path(&d, vdz) && !overwrite {
                    return Err(VijeoError::invalid("save_as", format!("{} ya existe (usa overwrite=true para reemplazarlo)", d.display())));
                }
                d
            }
            None => validate::vdz_path("path", vdz, &self.protected)?,
        };
        if !dest.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid("save_as", format!("la carpeta de {} no existe", dest.display())));
        }
        let mut notes = Vec::new();
        for i in self.pool.lock().unwrap_or_else(|e| e.into_inner()).map.values() {
            let Some(p) = i.path() else { continue };
            if same_path(&p, &dest) {
                return Err(VijeoError::Refused(format!(
                    "{} está abierto como proyecto {}: guárdalo si hace falta, ciérralo con project_close y vuelve a abrirlo después",
                    dest.display(),
                    i.id
                )));
            }
            if same_path(&p, vdz) && i.unsaved.load(Ordering::SeqCst) {
                notes.push(format!("el proyecto {} (abierto sobre este .vdz) tiene cambios sin guardar que no están en el resultado", i.id));
            }
        }
        Ok((dest, notes))
    }

    /// Reemplaza el `.SwxCF` dentro de `src_vdz` escribiendo primero a un temporal único y verificando la relectura.
    fn write_modified_vdz(&self, src_vdz: &Path, dest: &Path, cfb: Cfb) -> VijeoResult<()> {
        let tmp = unique_tmp_path(dest);
        let r = (|| {
            vdz::replace_swx(src_vdz, &tmp, &swx::into_bytes(cfb)?)?;
            swx::open_vdz(&tmp)?;
            std::fs::rename(&tmp, dest).map_err(|e| VijeoError::io(dest, e))
        })();
        if r.is_err() {
            let _ = std::fs::remove_file(&tmp);
        } else {
            self.swx_cache.invalidate(dest);
        }
        r
    }
}

fn map_validation_report(r: vdz_validate::ValidationReport) -> ValidationReport {
    ValidationReport {
        valid: r.valid,
        errors: r.errors,
        warnings: r.warnings,
        info: r.info,
        targets_checked: r.targets_checked,
        diagnostics: r
            .diagnostics
            .into_iter()
            .map(|d| ValidationDiagnostic {
                severity: match d.severity {
                    vdz_validate::DiagnosticSeverity::Error => DiagnosticSeverity::Error,
                    vdz_validate::DiagnosticSeverity::Warning => DiagnosticSeverity::Warning,
                    vdz_validate::DiagnosticSeverity::Info => DiagnosticSeverity::Info,
                },
                code: d.code,
                rule: d.rule,
                target: d.target,
                location: d.location,
                message: d.message,
                hint: d.hint,
            })
            .collect(),
        notes: r.notes,
    }
}

type Cfb = cfb::CompoundFile<std::io::Cursor<Vec<u8>>>;

/// Base de variables del `.vdz` y los nombres de sus targets en orden de creación (el de sus bloques en la base).
fn open_tagdb(cfb: &mut Cfb) -> VijeoResult<(tagdb::TagDb, Vec<String>)> {
    let tag = swx::stream(cfb, "/Services/TagDatabase").ok_or_else(|| VijeoError::Internal("el .vdz no tiene Services/TagDatabase".into()))?;
    let ns = swx::stream(cfb, "/Services/NameServer").ok_or_else(|| VijeoError::Internal("el .vdz no tiene Services/NameServer".into()))?;
    let db = tagdb::TagDb::parse(tag, ns)?;
    let names = swx::target_names(cfb).unwrap_or_default();
    if names.len() != db.targets {
        return Err(VijeoError::Internal(format!("la base de variables tiene {} bloque(s) de target y el proyecto {} target(s)", db.targets, names.len())));
    }
    Ok((db, names))
}

/// Variables de `target` (sin él, las de todos los targets, cada una con el suyo).
fn variables_of(cfb: &mut Cfb, target: Option<&str>, elements: bool, system: bool) -> VijeoResult<Vec<VariableInfo>> {
    let (mut db, names) = open_tagdb(cfb)?;
    let wanted: Vec<usize> = match target {
        Some(t) => vec![target_index(&names, Some(t))?],
        None => (0..names.len()).collect(),
    };
    let mut out = Vec::new();
    for k in wanted {
        db.select(k)?;
        load_messages(cfb, &mut db, k);
        out.extend(db.variables(&names[k], elements, system));
    }
    Ok(out)
}

/// Pantallas de `target` (sin él, de todos los targets), leídas del `.SwxCF` mediante lectura selectiva.
fn screens_of(cfb: &mut Cfb, target: Option<&str>) -> VijeoResult<Vec<ScreenInfo>> {
    let names = swx::target_names(cfb).unwrap_or_default();
    let wanted: Vec<usize> = match target {
        Some(t) => vec![target_index(&names, Some(t))?],
        None => (0..names.len()).collect(),
    };
    let mut out = Vec::new();
    for k in wanted {
        for s in screens::list_screens(cfb, k, true) {
            out.push(ScreenInfo {
                target: names[k].clone(),
                group: s.group.to_owned(),
                path: s.path(),
                name: s.name.clone(),
                number: s.id,
                panel_ref: (s.group == screens::BASE).then(|| format!("BP:\\{}", s.path())),
                window_number: s.window.as_ref().map(|w| w.1),
                window: s.window.map(|w| w.0),
                objects: s.objects,
            });
        }
    }
    Ok(out)
}

/// Acciones globales de `target` (sin él, de todos los targets), leídas offline del `.SwxCF`.
fn actions_of(cfb: &mut Cfb, target: Option<&str>) -> VijeoResult<Vec<ActionInfo>> {
    let names = swx::target_names(cfb).unwrap_or_default();
    let wanted: Vec<usize> = match target {
        Some(t) => vec![target_index(&names, Some(t))?],
        None => (0..names.len()).collect(),
    };
    let mut out = Vec::new();
    for k in wanted {
        let streams: BTreeMap<String, Vec<u8>> = vdz::target_streams_matching(cfb, k, |p| p.ends_with("/ActionsManagerStream")).into_iter().collect();
        let acts = actions::global_actions(&streams, &names[k]).map_err(|e| VijeoError::Internal(format!("error leyendo acciones de «{}»: {e}", names[k])))?;
        out.extend(acts);
    }
    Ok(out)
}

/// Informe de paneles y sus acciones de `target` (sin él, de todos los targets), leído offline del `.SwxCF`.
fn panel_reports_of(cfb: &mut Cfb, target: Option<&str>) -> VijeoResult<Vec<PanelReport>> {
    let names = swx::target_names(cfb).unwrap_or_default();
    let wanted: Vec<usize> = match target {
        Some(t) => vec![target_index(&names, Some(t))?],
        None => (0..names.len()).collect(),
    };
    let mut out = Vec::new();
    for k in wanted {
        let streams: BTreeMap<String, Vec<u8>> = vdz::target_streams_matching(cfb, k, |p| {
            let in_screens = p.contains("/WindowList/") || p.contains("/PopupWindowList/");
            if !in_screens {
                return false;
            }
            let name = p.rsplit('/').next().unwrap_or("");
            matches!(name, "WindowList" | "FolderList" | "WindowEditorProperties" | "WindowObject" | "PopupWindows" | "PageListProperties" | "ActionsManagerStream")
        })
        .into_iter()
        .collect();
        out.extend(actions::panel_reports(&streams, &names[k]));
    }
    Ok(out)
}

/// Uso de las variables de `target` (sin él, de todos los targets).
fn usage_of(cfb: &mut Cfb, target: Option<&str>, system: bool) -> VijeoResult<VariableUsage> {
    let (mut db, names) = open_tagdb(cfb)?;
    let wanted: Vec<usize> = match target {
        Some(t) => vec![target_index(&names, Some(t))?],
        None => (0..names.len()).collect(),
    };
    let mut out = VariableUsage { references: Vec::new(), broken: Vec::new() };
    for k in wanted {
        db.select(k)?;
        let mut u = usage::scan(&db, &target_streams(cfb, k));
        let with_members: BTreeSet<String> = u.references.keys().filter_map(|n| n.rsplit_once('.')).map(|(p, _)| p.to_owned()).collect();
        for v in db.variables(&names[k], true, system) {
            let mut references: Vec<String> = u.references.remove(&v.name).map(|s| s.into_iter().collect()).unwrap_or_default();
            // Una instancia de estructura se usa si se usa alguno de sus miembros (cada uno sale aparte).
            if references.is_empty() && with_members.contains(&v.name) && db.find_var(&v.name).is_some() {
                references.push(format!("(miembros de «{}»)", v.name));
            }
            out.references.push(CrossReference { target: names[k].clone(), variable: v.name, references });
        }
        out.broken.extend(u.broken.into_iter().map(|b| BrokenLink { target: names[k].clone(), location: b.location, name: b.name, id: b.id }));
    }
    Ok(out)
}

/// Posición de `target` entre los del proyecto (sin distinguir mayúsculas); sin él, el único que hay.
fn target_index(names: &[String], target: Option<&str>) -> VijeoResult<usize> {
    match target {
        Some(t) => names.iter().position(|n| n.eq_ignore_ascii_case(t.trim())).ok_or_else(|| VijeoError::TargetNotFound(t.to_owned())),
        None if names.len() == 1 => Ok(0),
        None => Err(VijeoError::invalid("target", format!("el proyecto tiene {} targets ({}): indica cuál", names.len(), names.join(", ")))),
    }
}

/// Base de variables del `.vdz` lista para leer y editar las de `target` (sin él, las del único target), y su nombre.
fn read_tagdb(cfb: &mut Cfb, target: Option<&str>) -> VijeoResult<(tagdb::TagDb, String)> {
    let (mut db, names) = open_tagdb(cfb)?;
    let k = target_index(&names, target)?;
    db.select(k)?;
    load_messages(cfb, &mut db, k);
    Ok((db, names[k].clone()))
}

/// Textos del target `k` (mensajes de alarma) en `db.messages`; si la tabla no está o no se reconoce, sin mensajes.
fn load_messages(cfb: &mut Cfb, db: &mut tagdb::TagDb, k: usize) {
    if let Some((_, Ok(t))) = langdb::load(cfb, k) {
        db.messages = t.texts();
    }
}

/// Ficheros del `.vdz` donde se buscan los usos de una variable del target `k`: filtra antes de leer bytes.
fn target_streams(cfb: &mut Cfb, k: usize) -> Vec<(String, Vec<u8>)> {
    vdz::target_streams_matching(cfb, k, |_| true)
}

fn settings_of(s: &VariableSettings) -> tagdb::Settings {
    tagdb::Settings {
        source: s.source.clone(),
        scan_group: s.scan_group.clone(),
        address: s.address.clone(),
        description: s.description.clone(),
        initial_value: s.initial_value.clone(),
        logging_group: s.logging_group.clone(),
        string_bytes: s.string_bytes,
    }
}

fn extra_settings_of(s: &VariableSettings) -> tagdb::ExtraSettings {
    tagdb::ExtraSettings {
        sharing: s.sharing.clone(),
        retentive: s.retentive,
        input_range: s.input_range.as_ref().map(|r| tagdb::InputRangeSpec { enabled: r.enabled, min: r.min, max: r.max }),
        data_scaling: s.data_scaling.as_ref().map(|d| tagdb::DataScalingSpec {
            enabled: d.enabled,
            raw_min: d.raw_min,
            raw_max: d.raw_max,
            scaled_min: d.scaled_min,
            scaled_max: d.scaled_max,
        }),
    }
}

fn has_extra_settings(e: &tagdb::ExtraSettings) -> bool {
    e.sharing.is_some() || e.retentive.is_some() || e.input_range.is_some() || e.data_scaling.is_some()
}

fn alarm_of(a: &vijeo_core::AlarmSettings) -> tagdb::AlarmSettings {
    tagdb::AlarmSettings { enabled: a.enabled, message: a.message.clone(), trigger: a.trigger.clone(), severity: a.severity, group: a.group.clone() }
}

/// ¿Trae `set` algo además de la alarma?
fn has_plain_settings(s: &VariableSettings) -> bool {
    s.source.is_some() || s.scan_group.is_some() || s.address.is_some() || s.description.is_some() || s.initial_value.is_some() || s.logging_group.is_some() || s.string_bytes.is_some()
}

/// Misma ruta, sin distinguir mayúsculas ni el tipo de barra.
fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\");
    norm(a).eq_ignore_ascii_case(&norm(b))
}

impl ReportOps for Vd63Backend {
    fn export_xml(&self, p: ProjectId, dir: &Path, overwrite: bool) -> VijeoResult<XmlExportResult> {
        self.require(Capability::Reports)?;
        let dir = validate::output_dir("dir", dir, &self.protected)?;
        std::fs::create_dir_all(&dir).map_err(|e| VijeoError::io(&dir, e))?;
        let inst = self.get(p)?;
        let name = inst.name();
        let out = dir.join(format!("{name}.vxml"));
        let images_dir = dir.join(&name);
        if (out.exists() || images_dir.exists()) && !overwrite {
            return Err(VijeoError::invalid("dir", format!("ya existe {} o la carpeta {} (usa overwrite=true)", out.display(), images_dir.display())));
        }
        report_progress(1, 2, "Exportando proyecto a .vxml...");
        let temp = inst.with_ui("Export Project", |u| {
            u.export_xml(&out)?;
            Ok(u.temp_name().to_owned())
        })?;
        // La copia de trabajo se llama como el proyecto temporal: el XML lleva el nombre del proyecto.
        let text = reports::decode_text(&std::fs::read(&out).map_err(|e| VijeoError::io(&out, e))?);
        let text = rename_exported_project(&text, &temp, &name);
        std::fs::write(&out, text.as_bytes()).map_err(|e| VijeoError::io(&out, e))?;
        let doc = vxml::parse(&text)?;
        let targets = vxml::targets(&doc);
        let images = std::fs::read_dir(&images_dir).map(|rd| rd.filter_map(Result::ok).filter(|e| e.path().is_file()).count()).unwrap_or(0);
        report_progress(2, 2, "Exportación completada");
        Ok(XmlExportResult {
            path: out,
            images_dir: images_dir.is_dir().then_some(images_dir),
            images,
            targets: targets.len(),
            panels: targets.iter().map(|t| vxml::base_panel_refs(*t).len()).sum(),
        })
    }

    fn panels(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<Vec<PanelReport>> {
        self.require(Capability::Reports)?;
        let inst = self.get(p)?;
        if inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("report_panels", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        panel_reports_of(&mut cfb, target)
    }

    fn actions(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<Vec<ActionInfo>> {
        self.require(Capability::Reports)?;
        let inst = self.get(p)?;
        if inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("report_actions", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        actions_of(&mut cfb, target)
    }

    fn lint_scripts(&self, p: ProjectId, target: Option<&str>, script: Option<&str>) -> VijeoResult<Vec<ScriptLint>> {
        self.require(Capability::ScriptLint)?;
        let inst = self.get(p)?;
        if inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("lint_scripts", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        self.lint_cfb_scripts(&mut cfb, target, script)
    }

    fn lint_file_scripts(&self, vdz: &Path, target: Option<&str>, script: Option<&str>) -> VijeoResult<Vec<ScriptLint>> {
        self.require(Capability::ScriptLint)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        self.lint_cfb_scripts(&mut cfb, target, script)
    }
}

impl Vd63Backend {
    /// Revisa scripts directamente desde un `.SwxCF` (offline o copia de trabajo) en un solo lote `compile_batch`.
    fn lint_cfb_scripts(&self, cfb: &mut Cfb, target: Option<&str>, script: Option<&str>) -> VijeoResult<Vec<ScriptLint>> {
        let (mut db, names) = open_tagdb(cfb)?;
        let wanted: Vec<usize> = match target {
            Some(t) => vec![target_index(&names, Some(t))?],
            None => (0..names.len()).collect(),
        };
        if script.is_some() && wanted.len() > 1 {
            return Err(VijeoError::invalid("target", "el proyecto tiene varios targets: indica contra cuál revisar el script"));
        }
        let target_cfgs = swx::read_targets(cfb, None);

        struct TargetWork {
            name: String,
            ctx: lint::Context,
            symbols: Vec<script::Symbol>,
            objects: Vec<script::ObjectSymbol>,
            locations: Vec<String>,
            raw_scripts: Vec<String>,
            norm_scripts: Vec<String>,
        }

        let mut works = Vec::new();
        for k in wanted {
            db.select(k)?;
            let streams: BTreeMap<String, Vec<u8>> = vdz::target_streams_matching(cfb, k, |p| {
                let name = p.rsplit('/').next().unwrap_or("");
                matches!(
                    name,
                    "ActionsManagerStream" | "GraphicalObject" | "WindowList" | "FolderList" | "WindowEditorProperties" | "WindowObject" | "PopupWindows" | "PageListProperties"
                )
            })
            .into_iter()
            .collect();
            let screen_list = screens::screens(&streams);
            let tcfg = target_cfgs.iter().find(|t| t.name.eq_ignore_ascii_case(&names[k]));
            let ctx = vdz_validate::build_lint_context(&db, &screen_list, &streams, tcfg);
            let symbols = script::symbols_from_tagdb(&db);
            let objects = ctx.compiler_objects();
            let (locations, raw_scripts): (Vec<String>, Vec<String>) = match script {
                Some(code) => (vec!["script".to_owned()], vec![code.to_owned()]),
                None => actions::extract_scripts(&streams).into_iter().map(|s| (s.location, s.source)).unzip(),
            };
            let norm_scripts: Vec<String> = raw_scripts.iter().map(|s| script::normalize(s)).collect();
            works.push(TargetWork { name: names[k].clone(), ctx, symbols, objects, locations, raw_scripts, norm_scripts });
        }

        let batches: Vec<script::CompileBatch<'_>> = works
            .iter()
            .map(|w| script::CompileBatch { symbols: &w.symbols, objects: &w.objects, scripts: &w.norm_scripts })
            .collect();
        let compiled_all = if script::is_available(&self.inst.frame_dir) {
            Some(script::compile_batch(&self.inst.frame_dir, &batches))
        } else {
            None
        };

        let mut out = Vec::new();
        for (ti, w) in works.into_iter().enumerate() {
            for (si, (location, code)) in w.locations.into_iter().zip(w.raw_scripts).enumerate() {
                let mut issues = lint::lint(&code, &w.ctx);
                let (compiles, compiler_note) = match &compiled_all {
                    Some(Ok(results)) => {
                        let check = lint::merge_compiler(&issues, &results[ti][si], &w.ctx);
                        issues.extend(check.issues);
                        issues.sort_by_key(|x| (x.line, x.column));
                        (check.compiles, check.note)
                    }
                    Some(Err(e)) => (None, Some(format!("no se pudo usar el compilador de Vijeo: {e}"))),
                    None => (None, Some("compilador de scripts de Vijeo no disponible en esta instalación (sólo análisis estático)".into())),
                };
                out.push(ScriptLint {
                    target: w.name.clone(),
                    location,
                    script_type: None,
                    lines: code.lines().count(),
                    compiles,
                    compiler_note,
                    issues,
                });
            }
        }
        Ok(out)
    }
}

impl VariableOps for Vd63Backend {
    fn lookup(&self, p: ProjectId, target: &str, name: &str) -> VijeoResult<VariableLookup> {
        self.require(Capability::VariableLookup)?;
        let inst = self.get(p)?;
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        lookup_in_cfb(&mut cfb, Some(target), name)
    }

    fn file_lookup(&self, vdz: &Path, target: Option<&str>, name: &str) -> VijeoResult<VariableLookup> {
        self.require(Capability::VariableLookup)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        lookup_in_cfb(&mut cfb, target, name)
    }

    fn import_csv(&self, req: &VariableImportRequest) -> VijeoResult<VariableImportResult> {
        self.require(Capability::VariableImport)?;
        let inst = self.get(req.project)?;
        let targets = self.targets_of(&inst)?;
        let t = match req.target.as_deref() {
            Some(n) => select_target(targets, Some(n))?.remove(0),
            None if targets.len() == 1 => targets.into_iter().next().unwrap(),
            None => {
                let names: Vec<&str> = targets.iter().map(|t| t.name.as_str()).collect();
                return Err(VijeoError::invalid("target", format!("el proyecto tiene {} targets ({}): indica cuál", names.len(), names.join(", "))));
            }
        };
        let mut warnings = Vec::new();
        let mut notes = Vec::new();
        let (csv, expected) = match (&req.csv, &req.variables) {
            (Some(_), Some(_)) => return Err(VijeoError::invalid("csv", "indica csv o variables, no los dos")),
            (None, None) => return Err(VijeoError::invalid("variables", "falta csv o variables")),
            (Some(path), None) => {
                if req.language.is_some() {
                    return Err(VijeoError::invalid("language", "sólo con variables"));
                }
                if !path.is_absolute() || !path.is_file() || !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv")) {
                    return Err(VijeoError::invalid("csv", format!("{} no es la ruta absoluta de un .csv que exista", path.display())));
                }
                (path.clone(), None)
            }
            (None, Some(vars)) => {
                // El CSV OEM es el único formato probado a importar.
                let g = self.generate_csv(vars, req.language.as_deref(), CsvEncoding::Oem, Some((req.project, Some(&t.name))))?;
                warnings.extend(g.warnings);
                notes.extend(g.notes);
                if !g.repeated.is_empty() {
                    let what = if req.replace_existing { "se reemplazan" } else { "no se tocan (replace_existing=false)" };
                    warnings.push(format!(
                        "{} variable(s) ya existen en el target y {what}: {}",
                        g.repeated.len(),
                        g.repeated.iter().take(20).cloned().collect::<Vec<_>>().join(", ")
                    ));
                }
                let dir = inst.work.join("import");
                std::fs::create_dir_all(&dir).map_err(|e| VijeoError::io(&dir, e))?;
                let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or_default();
                let path = dir.join(format!("variables-{stamp}.csv"));
                std::fs::write(&path, &g.bytes).map_err(|e| VijeoError::io(&path, e))?;
                (path, Some(g.variables))
            }
        };
        report_progress(1, 2, "Importando variables en Vijeo-Designer...");
        let r = inst.with_ui("Import Variables", |u| u.import_variables(&t.name, &csv, req.replace_existing));
        self.swx_cache.invalidate(&inst.swx_path);
        // Aunque falle, Vijeo puede haber cambiado algo antes de pararse.
        inst.mark_unsaved();
        // Las líneas de la ventana de salida empiezan con caracteres de control (`\u{1}\u{2}`, `\u{1}\u{c}`).
        let feedback: Vec<String> = r?.lines().map(|l| l.trim_start_matches(char::is_control).to_owned()).collect();
        report_progress(2, 2, "Importación completada");
        let imported = feedback.iter().find_map(|l| l.strip_suffix(" variables were imported.").or_else(|| l.strip_suffix(" variable was imported.")).and_then(|n| n.trim().parse().ok()));
        if let (Some(n), Some(want)) = (imported, expected) {
            if n != want {
                warnings.push(format!("se pidieron {want} variables y Vijeo dice haber importado {n}"));
            }
        }
        if imported.is_none() {
            warnings.push("Vijeo no dijo cuántas variables importó: compruébalo con vdz_variable_list".into());
        }
        notes.push("el proyecto queda con cambios sin guardar en el .vdz: project_save para conservarlos".into());
        Ok(VariableImportResult { target: t.name, csv, imported, feedback, warnings, notes })
    }
}

fn lookup_in_cfb(cfb: &mut Cfb, target: Option<&str>, name: &str) -> VijeoResult<VariableLookup> {
    let (db, tname) = read_tagdb(cfb, target)?;
    let want = name.trim();
    let v = db.variables(&tname, true, true).into_iter().find(|v| v.name.eq_ignore_ascii_case(want));
    Ok(VariableLookup {
        name: name.to_owned(),
        exists: v.is_some(),
        data_type: v.map(|v| v.data_type).filter(|t| !t.is_empty()),
    })
}

impl CatalogOps for Vd63Backend {
    fn families(&self) -> Vec<FamilyInfo> {
        self.catalog.get().ok().map(|c| c.families.clone()).unwrap_or_default()
    }

    fn models(&self, filter: &ModelFilter) -> Vec<ModelInfo> {
        self.catalog.get().ok().map(|c| c.filter(filter)).unwrap_or_default()
    }

    fn resolve(&self, selector: &ModelSelector) -> VijeoResult<ResolvedModel> {
        self.catalog_ref()?.resolve(selector)
    }

    fn identify(&self, hmi_type: &str) -> Option<ModelRef> {
        self.catalog.get().ok()?.identify(hmi_type)
    }

    fn drivers(&self, filter: &DriverFilter) -> Vec<DriverInfo> {
        drivers::filter(&self.drivers, filter)
    }

    fn probe_models(&self, filter: &ModelFilter, progress: &mut dyn FnMut(&ModelProbe)) -> VijeoResult<ModelProbeReport> {
        self.require(Capability::TargetManage)?;
        let cache = self.probe_cache.clone().ok_or_else(|| VijeoError::invalid("cache_dir", "no hay carpeta de caché (%LOCALAPPDATA% no está definida): usa --cache-dir"))?;
        let t0 = Instant::now();
        // `creatable` no cuenta: se prueban también los que la regla descarta por licencia.
        let models = self.catalog_ref()?.filter(&ModelFilter { creatable: None, ..filter.clone() });
        // El asistente sólo ofrece las familias activas en Targets.dat (las únicas con nombre de familia).
        let (todo, inactive): (Vec<ModelInfo>, Vec<ModelInfo>) = models.into_iter().partition(|m| m.family_name.is_some());
        let skipped = inactive.iter().map(|m| format!("{}: su familia está desactivada en Targets.dat", m.internal_name)).collect();
        let mut project = None;
        let mut probed = Vec::new();
        for m in &todo {
            let mut p = self.probe_one(&mut project, m);
            if p.outcome == ProbeOutcome::Failed {
                // Un fallo no dice nada del modelo: otra vez, ya con un proyecto nuevo.
                tracing::warn!(model = %m.internal_name, "la prueba falló ({}): se repite", p.detail.as_deref().unwrap_or(""));
                p = self.probe_one(&mut project, m);
            }
            progress(&p);
            probed.push(p);
            // Lo que va saliendo queda guardado aunque la prueba no termine.
            if let Err(e) = probe::store(&cache, &self.inst, &probed) {
                tracing::warn!("no se pudo guardar la caché de --probe-models: {e}");
            }
        }
        self.drop_probe_project(&mut project);
        probe::store(&cache, &self.inst, &probed)?;
        Ok(ModelProbeReport { cache, probed, skipped, duration_ms: t0.elapsed().as_millis() as u64 })
    }
}

/// Factoría del backend 6.3.
pub struct Vd63Factory;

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
    use super::*;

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
}
