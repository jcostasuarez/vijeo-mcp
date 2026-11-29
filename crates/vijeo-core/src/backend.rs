use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use schemars::JsonSchema;
use serde::Serialize;

use crate::*;

/// Callback opcional de progreso para operaciones largas (`progress`, `total`, `message`).
pub type ProgressCallback = Arc<dyn Fn(u64, u64, &str) + Send + Sync>;

thread_local! {
    static PROGRESS_CB: RefCell<Option<ProgressCallback>> = const { RefCell::new(None) };
}

/// Ejecuta `f` en el hilo actual con un callback de progreso activo (restaura el anterior al salir).
pub fn with_progress<R>(cb: ProgressCallback, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<ProgressCallback>);
    impl Drop for Reset {
        fn drop(&mut self) {
            PROGRESS_CB.with(|cell| *cell.borrow_mut() = self.0.take());
        }
    }
    let prev = PROGRESS_CB.with(|cell| cell.borrow_mut().replace(cb));
    let _reset = Reset(prev);
    f()
}

/// Notifica progreso al callback activo del hilo actual, si lo hay.
pub fn report_progress(progress: u64, total: u64, message: &str) {
    PROGRESS_CB.with(|cell| {
        if let Some(cb) = cell.borrow().as_ref() {
            cb(progress, total, message);
        }
    });
}

/// Configuración común a todos los backends (viene de la línea de comandos del MCP).
#[derive(Debug, Clone)]
pub struct BackendConfig {
    /// Máximo de proyectos abiertos a la vez (una instancia de Vijeo por proyecto).
    pub max_instances: usize,
    /// Espera máxima a que Vijeo arranque (abrir un proyecto tiene además un mínimo propio en el backend).
    pub start_timeout: Duration,
    /// Tiempo límite por defecto de una operación (guardar, exportar, un asistente…).
    pub call_timeout: Duration,
    /// Tiempo límite de las compilaciones.
    pub build_timeout: Duration,
    /// Tiempo que un `MessageBox` puede seguir abierto antes de abortar la llamada.
    pub dialog_grace: Duration,
    /// Carpetas donde nunca se abre ni se guarda nada (además del workspace de Vijeo-Manager).
    pub protected_dirs: Vec<PathBuf>,
    /// Carpeta de caché (p.ej. resultado de validar modelos en vivo).
    pub cache_dir: Option<PathBuf>,
}

impl Default for BackendConfig {
    fn default() -> Self {
        Self {
            max_instances: 3,
            start_timeout: Duration::from_secs(30),
            call_timeout: Duration::from_secs(60),
            build_timeout: Duration::from_secs(600),
            dialog_grace: Duration::from_millis(1500),
            protected_dirs: Vec::new(),
            cache_dir: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BackendInfo {
    /// Identificador del backend (`vd63`).
    pub id: String,
    pub product_version: Version,
    pub support: Support,
    pub frame_dir: PathBuf,
    /// Carpetas protegidas efectivas (workspace de Vijeo-Manager incluido).
    pub protected_dirs: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InstanceState {
    Starting,
    Ready,
    Busy,
    Crashed,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct InstanceStatus {
    pub project: Option<ProjectId>,
    pub project_name: Option<String>,
    pub pid: Option<u32>,
    pub state: InstanceState,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BackendStatus {
    pub instances: Vec<InstanceStatus>,
    pub max_instances: usize,
    /// Carpetas `M5DTemPHolder*` de procesos que ya no existen (Vijeo las borra en su próximo arranque).
    pub orphan_temp_dirs: Vec<PathBuf>,
}

/// Un backend implementa una versión concreta de Vijeo. Los métodos son síncronos: la capa MCP
/// los ejecuta con `spawn_blocking`. Cada grupo de operaciones es opcional según sus capacidades.
pub trait Backend: Send + Sync {
    fn info(&self) -> BackendInfo;
    fn capabilities(&self) -> &CapabilitySet;
    fn status(&self) -> BackendStatus;
    fn projects(&self) -> Option<&dyn ProjectOps> {
        None
    }
    fn targets(&self) -> Option<&dyn TargetOps> {
        None
    }
    fn build(&self) -> Option<&dyn BuildOps> {
        None
    }
    fn reports(&self) -> Option<&dyn ReportOps> {
        None
    }
    fn variables(&self) -> Option<&dyn VariableOps> {
        None
    }
    fn catalog(&self) -> Option<&dyn CatalogOps> {
        None
    }
    fn config(&self) -> Option<&dyn ConfigOps> {
        None
    }
    fn files(&self) -> Option<&dyn FileOps> {
        None
    }
    fn panels(&self) -> Option<&dyn PanelOps> {
        None
    }
    /// Cierra todos los proyectos (sin guardar) y termina todas las instancias de Vijeo.
    fn shutdown(&self) -> VijeoResult<()>;
}

pub trait ProjectOps: Send + Sync {
    /// Crea un proyecto con un target (Vijeo no admite proyectos sin target) y lo guarda en `save_as` (`.vdz`).
    fn new_project(&self, name: &str, save_as: &Path, overwrite: bool, target: &str, model: &ModelSelector) -> VijeoResult<ProjectInfo>;
    fn open(&self, vdz: &Path) -> VijeoResult<ProjectInfo>;
    /// Guarda en la ruta actual o en `to` (guardar como).
    fn save(&self, p: ProjectId, to: Option<&Path>, overwrite: bool) -> VijeoResult<ProjectInfo>;
    /// Cierra el proyecto y su instancia. Falla si hay cambios sin guardar salvo con `discard`.
    fn close(&self, p: ProjectId, discard: bool) -> VijeoResult<()>;
    fn info(&self, p: ProjectId) -> VijeoResult<ProjectInfo>;
    fn list(&self) -> Vec<ProjectSummary>;
    /// Cambia el nombre del proyecto (no el del `.vdz`).
    fn rename(&self, p: ProjectId, name: &str) -> VijeoResult<ProjectInfo>;
    /// Abre un `.vdz` (`path`, o el de un proyecto abierto) en una ventana de Vijeo del usuario, como el doble clic:
    /// Vijeo lo importa a su lista de proyectos. Se niega si ya hay uno con ese nombre en la lista.
    fn show_in_vijeo(&self, path: Option<&Path>, project: Option<ProjectId>) -> VijeoResult<ShownProject>;
}

pub trait TargetOps: Send + Sync {
    fn list(&self, p: ProjectId) -> VijeoResult<Vec<TargetInfo>>;
    fn add(&self, p: ProjectId, name: &str, model: &ModelSelector) -> VijeoResult<TargetInfo>;
    fn delete(&self, p: ProjectId, target: &str) -> VijeoResult<()>;
    fn rename(&self, p: ProjectId, target: &str, new_name: &str) -> VijeoResult<TargetInfo>;
    /// Abre el panel en la ventana de Vijeo, como al hacer doble clic en el Navigator. `panel` es la ruta de
    /// vdz_panel_list (`BP:\Carpeta\Panel`) o la ruta sin `BP:\`.
    fn open_panel(&self, p: ProjectId, target: &str, panel: &str) -> VijeoResult<PanelRef>;
    /// Crea un panel base vacío en el target (con `name`, o el `Panel<n>` que le dé Vijeo) y lo deja abierto.
    /// Con `kind` popup, una ventana emergente nueva (`Window<n>`, con su panel dentro).
    fn create_panel(&self, p: ProjectId, target: &str, kind: PanelKind, name: Option<&str>) -> VijeoResult<CreatedPanel>;
    /// Añade un equipo de comunicación al target, en un driver que ya tiene o en uno nuevo.
    fn add_equipment(&self, req: &EquipmentAddRequest) -> VijeoResult<EquipmentAddResult>;
    /// Renombra un panel base o una ventana emergente. `panel`: ruta de vdz_panel_list (`BP:\Carpeta\Panel`), ruta sin
    /// `BP:\` o nombre si no hay otro igual; en los popups, el nombre (o `Carpeta\Ventana`) de la ventana.
    fn rename_panel(&self, p: ProjectId, target: &str, kind: PanelKind, panel: &str, new_name: &str) -> VijeoResult<RenamedPanel>;
    /// Borra un panel base o una ventana emergente. Con referencias a ella (acciones, panel inicial…) se niega
    /// salvo con `force`, y entonces las devuelve como colgantes.
    fn delete_panel(&self, p: ProjectId, target: &str, kind: PanelKind, panel: &str, force: bool) -> VijeoResult<DeletedPanel>;
}

pub trait BuildOps: Send + Sync {
    fn build_project(&self, p: ProjectId) -> VijeoResult<BuildResult>;
    fn build_target(&self, p: ProjectId, target: &str) -> VijeoResult<BuildResult>;
    /// Compila una copia de un `.vdz` en una instancia de Vijeo sin COM y la descarta (el original no se
    /// toca). Con `target`, sólo cuentan los mensajes de ese target.
    fn build_file(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<BuildResult>;
    /// Contenido actual de la ventana de salida de la instancia del proyecto.
    fn feedback(&self, p: ProjectId) -> VijeoResult<FeedbackLog>;
}

pub trait ConfigOps: Send + Sync {
    /// Configuración del proyecto abierto, leída de su `.vdz` (el último guardado).
    fn project_config(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<ProjectConfig>;
    /// Configuración de un `.vdz` cualquiera, sin abrirlo en Vijeo.
    fn file_config(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<ProjectConfig>;
    /// Aplica `changes` a un target de `vdz` sin Vijeo y guarda el resultado en `save_as` (o en `vdz`).
    /// `target` puede faltar si el proyecto sólo tiene uno. Con `dry_run` no escribe nada.
    fn edit_file_config(
        &self,
        vdz: &Path,
        target: Option<&str>,
        changes: &TargetConfigChanges,
        save_as: Option<&Path>,
        overwrite: bool,
        dry_run: bool,
    ) -> VijeoResult<ConfigEditResult>;
    /// Variables de un `.vdz` leídas de su base de variables, sin Vijeo: las de `target` o, sin él, las de todos. Con
    /// `elements`, también los miembros de las instancias de estructura; con `system`, las del sistema (`_…`).
    fn file_variables(&self, vdz: &Path, target: Option<&str>, elements: bool, system: bool) -> VijeoResult<Vec<VariableInfo>>;
    /// Lo mismo sobre un proyecto abierto: guarda su copia de trabajo en Vijeo (sin tocar el `.vdz`) y la lee.
    fn project_variables(&self, p: ProjectId, target: Option<&str>, elements: bool, system: bool) -> VijeoResult<Vec<VariableInfo>>;
    /// Dónde se usa cada variable de un `.vdz` (pantallas y sus objetos, acciones, alarmas, otras variables…), sin
    /// Vijeo, y qué enlaces apuntan a variables que ya no existen. Con `system`, también las variables del sistema.
    fn file_usage(&self, vdz: &Path, target: Option<&str>, system: bool) -> VijeoResult<VariableUsage>;
    /// Lo mismo sobre un proyecto abierto: guarda su copia de trabajo en Vijeo (sin tocar el `.vdz`) y la lee.
    fn project_usage(&self, p: ProjectId, target: Option<&str>, system: bool) -> VijeoResult<VariableUsage>;
    /// Pantallas de un `.vdz` (paneles base con sus carpetas, maestros y ventanas emergentes), sin Vijeo: las de
    /// `target` o, sin él, las de todos.
    fn file_screens(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<Vec<ScreenInfo>>;
    /// Lo mismo sobre un proyecto abierto: guarda su copia de trabajo en Vijeo (sin tocar el `.vdz`) y la lee.
    fn project_screens(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<Vec<ScreenInfo>>;
    /// Crea, cambia y borra variables y carpetas directamente en un `.vdz`, sin Vijeo.
    fn edit_file_variables(&self, req: &VariablesEditRequest) -> VijeoResult<VariablesEditResult>;
    /// Variante de `project_variables` con control explícito de `sync_from_ui` (`false` evita el `Ctrl+S` de 2–8s).
    fn project_variables_sync(&self, p: ProjectId, target: Option<&str>, elements: bool, system: bool, _sync_from_ui: bool) -> VijeoResult<Vec<VariableInfo>> {
        self.project_variables(p, target, elements, system)
    }
    /// Variante de `project_usage` con control explícito de `sync_from_ui`.
    fn project_usage_sync(&self, p: ProjectId, target: Option<&str>, system: bool, _sync_from_ui: bool) -> VijeoResult<VariableUsage> {
        self.project_usage(p, target, system)
    }
    /// Variante de `project_screens` con control explícito de `sync_from_ui`.
    fn project_screens_sync(&self, p: ProjectId, target: Option<&str>, _sync_from_ui: bool) -> VijeoResult<Vec<ScreenInfo>> {
        self.project_screens(p, target)
    }
    /// Edición extendida de configuración de un target (ETH1, ETH2, propiedades/renombre, `DriverConfig`, equipos).
    fn edit_file_config_extended(
        &self,
        _vdz: &Path,
        _target: Option<&str>,
        _changes: &ExtendedTargetConfigChanges,
        _save_as: Option<&Path>,
        _overwrite: bool,
        _dry_run: bool,
    ) -> VijeoResult<ConfigEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::ConfigEdit, version: String::new(), reason: "edit_file_config_extended no soportado".into() })
    }
    /// Objetos de un panel (base, popup o maestro) leídos offline del `.vdz`.
    fn file_panel_objects(&self, _vdz: &Path, _target: Option<&str>, _group: Option<&str>, _panel: &str) -> VijeoResult<PanelObjectsResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "file_panel_objects no soportado".into() })
    }
    /// Objetos de un panel (base, popup o maestro) leídos del `.SwxCF` de un proyecto abierto (sin portapapeles).
    fn project_panel_objects_sync(
        &self,
        _p: ProjectId,
        _target: Option<&str>,
        _group: Option<&str>,
        _panel: &str,
        _sync_from_ui: bool,
    ) -> VijeoResult<PanelObjectsResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "project_panel_objects_sync no soportado".into() })
    }
    /// Acciones globales de un `.vdz` leídas offline del `.SwxCF`.
    fn file_actions(&self, _vdz: &Path, _target: Option<&str>) -> VijeoResult<Vec<ActionInfo>> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "file_actions no soportado".into() })
    }
    /// Acciones globales de un proyecto abierto leídas del `.SwxCF` con control explícito de `sync_from_ui`.
    fn project_actions_sync(&self, _p: ProjectId, _target: Option<&str>, _sync_from_ui: bool) -> VijeoResult<Vec<ActionInfo>> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "project_actions_sync no soportado".into() })
    }
    /// Informe de paneles y sus acciones leído offline del `.vdz`.
    fn file_panel_reports(&self, _vdz: &Path, _target: Option<&str>) -> VijeoResult<Vec<PanelReport>> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "file_panel_reports no soportado".into() })
    }
    /// Informe de paneles y sus acciones de un proyecto abierto leído del `.SwxCF` con control explícito de `sync_from_ui`.
    fn project_panel_reports_sync(&self, _p: ProjectId, _target: Option<&str>, _sync_from_ui: bool) -> VijeoResult<Vec<PanelReport>> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "project_panel_reports_sync no soportado".into() })
    }
    /// Validación estática offline previa a compilación de un `.vdz`.
    fn validate_vdz(&self, _vdz: &Path, _opts: &ValidateOptions) -> VijeoResult<ValidationReport> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "validate_vdz no soportado".into() })
    }
    /// Validación estática offline sobre la copia de trabajo de un proyecto abierto.
    fn validate_project(&self, _p: ProjectId, _opts: &ValidateOptions, _sync_from_ui: bool) -> VijeoResult<ValidationReport> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "validate_project no soportado".into() })
    }
    /// Validación estática offline con paridad 100% con el compilador de Vijeo-Designer 6.3
    /// (Feedback Zone + `BuildResult` + `ScriptEngine.dll`), sin abrir `Vijeo-Frame.exe`.
    fn validate_offline(&self, _vdz: &Path, _target: Option<&str>) -> VijeoResult<BuildResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "validate_offline no soportado".into() })
    }
    /// Compara los diagnósticos offline entre dos `.vdz` (`before` vs `after`).
    fn validate_diff(&self, _before: &Path, _after: &Path, _target: Option<&str>) -> VijeoResult<serde_json::Value> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "validate_diff no soportado".into() })
    }
    /// Diagnóstico offline con sugerencias accionables (Levenshtein, ExprMgr, capacidades, I/O, seguridad).
    fn diagnose_offline(&self, _vdz: &Path, _target: Option<&str>) -> VijeoResult<serde_json::Value> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "diagnose_offline no soportado".into() })
    }
    /// Auditoría rápida de variables, paneles y popups sin usar + referencias cruzadas.
    fn audit_unused(&self, _vdz: &Path, _target: Option<&str>) -> VijeoResult<serde_json::Value> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "audit_unused no soportado".into() })
    }
    /// Simula la migración de un target a otro modelo HMI y reporta nuevos errores/capacidades.
    fn check_target_migration(&self, _vdz: &Path, _target: &str, _new_model: &str) -> VijeoResult<serde_json::Value> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "check_target_migration no soportado".into() })
    }
    /// Simula el cambio de tipo de una variable y reporta expresiones/acciones rotas.
    fn check_variable_type_impact(&self, _vdz: &Path, _variable: &str, _new_type: &str, _target: Option<&str>) -> VijeoResult<serde_json::Value> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "check_variable_type_impact no soportado".into() })
    }
    /// Previsualiza el impacto de renombrar una variable (validez, colisiones, referencias).
    fn preview_variable_rename(&self, _vdz: &Path, _old_name: &str, _new_name: &str) -> VijeoResult<serde_json::Value> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "preview_variable_rename no soportado".into() })
    }
    /// Crea un panel base vacío en un `.vdz` sin abrir Vijeo.
    fn vdz_panel_create(&self, _req: &VdzPanelCreateRequest) -> VijeoResult<VdzPanelCreateResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_panel_create no soportado".into() })
    }
    /// Clona un panel base en un `.vdz` sin abrir Vijeo.
    fn vdz_panel_clone(&self, _req: &VdzPanelCloneRequest) -> VijeoResult<VdzPanelCreateResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_panel_clone no soportado".into() })
    }
    /// Renombra un panel o ventana emergente en un `.vdz` sin abrir Vijeo.
    fn vdz_panel_rename(&self, _req: &VdzPanelRenameRequest) -> VijeoResult<VdzPanelRenameResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_panel_rename no soportado".into() })
    }
    /// Borra un panel o ventana emergente en un `.vdz` sin abrir Vijeo.
    fn vdz_panel_delete(&self, _req: &VdzPanelDeleteRequest) -> VijeoResult<VdzPanelDeleteResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_panel_delete no soportado".into() })
    }
    /// Crea una carpeta de paneles base en un `.vdz` sin abrir Vijeo.
    fn vdz_panel_folder_create(&self, _req: &VdzPanelFolderCreateRequest) -> VijeoResult<VdzPanelFolderResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_panel_folder_create no soportado".into() })
    }
    /// Importa variables masivamente desde CSV o lista estructurada directamente en un `.vdz`, sin abrir Vijeo.
    fn vdz_variables_import(&self, _req: &VdzVariablesImportRequest) -> VijeoResult<VdzVariablesImportResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_variables_import no soportado".into() })
    }
    /// Edita objetos de un panel (base, popup o maestro) directamente en un `.vdz`, sin abrir Vijeo ni portapapeles.
    fn vdz_panel_edit(&self, _req: &VdzPanelEditRequest) -> VijeoResult<VdzPanelEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_panel_edit no soportado".into() })
    }
    /// Inserta objetos (creados o copiados de otro panel) directamente en un `.vdz`, sin abrir Vijeo ni portapapeles.
    fn vdz_panel_insert(&self, _req: &VdzPanelInsertRequest) -> VijeoResult<VdzPanelInsertResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_panel_insert no soportado".into() })
    }
    /// Añade/clona un equipo Modbus TCP bajo un driver existente directamente en un `.vdz`, sin abrir Vijeo.
    fn vdz_equipment_add(&self, _req: &VdzEquipmentAddRequest) -> VijeoResult<VdzEquipmentAddResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_equipment_add no soportado".into() })
    }
    /// Elimina un equipo de un driver directamente en un `.vdz`, sin abrir Vijeo.
    fn vdz_equipment_remove(&self, _req: &VdzEquipmentRemoveRequest) -> VijeoResult<VdzEquipmentRemoveResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_equipment_remove no soportado".into() })
    }
    /// Edita la frecuencia (`scan_rate_ms`) y/o renombra un grupo de escaneo directamente en un `.vdz`, sin abrir Vijeo.
    fn vdz_scangroup_edit(&self, _req: &VdzScanGroupEditRequest) -> VijeoResult<VdzScanGroupEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_scangroup_edit no soportado".into() })
    }
    /// Renderiza a SVG un panel de un `.vdz`/`.SwxCF` sin abrir Vijeo.
    fn render_file_panel(&self, _vdz: &Path, _opts: &PanelRenderOptions) -> VijeoResult<VdzPanelRenderResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "render_file_panel no soportado".into() })
    }
    /// Renderiza a SVG un panel de un proyecto abierto (desde su `.SwxCF` de trabajo).
    fn render_project_panel(&self, _p: ProjectId, _opts: &PanelRenderOptions, _sync_from_ui: bool) -> VijeoResult<VdzPanelRenderResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "render_project_panel no soportado".into() })
    }
    /// Comparación semántica offline entre dos `.vdz`/`.SwxCF`.
    fn diff_vdz(&self, _path_a: &Path, _path_b: &Path, _opts: &VdzDiffOptions) -> VijeoResult<VdzDiffResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "diff_vdz no soportado".into() })
    }
    /// Exporta documentación Markdown completa de un `.vdz`/`.SwxCF` sin abrir Vijeo.
    fn export_file_docs(&self, _vdz: &Path, _opts: &VdzDocExportOptions) -> VijeoResult<VdzDocExportResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "export_file_docs no soportado".into() })
    }
    /// Exporta documentación Markdown completa de un proyecto abierto (desde su `.SwxCF` de trabajo).
    fn export_project_docs(&self, _p: ProjectId, _opts: &VdzDocExportOptions, _sync_from_ui: bool) -> VijeoResult<VdzDocExportResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "export_project_docs no soportado".into() })
    }
    /// Edita acciones globales y de panel offline en un `.vdz` (compilando scripts vía `vijeo-script-x86.exe`).
    fn vdz_action_edit(&self, _req: &VdzActionEditRequest) -> VijeoResult<VdzActionEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_action_edit no soportado".into() })
    }
    /// Lee subsistemas (seguridad, recetas, registro de datos) de un `.vdz`/`.SwxCF` sin abrir Vijeo.
    fn file_subsystems(&self, _vdz: &Path, _target: Option<&str>, _section: SubsystemSection) -> VijeoResult<VdzSubsystemsResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "file_subsystems no soportado".into() })
    }
    /// Lee subsistemas (seguridad, recetas, registro de datos) de un proyecto abierto.
    fn project_subsystems(&self, _p: ProjectId, _target: Option<&str>, _section: SubsystemSection, _sync_from_ui: bool) -> VijeoResult<VdzSubsystemsResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "project_subsystems no soportado".into() })
    }
    /// Crea, modifica o elimina usuarios de seguridad offline en un `.vdz`.
    fn vdz_security_user_edit(&self, _req: &VdzSecurityUserEditRequest) -> VijeoResult<VdzSecurityUserEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_security_user_edit no soportado".into() })
    }
    /// Crea, modifica o elimina recetas y grupos de recetas offline en un `.vdz`.
    fn vdz_recipes_edit(&self, _req: &VdzRecipesEditRequest) -> VijeoResult<VdzRecipesEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_recipes_edit no soportado".into() })
    }
    /// Crea, modifica o elimina grupos y horario de registro de datos offline en un `.vdz`.
    fn vdz_datalogging_edit(&self, _req: &VdzDataLoggingEditRequest) -> VijeoResult<VdzDataLoggingEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_datalogging_edit no soportado".into() })
    }
    /// Ejecuta un lote transaccional multi-paso sobre un `.vdz` abriendo y escribiendo el `.SwxCF` una sola vez.
    fn vdz_batch(&self, _req: &VdzBatchRequest) -> VijeoResult<VdzBatchResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_batch no soportado".into() })
    }
    /// Resumen ejecutivo offline de un `.vdz`/`.SwxCF` en una sola llamada.
    fn overview_file(&self, _path: &Path, _target: Option<&str>) -> VijeoResult<VdzOverviewResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "overview_file no soportado".into() })
    }
    /// Resumen ejecutivo de un proyecto abierto (desde su `.SwxCF` de trabajo) en una sola llamada.
    fn overview_project(&self, _id: ProjectId, _target: Option<&str>, _sync_from_ui: bool) -> VijeoResult<VdzOverviewResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "overview_project no soportado".into() })
    }
}

/// Lecturas del proyecto abierto a partir de su XML (Export Project).
pub trait ReportOps: Send + Sync {
    /// Exporta el proyecto como `<nombre>.vxml` (y la carpeta de imágenes) en `dir`.
    fn export_xml(&self, p: ProjectId, dir: &Path, overwrite: bool) -> VijeoResult<XmlExportResult>;
    /// Paneles base, maestros y ventanas emergentes con sus acciones de panel.
    fn panels(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<Vec<PanelReport>>;
    /// Acciones globales.
    fn actions(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<Vec<ActionInfo>>;
    /// Revisa los scripts del proyecto o, con `script`, ese texto contra las variables del target.
    fn lint_scripts(&self, p: ProjectId, target: Option<&str>, script: Option<&str>) -> VijeoResult<Vec<ScriptLint>>;
    /// Revisa los scripts de un `.vdz` offline (sin abrir Vijeo) o, con `script`, ese texto contra las variables del target.
    fn lint_file_scripts(&self, _vdz: &Path, _target: Option<&str>, _script: Option<&str>) -> VijeoResult<Vec<ScriptLint>> {
        Err(VijeoError::Unsupported { capability: Capability::ScriptLint, version: String::new(), reason: "lint_file_scripts no soportado".into() })
    }
}

/// Ficheros que se tratan sin abrir Vijeo (con herramientas o datos de la instalación).
pub trait FileOps: Send + Sync {
    /// Valida un XML contra el `public.xsd` de la instalación. `max_issues` limita la lista `issues`.
    fn validate_xml(&self, path: &Path, max_issues: usize) -> VijeoResult<XmlValidation>;
    /// Escribe un CSV de variables en el formato de Export/Import Variables de Vijeo.
    fn variables_csv(&self, req: &VariableCsvRequest) -> VijeoResult<VariableCsvResult>;
    /// Convierte recetas o registros de datos con `DataConverter.exe`.
    fn convert_data(&self, req: &DataConvertRequest) -> VijeoResult<DataConvertResult>;
    /// Copia un `.vdz` en `dest` (con `name`, otro nombre de proyecto; por defecto el nombre del fichero).
    fn copy_vdz(&self, src: &Path, dest: &Path, name: Option<&str>, overwrite: bool) -> VijeoResult<VdzFileResult>;
    /// Renombra un `.vdz` (`dest`) y/o su nombre de proyecto (`name`).
    fn rename_vdz(&self, src: &Path, dest: Option<&Path>, name: Option<&str>, overwrite: bool) -> VijeoResult<VdzFileResult>;
    /// Manda un `.vdz` a la Papelera.
    fn delete_vdz(&self, path: &Path) -> VijeoResult<VdzFileResult>;
}

/// Objetos de los paneles base de un proyecto abierto (por el portapapeles de Vijeo) y piezas de la Toolchest.
pub trait PanelOps: Send + Sync {
    /// Objetos de un panel base, con sus grupos y lo que contienen.
    fn objects(&self, p: ProjectId, target: &str, panel: &str) -> VijeoResult<PanelObjectsResult>;
    /// Aplica operaciones (renombrar, mover, cambiar textos o variables, borrar) a los objetos de un panel base.
    fn edit(&self, req: &PanelEditRequest) -> VijeoResult<PanelChangeResult>;
    /// Añade a un panel base piezas de la Toolchest u objetos copiados de otro panel.
    fn insert(&self, req: &PanelInsertRequest) -> VijeoResult<PanelChangeResult>;
    /// Bibliotecas de la Toolchest de la instalación o, con filtro, sus piezas.
    fn toolchest(&self, filter: &ToolchestFilter) -> VijeoResult<ToolchestResult>;
}

pub trait VariableOps: Send + Sync {
    fn lookup(&self, p: ProjectId, target: &str, name: &str) -> VijeoResult<VariableLookup>;
    /// Existencia y tipo de una variable en un `.vdz`, sin abrir Vijeo.
    fn file_lookup(&self, _vdz: &Path, _target: Option<&str>, _name: &str) -> VijeoResult<VariableLookup> {
        Err(VijeoError::Unsupported { capability: Capability::VariableLookup, version: String::new(), reason: "file_lookup no soportado".into() })
    }
    /// Import Variables de un CSV (o de las variables de la petición) en un target del proyecto abierto.
    fn import_csv(&self, req: &VariableImportRequest) -> VijeoResult<VariableImportResult>;
}

pub trait CatalogOps: Send + Sync {
    fn families(&self) -> Vec<FamilyInfo>;
    fn models(&self, filter: &ModelFilter) -> Vec<ModelInfo>;
    fn resolve(&self, selector: &ModelSelector) -> VijeoResult<ResolvedModel>;
    /// Modelo del catálogo para un `hmi_type` devuelto por `Target.Type()`.
    fn identify(&self, hmi_type: &str) -> Option<ModelRef>;
    fn drivers(&self, filter: &DriverFilter) -> Vec<DriverInfo>;
    /// Crea y borra en un proyecto temporal un target de cada modelo de `filter` (sin mirar `creatable`) y
    /// guarda el resultado en la caché, que manda sobre la regla de `creatable` desde el próximo arranque.
    /// `progress` recibe cada resultado según sale.
    fn probe_models(&self, filter: &ModelFilter, progress: &mut dyn FnMut(&ModelProbe)) -> VijeoResult<ModelProbeReport>;
}

/// Crea backends para las instalaciones que soporta.
pub trait BackendFactory: Send + Sync {
    fn id(&self) -> &'static str;
    fn supports(&self, inst: &Installation) -> Support;
    fn create(&self, inst: &Installation, support: Support, cfg: &BackendConfig) -> VijeoResult<Arc<dyn Backend>>;
}

/// Elección de instalación + factoría.
pub struct Selection<'a> {
    pub installation: Installation,
    pub factory: &'a dyn BackendFactory,
    pub support: Support,
}

/// Lista estática de factorías conocidas.
#[derive(Default)]
pub struct BackendRegistry {
    factories: Vec<Box<dyn BackendFactory>>,
}

impl BackendRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(mut self, f: Box<dyn BackendFactory>) -> Self {
        self.factories.push(f);
        self
    }

    pub fn ids(&self) -> Vec<&'static str> {
        self.factories.iter().map(|f| f.id()).collect()
    }

    /// Elige la mejor pareja instalación/backend: mayor `Support` y, a igualdad, la versión más alta.
    /// `version` (p.ej. `"6.3"`) restringe las instalaciones candidatas.
    pub fn select(&self, installs: &[Installation], version: Option<&str>) -> Option<Selection<'_>> {
        let wanted = version.and_then(Version::parse);
        let mut best: Option<Selection<'_>> = None;
        for inst in installs {
            if let Some(w) = wanted {
                let v = inst.product_version;
                if v.major != w.major || v.minor != w.minor {
                    continue;
                }
            }
            for f in &self.factories {
                let support = f.supports(inst);
                if support == Support::No {
                    continue;
                }
                let better = match &best {
                    None => true,
                    Some(b) => (support, inst.product_version) > (b.support, b.installation.product_version),
                };
                if better {
                    best = Some(Selection { installation: inst.clone(), factory: f.as_ref(), support });
                }
            }
        }
        best
    }

    /// Qué backend usaría cada instalación (para `vijeo_installations`).
    pub fn describe(&self, inst: &Installation) -> Option<(&'static str, Support)> {
        self.factories
            .iter()
            .map(|f| (f.id(), f.supports(inst)))
            .filter(|(_, s)| *s != Support::No)
            .max_by_key(|(_, s)| *s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(&'static str, u16);
    impl BackendFactory for Fake {
        fn id(&self) -> &'static str {
            self.0
        }
        fn supports(&self, inst: &Installation) -> Support {
            match inst.product_version.minor {
                m if m == self.1 => Support::Exact,
                m if m == self.1 + 1 => Support::Compatible,
                _ => Support::No,
            }
        }
        fn create(&self, _: &Installation, _: Support, _: &BackendConfig) -> VijeoResult<Arc<dyn Backend>> {
            unreachable!()
        }
    }

    fn inst(v: &str) -> Installation {
        Installation {
            product_version: Version::parse(v).unwrap(),
            frame_dir: PathBuf::from(format!("C:\\vd{v}\\Vijeo-Frame")),
            registry_key: String::new(),
        }
    }

    #[test]
    fn prefers_exact_then_newest() {
        let reg = BackendRegistry::new().register(Box::new(Fake("vd63", 3)));
        let installs = [inst("6.3.0.103"), inst("6.4.0.1"), inst("6.1.0.0")];
        let s = reg.select(&installs, None).unwrap();
        assert_eq!(s.installation.product_version.minor, 3);
        assert_eq!(s.support, Support::Exact);

        let s = reg.select(&installs, Some("6.4")).unwrap();
        assert_eq!(s.support, Support::Compatible);

        assert!(reg.select(&installs, Some("6.1")).is_none());
    }
}
