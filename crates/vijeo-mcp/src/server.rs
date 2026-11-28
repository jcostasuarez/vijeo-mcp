//! Servidor MCP: herramientas sobre `dyn Backend` (sólo conoce `vijeo-core`).

use std::path::PathBuf;
use std::sync::Arc;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, ListResourcesResult, PaginatedRequestParams, ProgressNotificationParam,
    ReadResourceRequestParams, ReadResourceResponse, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{tool, tool_handler, tool_router, ErrorData as McpError, Json, RoleServer, ServerHandler};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use vijeo_core::*;

type ToolResult<T> = Result<Json<T>, CallToolResult>;

fn default_true() -> bool {
    true
}

/// Qué capacidad necesita cada herramienta; las no soportadas no aparecen en `tools/list`.
const TOOL_CAPS: &[(&str, Capability)] = &[
    ("catalog_list_models", Capability::ModelCatalog),
    ("catalog_list_families", Capability::ModelCatalog),
    ("catalog_list_drivers", Capability::DriverCatalog),
    ("project_new", Capability::ProjectLifecycle),
    ("project_open", Capability::ProjectLifecycle),
    ("project_info", Capability::ProjectLifecycle),
    ("project_save", Capability::ProjectLifecycle),
    ("project_close", Capability::ProjectLifecycle),
    ("project_rename", Capability::ProjectLifecycle),
    ("project_show_in_vijeo", Capability::ProjectLifecycle),
    ("vdz_copy", Capability::VdzFiles),
    ("vdz_rename", Capability::VdzFiles),
    ("vdz_delete", Capability::VdzFiles),
    ("target_list", Capability::TargetManage),
    ("target_add", Capability::TargetManage),
    ("target_delete", Capability::TargetManage),
    ("target_rename", Capability::TargetManage),
    ("project_build", Capability::Build),
    ("target_build", Capability::Build),
    ("project_messages", Capability::Build),
    ("target_config", Capability::ProjectConfig),
    ("target_config_set", Capability::ConfigEdit),
    ("vdz_variable_list", Capability::OfflineVariables),
    ("vdz_variable_edit", Capability::OfflineVariables),
    ("vdz_variables_import", Capability::OfflineVariables),
    ("vdz_cross_references", Capability::OfflineVariables),
    ("vdz_panel_list", Capability::OfflineVariables),
    ("vdz_panel_objects", Capability::OfflineVariables),
    ("vdz_action_list", Capability::OfflineVariables),
    ("vdz_panel_report", Capability::OfflineVariables),
    ("vdz_validate", Capability::OfflineVariables),
    ("vdz_panel_create", Capability::OfflineVariables),
    ("vdz_panel_clone", Capability::OfflineVariables),
    ("vdz_panel_rename", Capability::OfflineVariables),
    ("vdz_panel_delete", Capability::OfflineVariables),
    ("vdz_panel_folder_create", Capability::OfflineVariables),
    ("vdz_panel_edit", Capability::OfflineVariables),
    ("vdz_panel_insert", Capability::OfflineVariables),
    ("project_export_xml", Capability::Reports),
    ("panel_report", Capability::Reports),
    ("action_list", Capability::Reports),
    ("variable_lookup", Capability::VariableLookup),
    ("script_lint", Capability::ScriptLint),
    ("project_goto", Capability::PanelOpen),
    ("panel_create", Capability::PanelCreate),
    ("equipment_add", Capability::EquipmentAdd),
    ("panel_rename", Capability::PanelManage),
    ("panel_delete", Capability::PanelManage),
    ("xml_validate", Capability::XmlValidate),
    ("variables_generate_csv", Capability::VariableCsv),
    ("variables_import", Capability::VariableImport),
    ("data_convert", Capability::DataConvert),
    ("panel_objects", Capability::PanelObjects),
    ("panel_edit", Capability::PanelObjects),
    ("panel_insert", Capability::PanelObjects),
    ("toolchest_list", Capability::Toolchest),
];

const INSTRUCTIONS: &str = "\
Controla Vijeo-Designer (HMI Schneider Electric) sin COM: combina edición rápida offline directa sobre `.vdz` y automatización de UI cuando hace falta.

Reglas clave:
- Prefiere herramientas offline (`vdz_*`, `target_config*`, `script_lint` y `variable_lookup` con `path`) siempre que baste: tardan milisegundos y no lanzan Vijeo.
- No escribas sobre un `.vdz` que esté abierto con `project_open` (`project_save` + `project_close` antes), ni trabajes dentro de `Vijeo-Manager` o carpetas protegidas.
- Flujo UI (cuando necesitas editar objetos de pantallas, añadir equipos o compilar un proyecto abierto): `project_open` / `project_new` → `project` (id) → operaciones → `project_save` → `project_close`.
- Los `.vdz` creados/guardados con el MCP no salen en la lista de Vijeo-Manager hasta abrirlos con `project_show_in_vijeo`. Al terminar, indica al usuario la ruta del `.vdz`.
- Antes de compilar (`project_build` / `target_build`), puedes pasar `vdz_validate` (estático, offline). `project_build` no compila fuentes de scripts de acción: usa `script_lint` o `vdz_validate`.
- En `vdz_variable_list` y `vdz_cross_references`, usa filtros (`folder`, `data_type`, `has_alarm`, `only_unused`, `only_broken`) y paginación (`limit`/`offset`) en proyectos grandes. En `panel_edit`/`panel_insert`, usa `defer_save: true` y `return_objects: false` al encadenar cambios.
- Sin herramientas de descarga a HMIs reales. Pide confirmación al usuario antes de `vdz_delete`.

Guías detalladas disponibles como recursos MCP (`resources/read`):
- `vijeo://guide/offline-tools`: paneles offline, `vdz_validate`, `target_config_set` extendido.
- `vijeo://guide/variables-and-scripts`: `vdz_variable_edit` (UDT, estructuras, indirectas, alarmas, escalado), `vdz_variables_import`, `script_lint`.
- `vijeo://guide/panels-and-ui`: flujo UI, `panel_edit`/`panel_insert`, Toolchest y compilación.";

pub struct State {
    pub registry: BackendRegistry,
    pub installations: Vec<Installation>,
    pub backend: Option<Arc<dyn Backend>>,
    /// Por qué no hay backend (sin instalación, versión no soportada…).
    pub backend_error: Option<String>,
}

#[derive(Clone)]
pub struct VijeoServer {
    state: Arc<State>,
    tool_router: ToolRouter<Self>,
}

#[derive(Serialize)]
struct StructuredError {
    code: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<&'static str>,
}

fn recovery_hint(e: &VijeoError) -> Option<&'static str> {
    match e {
        VijeoError::NotInstalled(_) => Some("Comprueba con vijeo_installations las versiones instaladas."),
        VijeoError::Timeout { .. } => Some("Revisa el estado con project_info o vijeo_status, o cierra el proyecto con discard=true."),
        VijeoError::ModalDialog { .. } => Some("Cierra el diálogo en la ventana de Vijeo o reinicia el proyecto con project_close(discard=true)."),
        VijeoError::ProjectNotFound(_) => Some("Consulta los proyectos abiertos con vijeo_status o ábrelo con project_open."),
        VijeoError::TargetNotFound(_) => Some("Consulta los targets disponibles con target_list o target_config."),
        VijeoError::Limit(_) => Some("Cierra proyectos abiertos con project_close antes de abrir uno nuevo."),
        VijeoError::Refused(_) => Some("Usa una ruta .vdz fuera de Vijeo-Manager y cierra el proyecto en el MCP si está abierto."),
        VijeoError::ServerCrashed { .. } => Some("El proyecto abierto se perdió; vuelve a abrir el .vdz con project_open."),
        _ => None,
    }
}

fn error_result(e: &VijeoError) -> CallToolResult {
    let report = e.to_report();
    let payload = StructuredError {
        code: report.code,
        message: format!("[{}] {}", report.code, report.message),
        hint: recovery_hint(e),
    };
    let text = serde_json::to_string(&payload).unwrap_or(payload.message);
    CallToolResult::error(vec![ContentBlock::text(text)])
}

// ---------- parámetros ----------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectParam {
    /// Id devuelto por project_open/project_new.
    pub project: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetParam {
    pub project: u32,
    /// Nombre del target (sin distinguir mayúsculas).
    pub target: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NewTargetSpec {
    /// Nombre del target: ASCII, sin \ / : * ? " < > | # , ; .
    pub name: String,
    /// Código interno (Model_HMIS5T), nombre comercial (HMIGTO5310) o hmi_type completo.
    pub model: String,
    /// Pantalla en modelos modulares (HMIGTU): nombre o prefijo, p.ej. HMIDT351.
    #[serde(default)]
    pub display: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectNewParams {
    /// Nombre del proyecto: ASCII, sin \ / : * ? " < > | # , ; .
    pub name: String,
    /// Ruta absoluta del .vdz que se crea.
    pub save_as: PathBuf,
    /// Reemplazar el fichero si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Primer target (Vijeo no crea proyectos sin target).
    pub target: NewTargetSpec,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectOpenParams {
    /// Ruta absoluta de un .vdz.
    pub path: PathBuf,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectShowParams {
    /// Ruta absoluta del .vdz que se abre (o `project`).
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP: se abre su .vdz tal como está guardado (o `path`).
    #[serde(default)]
    pub project: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzCopyParams {
    /// Ruta absoluta del .vdz de origen (sólo se lee).
    pub path: PathBuf,
    /// Ruta absoluta del .vdz nuevo.
    pub dest: PathBuf,
    /// Nombre del proyecto en la copia (el que verá Vijeo). Por defecto, el nombre del fichero `dest`.
    #[serde(default)]
    pub name: Option<String>,
    /// Reemplazar `dest` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzRenameParams {
    /// Ruta absoluta del .vdz.
    pub path: PathBuf,
    /// Ruta nueva del fichero (misma carpeta u otra). Sin ella, sólo cambia el nombre del proyecto.
    #[serde(default)]
    pub dest: Option<PathBuf>,
    /// Nombre de proyecto nuevo. Por defecto, con `dest`, el nombre del fichero nuevo.
    #[serde(default)]
    pub name: Option<String>,
    /// Reemplazar `dest` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzDeleteParams {
    /// Ruta absoluta del .vdz que se manda a la Papelera.
    pub path: PathBuf,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectSaveParams {
    pub project: u32,
    /// Guardar como (ruta absoluta .vdz). Sin él, guarda en la ruta actual.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Reemplazar save_as si ya existe.
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectCloseParams {
    pub project: u32,
    /// Cerrar aunque haya cambios sin guardar (se pierden).
    #[serde(default)]
    pub discard: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetAddParams {
    pub project: u32,
    #[serde(flatten)]
    pub target: NewTargetSpec,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExportXmlParams {
    pub project: u32,
    /// Carpeta absoluta donde se escriben <proyecto>.vxml y la carpeta <proyecto> con las imágenes (se crea si no existe).
    pub dir: PathBuf,
    /// Reemplazar el .vxml y las imágenes si ya existen.
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzVariableListParams {
    /// Ruta absoluta del .vdz (offline). Indica `path` o `project`.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP. Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Con `project`, si es `true` fuerza guardar la copia en Vijeo antes de leer (por defecto `false`, más rápido).
    #[serde(default)]
    pub sync_from_ui: Option<bool>,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
    /// Texto a buscar en nombre o descripción (sin distinguir mayúsculas).
    #[serde(default)]
    pub text: Option<String>,
    /// `Internal` o `External`.
    #[serde(default)]
    pub source: Option<String>,
    /// Carpeta de variables (`MyController.Energy`); incluye subcarpetas.
    #[serde(default)]
    pub folder: Option<String>,
    /// Tipo de dato (`BOOL`, `INT`, `REAL`, `STRING`…; sin distinguir mayúsculas).
    #[serde(default)]
    pub data_type: Option<String>,
    /// Filtrar por presencia de alarma (`true` sólo con alarma, `false` sólo sin alarma).
    #[serde(default)]
    pub has_alarm: Option<bool>,
    /// Incluir los miembros de las variables estructuradas (`Instancia.Miembro`).
    #[serde(default)]
    pub include_elements: bool,
    /// Incluir las variables de sistema (`_…`).
    #[serde(default)]
    pub include_system: bool,
    /// Máximo de variables a devolver (paginación).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Desplazamiento inicial (paginación, por defecto 0).
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectRenameParams {
    pub project: u32,
    /// Nombre nuevo: ASCII, sin \ / : * ? " < > | # , ; . (no cambia el nombre del .vdz).
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetRenameParams {
    pub project: u32,
    /// Nombre actual (sin distinguir mayúsculas).
    pub target: String,
    /// Nombre nuevo: ASCII, sin \ / : * ? " < > | # , ; .
    pub new_name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReportTargetParams {
    pub project: u32,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzTargetFileParams {
    /// Ruta absoluta del .vdz (offline).
    pub path: PathBuf,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzPanelObjectsParams {
    /// Ruta absoluta del .vdz (offline).
    pub path: PathBuf,
    /// Target (opcional si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Grupo de paneles: `base`, `master` o `popup` (opcional).
    #[serde(default)]
    pub group: Option<String>,
    /// Panel (`BP:\Carpeta\Panel`, `Carpeta\Panel`, `Ventana\Panel` o nombre único).
    pub panel: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzValidateParams {
    /// Ruta absoluta del .vdz (offline). Indica `path` o `project`.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP. Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Con `project`, si es `true` guarda la copia de trabajo antes de validar (por defecto `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
    /// Informar variables sin usar (por defecto `true`).
    #[serde(default = "default_true")]
    pub include_unused: bool,
    /// Compilar/revisar scripts con `script_lint` (por defecto `true`).
    #[serde(default = "default_true")]
    pub include_scripts: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BuildParams {
    /// Proyecto abierto. Indica `project` o `path`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Ruta absoluta de un .vdz: compila una copia aparte y la descarta.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Incluir la salida cruda `output` completa. Por defecto se omite cuando `messages` se parsea bien (ahorra tokens).
    #[serde(default)]
    pub include_output: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetBuildParams {
    /// Proyecto abierto. Indica `project` o `path`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Ruta absoluta de un .vdz. Indica `project` o `path`.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Nombre del target (sin distinguir mayúsculas).
    pub target: String,
    /// Incluir la salida cruda `output` completa. Por defecto se omite cuando `messages` se parsea bien.
    #[serde(default)]
    pub include_output: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetConfigParams {
    /// Proyecto abierto. Indica `project` o `path`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Ruta absoluta de un .vdz (offline). Indica `project` o `path`.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetConfigSetParams {
    /// Ruta absoluta del .vdz (offline; no puede estar abierto con project_open).
    pub path: PathBuf,
    /// Guardar en otro .vdz (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Sólo calcular los cambios, sin escribir nada.
    #[serde(default)]
    pub dry_run: bool,
    /// Target a cambiar (opcional si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    #[serde(flatten)]
    pub changes: ExtendedTargetConfigChanges,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ScriptLintParams {
    /// Proyecto abierto. Indica `project` o `path`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Ruta absoluta de un .vdz (offline). Indica `project` o `path`.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Sólo este target (por defecto, todos). Obligatorio con `script` si hay varios.
    #[serde(default)]
    pub target: Option<String>,
    /// Revisar este código en vez de los scripts del proyecto.
    #[serde(default)]
    pub script: Option<String>,
    /// Incluir también los scripts sin problemas en la lista.
    #[serde(default)]
    pub include_clean: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GotoParams {
    pub project: u32,
    pub target: String,
    /// Panel base: ruta de vdz_panel_list (`BP:\Carpeta\Panel`), ruta sin `BP:\` o sólo el nombre si no se repite.
    pub panel: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelCreateParams {
    pub project: u32,
    pub target: String,
    /// `base` (por defecto) o `popup` (ventana emergente, con su panel dentro).
    #[serde(default)]
    pub kind: PanelKind,
    /// Nombre del panel o de la ventana nueva (por defecto, el `Panel<n>` / `Window<n>` que le dé Vijeo). No puede
    /// repetir el de otro del mismo tipo.
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelRenameParams {
    pub project: u32,
    pub target: String,
    /// `base` (por defecto) o `popup` (ventana emergente).
    #[serde(default)]
    pub kind: PanelKind,
    /// Panel base: ruta de vdz_panel_list (`BP:\Carpeta\Panel`), ruta sin `BP:\` o el nombre si no se repite. Popup: nombre
    /// de la ventana (o `Carpeta\Ventana`).
    pub panel: String,
    /// Nombre nuevo: una letra y luego letras, dígitos o `_` (la convención de Vijeo).
    pub new_name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelDeleteParams {
    pub project: u32,
    pub target: String,
    /// `base` (por defecto) o `popup` (ventana emergente, con sus paneles).
    #[serde(default)]
    pub kind: PanelKind,
    /// Como en panel_rename.
    pub panel: String,
    /// Borrar aunque haya acciones u otras referencias a la pantalla (quedan sin destino y se devuelven).
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct XmlValidateParams {
    /// Ruta absoluta del XML (.vxml de project_export_xml u otro con formato public.xsd). Sólo se lee.
    pub path: PathBuf,
    /// Máximo de errores en `issues` (por defecto 50; `summary` los agrupa todos).
    #[serde(default)]
    pub max_issues: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VariableLookupParams {
    /// Proyecto abierto. Indica `project` o `path`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Ruta absoluta de un .vdz (offline). Indica `project` o `path`.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Target (obligatorio con `project`; opcional con `path` si sólo hay uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Nombre completo de la variable (p.ej. MyController.Alarms.xAlarmEStop_1).
    pub name: String,
}

// ---------- resultados ----------

#[derive(Debug, Serialize, JsonSchema)]
pub struct InstallationOut {
    #[serde(flatten)]
    pub installation: Installation,
    /// Backend que la atendería.
    pub backend: Option<String>,
    pub support: Support,
    /// Es la instalación que usa este servidor.
    pub selected: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct InstallationsOut {
    pub installations: Vec<InstallationOut>,
    pub backends: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct StatusOut {
    pub backend: BackendInfo,
    pub capabilities: CapabilitySet,
    pub status: BackendStatus,
    pub projects: Vec<ProjectSummary>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ModelsOut {
    pub count: usize,
    pub models: Vec<ModelInfo>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FamiliesOut {
    pub families: Vec<FamilyInfo>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ClosedOut {
    pub closed: u32,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TargetsOut {
    pub targets: Vec<TargetInfo>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct DeletedOut {
    pub deleted: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ScreensOut {
    pub count: usize,
    pub panels: Vec<ScreenInfo>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzPanelListParams {
    /// Ruta absoluta del .vdz (offline). Indica `path` o `project`.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP. Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Con `project`, si es `true` fuerza guardar la copia en Vijeo antes de leer (por defecto `false`).
    #[serde(default)]
    pub sync_from_ui: Option<bool>,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
    /// Sólo un grupo: `base`, `master` o `popup`.
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct VariablesOut {
    pub count: usize,
    pub total: usize,
    pub returned: usize,
    pub truncated: bool,
    pub variables: Vec<VariableInfo>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct DriversOut {
    pub count: usize,
    pub drivers: Vec<DriverInfo>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PanelReportsOut {
    pub count: usize,
    pub panels: Vec<PanelReport>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ActionsOut {
    pub count: usize,
    pub actions: Vec<ActionInfo>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct XrefOut {
    /// Variables devueltas en `references`.
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    pub references: Vec<CrossReference>,
    /// Variables que no aparecen en ningún panel, acción, alarma… (`Target/Variable`).
    pub unused: Vec<String>,
    /// Enlaces de las pantallas a variables que ya no existen (Vijeo da error al compilar).
    pub broken: Vec<BrokenLink>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzCrossReferencesParams {
    /// Ruta absoluta del .vdz (offline). Indica `path` o `project`.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP. Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Con `project`, si es `true` fuerza guardar la copia en Vijeo antes de leer (por defecto `false`).
    #[serde(default)]
    pub sync_from_ui: Option<bool>,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
    /// Sólo las variables cuyo nombre contiene este texto (sin distinguir mayúsculas).
    #[serde(default)]
    pub variable: Option<String>,
    /// Incluir las variables de sistema (`_…`).
    #[serde(default)]
    pub include_system: bool,
    /// Devolver sólo `unused` (omite `references` y `broken`).
    #[serde(default)]
    pub only_unused: bool,
    /// Devolver sólo `broken` (omite `references` y `unused`).
    #[serde(default)]
    pub only_broken: bool,
    /// Máximo de elementos a devolver (paginación).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Desplazamiento inicial (paginación, por defecto 0).
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ScriptLintOut {
    pub scripts_checked: usize,
    pub errors: usize,
    pub warnings: usize,
    /// Scripts que no se pudieron comprobar con el compilador de Vijeo (ver `compiler_note` de cada uno).
    pub not_compiled: usize,
    /// Scripts con algún problema o sin comprobar con el compilador (o todos con `include_clean`).
    pub scripts: Vec<ScriptLint>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct GotoOut {
    /// Panel abierto en la ventana de Vijeo.
    pub opened: PanelRef,
}

// ---------- servidor ----------

impl VijeoServer {
    pub fn new(state: State) -> Self {
        let mut router = Self::tool_router();
        let caps = state.backend.as_ref().map(|b| b.capabilities().clone()).unwrap_or_default();
        for (tool, cap) in TOOL_CAPS {
            if !caps.is_supported(*cap) {
                router = router.with_disabled(*tool);
            }
        }
        Self { state: Arc::new(state), tool_router: router }
    }

    pub fn backend(&self) -> Option<Arc<dyn Backend>> {
        self.state.backend.clone()
    }

    /// Ejecuta una operación síncrona del backend fuera del runtime de tokio.
    async fn blocking<T, F>(&self, f: F) -> ToolResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&dyn Backend) -> VijeoResult<T> + Send + 'static,
    {
        let Some(b) = self.state.backend.clone() else {
            let msg = self.state.backend_error.clone().unwrap_or_else(|| "no hay backend".into());
            return Err(error_result(&VijeoError::NotInstalled(msg)));
        };
        match tokio::task::spawn_blocking(move || f(b.as_ref())).await {
            Ok(Ok(v)) => Ok(Json(v)),
            Ok(Err(e)) => {
                tracing::warn!("{e}");
                Err(error_result(&e))
            }
            Err(e) => Err(error_result(&VijeoError::Internal(format!("tarea abortada: {e}")))),
        }
    }

    /// Como `blocking`, pero si el cliente envía `progressToken` en `_meta`, reenvía
    /// `vijeo_core::report_progress` como notificaciones MCP `notifications/progress`.
    async fn blocking_with_progress<T, F>(&self, ctx: RequestContext<RoleServer>, f: F) -> ToolResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&dyn Backend) -> VijeoResult<T> + Send + 'static,
    {
        let Some(token) = ctx.meta.get_progress_token() else {
            return self.blocking(f).await;
        };
        let Some(b) = self.state.backend.clone() else {
            let msg = self.state.backend_error.clone().unwrap_or_else(|| "no hay backend".into());
            return Err(error_result(&VijeoError::NotInstalled(msg)));
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(u64, u64, String)>();
        let peer = ctx.peer.clone();
        let forwarder = tokio::spawn(async move {
            while let Some((progress, total, message)) = rx.recv().await {
                let mut param = ProgressNotificationParam::new(token.clone(), progress as f64);
                if total > 0 {
                    param = param.with_total(total as f64);
                }
                if !message.is_empty() {
                    param = param.with_message(message);
                }
                let _ = peer.notify_progress(param).await;
            }
        });
        let res = tokio::task::spawn_blocking(move || {
            let cb: ProgressCallback = Arc::new(move |progress, total, msg| {
                let _ = tx.send((progress, total, msg.to_owned()));
            });
            vijeo_core::with_progress(cb, || f(b.as_ref()))
        })
        .await;
        let _ = forwarder.await;
        match res {
            Ok(Ok(v)) => Ok(Json(v)),
            Ok(Err(e)) => {
                tracing::warn!("{e}");
                Err(error_result(&e))
            }
            Err(e) => Err(error_result(&VijeoError::Internal(format!("tarea abortada: {e}")))),
        }
    }
}

fn trim_build_output(mut res: BuildResult, include_output: Option<bool>) -> BuildResult {
    let keep = match include_output {
        Some(v) => v,
        None => res.messages.is_empty() && (res.errors > 0 || res.output_note.is_some()),
    };
    if !keep {
        res.output.clear();
    }
    res
}

fn paginate<T>(items: Vec<T>, offset: Option<usize>, limit: Option<usize>) -> (Vec<T>, usize, bool) {
    let total = items.len();
    let start = offset.unwrap_or(0).min(total);
    let iter = items.into_iter().skip(start);
    let out: Vec<T> = match limit {
        Some(n) => iter.take(n).collect(),
        None => iter.collect(),
    };
    let truncated = start + out.len() < total;
    (out, total, truncated)
}

fn ops<'a, T: ?Sized>(o: Option<&'a T>, cap: Capability, b: &dyn Backend) -> VijeoResult<&'a T> {
    o.ok_or_else(|| VijeoError::Unsupported { capability: cap, version: b.info().product_version.to_string(), reason: "no implementada".into() })
}

#[tool_router]
impl VijeoServer {
    /// Instalaciones de Vijeo-Designer encontradas y backend elegido. No lanza Vijeo.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vijeo_installations(&self) -> Json<InstallationsOut> {
        let selected = self.state.backend.as_ref().map(|b| b.info().frame_dir);
        let installations = self
            .state
            .installations
            .iter()
            .map(|i| {
                let d = self.state.registry.describe(i);
                InstallationOut {
                    backend: d.map(|(id, _)| id.to_owned()),
                    support: d.map(|(_, s)| s).unwrap_or(Support::No),
                    selected: selected.as_deref() == Some(i.frame_dir.as_path()),
                    installation: i.clone(),
                }
            })
            .collect();
        Json(InstallationsOut {
            installations,
            backends: self.state.registry.ids().into_iter().map(String::from).collect(),
            error: self.state.backend_error.clone(),
        })
    }

    /// Estado del backend: capacidades, instancias de Vijeo (lista/ocupada/caída) y proyectos abiertos.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vijeo_status(&self) -> ToolResult<StatusOut> {
        self.blocking(|b| {
            Ok(StatusOut {
                backend: b.info(),
                capabilities: b.capabilities().clone(),
                status: b.status(),
                projects: b.projects().map(|p| p.list()).unwrap_or_default(),
            })
        })
        .await
    }

    /// Modelos HMI del catálogo de la instalación. Filtra por familia, `creatable` o texto.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn catalog_list_models(&self, Parameters(filter): Parameters<ModelFilter>) -> ToolResult<ModelsOut> {
        self.blocking(move |b| {
            let models = ops(b.catalog(), Capability::ModelCatalog, b)?.models(&filter);
            Ok(ModelsOut { count: models.len(), models })
        })
        .await
    }

    /// Familias de HMI del catálogo.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn catalog_list_families(&self) -> ToolResult<FamiliesOut> {
        self.blocking(|b| Ok(FamiliesOut { families: ops(b.catalog(), Capability::ModelCatalog, b)?.families() })).await
    }

    /// Drivers de comunicación instalados (HMI IO). Fabricante, protocolo y medio se deducen del nombre del fichero.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn catalog_list_drivers(&self, Parameters(filter): Parameters<DriverFilter>) -> ToolResult<DriversOut> {
        self.blocking(move |b| {
            let drivers = ops(b.catalog(), Capability::DriverCatalog, b)?.drivers(&filter);
            Ok(DriversOut { count: drivers.len(), drivers })
        })
        .await
    }

    /// Crea un proyecto nuevo con su primer target, lo guarda en `save_as` (.vdz) y lo deja abierto.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_new(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ProjectNewParams>) -> ToolResult<ProjectInfo> {
        self.blocking_with_progress(ctx, move |b| {
            let sel = ModelSelector { model: p.target.model, display: p.target.display };
            ops(b.projects(), Capability::ProjectLifecycle, b)?.new_project(&p.name, &p.save_as, p.overwrite, &p.target.name, &sel)
        })
        .await
    }

    /// Abre un proyecto .vdz en una instancia nueva de Vijeo y devuelve su id.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_open(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ProjectOpenParams>) -> ToolResult<ProjectInfo> {
        self.blocking_with_progress(ctx, move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.open(&p.path)).await
    }

    /// Abre un .vdz en una ventana de Vijeo para el usuario, como el doble clic: Vijeo lo importa a su lista de
    /// proyectos (Vijeo-Manager) y desde entonces lo ve ahí. Úsalo cuando el usuario quiera ver en Vijeo un proyecto
    /// creado o guardado con el MCP (los .vdz del MCP no salen en esa lista hasta abrirlos). La ventana es del usuario:
    /// el MCP no la controla. Se niega si Vijeo ya tiene un proyecto con ese nombre.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn project_show_in_vijeo(&self, Parameters(p): Parameters<ProjectShowParams>) -> ToolResult<ShownProject> {
        self.blocking(move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.show_in_vijeo(p.path.as_deref(), p.project.map(ProjectId))).await
    }

    /// Copia un .vdz sin abrir Vijeo, con otro nombre de proyecto (por defecto, el nombre del fichero nuevo), para que
    /// en Vijeo no choque con el original. La copia se relee antes de ponerla en su sitio.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_copy(&self, Parameters(p): Parameters<VdzCopyParams>) -> ToolResult<VdzFileResult> {
        self.blocking(move |b| ops(b.files(), Capability::VdzFiles, b)?.copy_vdz(&p.path, &p.dest, p.name.as_deref(), p.overwrite)).await
    }

    /// Renombra un .vdz sin abrir Vijeo: el fichero (`dest`) y/o el nombre del proyecto (`name`; con `dest`, por defecto
    /// el nombre del fichero nuevo). Se niega si está abierto en el MCP.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_rename(&self, Parameters(p): Parameters<VdzRenameParams>) -> ToolResult<VdzFileResult> {
        self.blocking(move |b| ops(b.files(), Capability::VdzFiles, b)?.rename_vdz(&p.path, p.dest.as_deref(), p.name.as_deref(), p.overwrite)).await
    }

    /// Manda un .vdz a la Papelera de reciclaje (se recupera desde ahí). Se niega en Vijeo-Manager, la instalación y
    /// las carpetas protegidas, y si está abierto en el MCP. Confirma con el usuario antes de usarla.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_delete(&self, Parameters(p): Parameters<VdzDeleteParams>) -> ToolResult<VdzFileResult> {
        self.blocking(move |b| ops(b.files(), Capability::VdzFiles, b)?.delete_vdz(&p.path)).await
    }

    /// Nombre, ruta, cambios sin guardar y targets de un proyecto abierto.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_info(&self, Parameters(p): Parameters<ProjectParam>) -> ToolResult<ProjectInfo> {
        self.blocking(move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.info(ProjectId(p.project))).await
    }

    /// Guarda el proyecto en su ruta o en `save_as`. Sobrescribe el .vdz de destino.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn project_save(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ProjectSaveParams>) -> ToolResult<ProjectInfo> {
        self.blocking_with_progress(ctx, move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.save(ProjectId(p.project), p.save_as.as_deref(), p.overwrite)).await
    }

    /// Cierra el proyecto y su instancia de Vijeo. Falla si hay cambios sin guardar salvo con `discard=true`.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn project_close(&self, Parameters(p): Parameters<ProjectCloseParams>) -> ToolResult<ClosedOut> {
        self.blocking(move |b| {
            ops(b.projects(), Capability::ProjectLifecycle, b)?.close(ProjectId(p.project), p.discard)?;
            Ok(ClosedOut { closed: p.project })
        })
        .await
    }

    /// Cambia el nombre del proyecto abierto (queda pendiente de project_save; el .vdz no se renombra).
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn project_rename(&self, Parameters(p): Parameters<ProjectRenameParams>) -> ToolResult<ProjectInfo> {
        self.blocking(move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.rename(ProjectId(p.project), &p.name)).await
    }

    /// Targets del proyecto con su modelo (hmi_type canónico).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn target_list(&self, Parameters(p): Parameters<ProjectParam>) -> ToolResult<TargetsOut> {
        self.blocking(move |b| Ok(TargetsOut { targets: ops(b.targets(), Capability::TargetManage, b)?.list(ProjectId(p.project))? })).await
    }

    /// Añade un target (HMI) al proyecto. El modelo se valida contra el catálogo antes de llamar a Vijeo.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn target_add(&self, Parameters(p): Parameters<TargetAddParams>) -> ToolResult<TargetInfo> {
        self.blocking(move |b| {
            let sel = ModelSelector { model: p.target.model, display: p.target.display };
            ops(b.targets(), Capability::TargetManage, b)?.add(ProjectId(p.project), &p.target.name, &sel)
        })
        .await
    }

    /// Borra un target y todo su contenido (paneles, variables) del proyecto abierto.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn target_delete(&self, Parameters(p): Parameters<TargetParam>) -> ToolResult<DeletedOut> {
        self.blocking(move |b| {
            ops(b.targets(), Capability::TargetManage, b)?.delete(ProjectId(p.project), &p.target)?;
            Ok(DeletedOut { deleted: p.target })
        })
        .await
    }

    /// Cambia el nombre de un target (queda pendiente de project_save).
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn target_rename(&self, Parameters(p): Parameters<TargetRenameParams>) -> ToolResult<TargetInfo> {
        self.blocking(move |b| ops(b.targets(), Capability::TargetManage, b)?.rename(ProjectId(p.project), &p.target, &p.new_name)).await
    }

    /// Lista pantallas (base con carpetas, maestros y popups) directamente del `.vdz` (`path`) o de un proyecto abierto (`project`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_panel_list(&self, Parameters(p): Parameters<VdzPanelListParams>) -> ToolResult<ScreensOut> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let sync = p.sync_from_ui.unwrap_or(false);
            let all = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_screens_sync(ProjectId(id), p.target.as_deref(), sync)?,
                (None, Some(path)) => cfg.file_screens(path, p.target.as_deref())?,
                _ => return Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            };
            let group = p.group.as_deref().map(str::to_lowercase);
            let panels: Vec<ScreenInfo> = all
                .into_iter()
                .filter(|s| group.as_deref().is_none_or(|g| s.group.to_lowercase().starts_with(g) || s.group.to_lowercase().contains(g)))
                .collect();
            Ok(ScreensOut { count: panels.len(), panels })
        })
        .await
    }

    /// Lee los objetos de un panel base, maestro o popup directamente de un `.vdz` sin abrir Vijeo.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_panel_objects(&self, Parameters(p): Parameters<VdzPanelObjectsParams>) -> ToolResult<PanelObjectsResult> {
        self.blocking(move |b| {
            ops(b.config(), Capability::OfflineVariables, b)?.file_panel_objects(&p.path, p.target.as_deref(), p.group.as_deref(), &p.panel)
        })
        .await
    }

    /// Lista acciones globales de un `.vdz` directamente sin abrir Vijeo ni exportar XML.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_action_list(&self, Parameters(p): Parameters<VdzTargetFileParams>) -> ToolResult<ActionsOut> {
        self.blocking(move |b| {
            let actions = ops(b.config(), Capability::OfflineVariables, b)?.file_actions(&p.path, p.target.as_deref())?;
            Ok(ActionsOut { count: actions.len(), actions })
        })
        .await
    }

    /// Informe de paneles y sus acciones leído directamente de un `.vdz` sin abrir Vijeo ni exportar XML.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_panel_report(&self, Parameters(p): Parameters<VdzTargetFileParams>) -> ToolResult<PanelReportsOut> {
        self.blocking(move |b| {
            let panels = ops(b.config(), Capability::OfflineVariables, b)?.file_panel_reports(&p.path, p.target.as_deref())?;
            Ok(PanelReportsOut { count: panels.len(), panels })
        })
        .await
    }

    /// Validador estático offline previo a compilación (`path` o `project`): enlaces rotos, acciones, variables y scripts.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_validate(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzValidateParams>) -> ToolResult<ValidationReport> {
        self.blocking_with_progress(ctx, move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let opts = ValidateOptions { target: p.target, include_unused: p.include_unused, include_scripts: p.include_scripts };
            match (p.project, &p.path) {
                (Some(id), None) => cfg.validate_project(ProjectId(id), &opts, p.sync_from_ui),
                (None, Some(path)) => cfg.validate_vdz(path, &opts),
                _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            }
        })
        .await
    }

    /// Crea un panel base vacío en un `.vdz` sin abrir Vijeo (opcionalmente dentro de `folder`).
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_create(&self, Parameters(p): Parameters<VdzPanelCreateRequest>) -> ToolResult<VdzPanelCreateResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_create(&p)).await
    }

    /// Clona un panel base en un `.vdz` sin abrir Vijeo (con `empty: true` lo vacía).
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_clone(&self, Parameters(p): Parameters<VdzPanelCloneRequest>) -> ToolResult<VdzPanelCreateResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_clone(&p)).await
    }

    /// Renombra un panel o ventana emergente directamente en un `.vdz` sin abrir Vijeo.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_rename(&self, Parameters(p): Parameters<VdzPanelRenameRequest>) -> ToolResult<VdzPanelRenameResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_rename(&p)).await
    }

    /// Borra un panel o ventana emergente directamente en un `.vdz` sin abrir Vijeo (rechaza si tiene referencias salvo `force`).
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_delete(&self, Parameters(p): Parameters<VdzPanelDeleteRequest>) -> ToolResult<VdzPanelDeleteResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_delete(&p)).await
    }

    /// Crea una carpeta de paneles base en un `.vdz` sin abrir Vijeo.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_folder_create(&self, Parameters(p): Parameters<VdzPanelFolderCreateRequest>) -> ToolResult<VdzPanelFolderResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_folder_create(&p)).await
    }

    /// Edita objetos de un panel base, maestro o popup directamente en un `.vdz` sin abrir Vijeo. Soporta `dry_run` y `return_objects`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_edit(&self, Parameters(p): Parameters<VdzPanelEditRequest>) -> ToolResult<VdzPanelEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_edit(&p)).await
    }

    /// Inserta objetos (`create` o `from_panel` + `object`) en un panel directamente en un `.vdz` sin abrir Vijeo. Soporta `dry_run` y `return_objects`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_insert(&self, Parameters(p): Parameters<VdzPanelInsertRequest>) -> ToolResult<VdzPanelInsertResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_insert(&p)).await
    }

    /// Importa variables masivamente desde CSV (`csv` / `csv_text`) o `variables` directamente en un `.vdz`, sin abrir Vijeo.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_variables_import(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzVariablesImportRequest>) -> ToolResult<VdzVariablesImportResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_variables_import(&p)).await
    }

    /// Compila todo el proyecto (`project` o `path`). Devuelve errores, warnings y mensajes (pasa `include_output: true` para el log crudo).
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_build(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<BuildParams>) -> ToolResult<BuildResult> {
        self.blocking_with_progress(ctx, move |b| {
            let ops = ops(b.build(), Capability::Build, b)?;
            let res = match (p.project, &p.path) {
                (Some(id), None) => ops.build_project(ProjectId(id))?,
                (None, Some(path)) => ops.build_file(path, None)?,
                _ => return Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            };
            Ok(trim_build_output(res, p.include_output))
        })
        .await
    }

    /// Compila un target (`project` o `path`). Devuelve errores, warnings y mensajes (pasa `include_output: true` para el log crudo).
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn target_build(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<TargetBuildParams>) -> ToolResult<BuildResult> {
        self.blocking_with_progress(ctx, move |b| {
            let ops = ops(b.build(), Capability::Build, b)?;
            let res = match (p.project, &p.path) {
                (Some(id), None) => ops.build_target(ProjectId(id), &p.target)?,
                (None, Some(path)) => ops.build_file(path, Some(&p.target))?,
                _ => return Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            };
            Ok(trim_build_output(res, p.include_output))
        })
        .await
    }

    /// Contenido actual de la ventana de salida (Feedback Zone) de la instancia del proyecto.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_messages(&self, Parameters(p): Parameters<ProjectParam>) -> ToolResult<FeedbackLog> {
        self.blocking(move |b| ops(b.build(), Capability::Build, b)?.feedback(ProjectId(p.project))).await
    }

    /// Drivers, equipos y propiedades de descarga de cada target (`project` o `path`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn target_config(&self, Parameters(p): Parameters<TargetConfigParams>) -> ToolResult<ProjectConfig> {
        self.blocking(move |b| {
            let c = ops(b.config(), Capability::ProjectConfig, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => c.project_config(ProjectId(id), p.target.as_deref()),
                (None, Some(path)) => c.file_config(path, p.target.as_deref()),
                _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            }
        })
        .await
    }

    /// Edita offline en un `.vdz`: ETH1 (`download`), ETH2 (`eth2`), propiedades/renombre del target (`props`), ajustes de driver (`drivers`) y equipos (`equipment`, incl. serie/IEC/backup). Soporta `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn target_config_set(&self, Parameters(p): Parameters<TargetConfigSetParams>) -> ToolResult<ConfigEditResult> {
        self.blocking(move |b| {
            ops(b.config(), Capability::ConfigEdit, b)?.edit_file_config_extended(&p.path, p.target.as_deref(), &p.changes, p.save_as.as_deref(), p.overwrite, p.dry_run)
        })
        .await
    }

    /// Exporta el proyecto abierto como XML (`<dir>\<proyecto>.vxml` + carpeta de imágenes).
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_export_xml(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ExportXmlParams>) -> ToolResult<XmlExportResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.reports(), Capability::Reports, b)?.export_xml(ProjectId(p.project), &p.dir, p.overwrite)).await
    }

    /// Lista variables directamente del `.vdz` (`path`) o proyecto abierto (`project`), con filtros (`folder`, `data_type`, `has_alarm`, `source`, `text`) y paginación (`limit`/`offset`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_variable_list(&self, Parameters(p): Parameters<VdzVariableListParams>) -> ToolResult<VariablesOut> {
        self.blocking(move |b| {
            let text = p.text.as_deref().map(str::to_lowercase);
            let folder_prefix = p.folder.as_deref().map(|f| {
                let trimmed = f.trim().trim_end_matches('.');
                format!("{}.", trimmed.to_lowercase())
            });
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let (target, elements, system, sync) = (p.target.as_deref(), p.include_elements, p.include_system, p.sync_from_ui.unwrap_or(false));
            let all = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_variables_sync(ProjectId(id), target, elements, system, sync)?,
                (None, Some(path)) => cfg.file_variables(path, target, elements, system)?,
                _ => return Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            };
            let filtered: Vec<VariableInfo> = all
                .into_iter()
                .filter(|v| p.source.as_deref().is_none_or(|s| v.source.eq_ignore_ascii_case(s)))
                .filter(|v| p.data_type.as_deref().is_none_or(|dt| v.data_type.eq_ignore_ascii_case(dt)))
                .filter(|v| {
                    folder_prefix.as_deref().is_none_or(|pref| v.name.to_lowercase().starts_with(pref))
                })
                .filter(|v| {
                    p.has_alarm.is_none_or(|want| {
                        let has = v.extra.contains_key("Alarm") || v.extra.contains_key("AlarmMessage");
                        has == want
                    })
                })
                .filter(|v| {
                    text.as_deref().is_none_or(|t| {
                        v.name.to_lowercase().contains(t) || v.description.as_deref().is_some_and(|d| d.to_lowercase().contains(t))
                    })
                })
                .collect();
            let (variables, total, truncated) = paginate(filtered, p.offset, p.limit);
            let returned = variables.len();
            Ok(VariablesOut { count: returned, total, returned, truncated, variables })
        })
        .await
    }

    /// Edita variables y carpetas offline en un `.vdz`: `add`/`set` (incl. `sharing`, `retentive`, `input_range`, `data_scaling`, `alarm`), `delete`, `rename`, `rename_folder`, `move`, `move_folder`, `delete_alarm`, `add_folder`, `delete_folder`, `add_data_type`, `add_structure_variable`, `add_indirect`, `set_indirect_template`, `rename_alarm_group`. Ver recurso `vijeo://guide/variables-and-scripts`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_variable_edit(&self, Parameters(p): Parameters<VariablesEditRequest>) -> ToolResult<VariablesEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.edit_file_variables(&p)).await
    }

    /// Paneles base, maestros y ventanas emergentes con sus acciones, leídos del XML del proyecto abierto.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn panel_report(&self, Parameters(p): Parameters<ReportTargetParams>) -> ToolResult<PanelReportsOut> {
        self.blocking(move |b| {
            let panels = ops(b.reports(), Capability::Reports, b)?.panels(ProjectId(p.project), p.target.as_deref())?;
            Ok(PanelReportsOut { count: panels.len(), panels })
        })
        .await
    }

    /// Acciones globales leídas del XML del proyecto abierto.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn action_list(&self, Parameters(p): Parameters<ReportTargetParams>) -> ToolResult<ActionsOut> {
        self.blocking(move |b| {
            let actions = ops(b.reports(), Capability::Reports, b)?.actions(ProjectId(p.project), p.target.as_deref())?;
            Ok(ActionsOut { count: actions.len(), actions })
        })
        .await
    }

    /// Comprueba si existe una variable y su tipo en un proyecto abierto (`project`) o directamente en un `.vdz` (`path`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn variable_lookup(&self, Parameters(p): Parameters<VariableLookupParams>) -> ToolResult<VariableLookup> {
        self.blocking(move |b| {
            let vars = ops(b.variables(), Capability::VariableLookup, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => {
                    let target = p.target.as_deref().ok_or_else(|| VijeoError::invalid("target", "obligatorio con project"))?;
                    vars.lookup(ProjectId(id), target, &p.name)
                }
                (None, Some(path)) => vars.file_lookup(path, p.target.as_deref(), &p.name),
                _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            }
        })
        .await
    }

    /// Referencias cruzadas de variables (`path` o `project`), variables sin usar (`only_unused`) y enlaces rotos (`only_broken`), con paginación (`limit`/`offset`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_cross_references(&self, Parameters(p): Parameters<VdzCrossReferencesParams>) -> ToolResult<XrefOut> {
        self.blocking(move |b| {
            if p.only_unused && p.only_broken {
                return Err(VijeoError::invalid("only_unused/only_broken", "indica como mucho uno de los dos"));
            }
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let (target, system, sync) = (p.target.as_deref(), p.include_system, p.sync_from_ui.unwrap_or(false));
            let usage = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_usage_sync(ProjectId(id), target, system, sync)?,
                (None, Some(path)) => cfg.file_usage(path, target, system)?,
                _ => return Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            };
            let text = p.variable.as_deref().map(str::to_lowercase);
            let wanted = |name: &str| text.as_deref().is_none_or(|t| name.to_lowercase().contains(t));
            let (references, unused_refs): (Vec<CrossReference>, Vec<CrossReference>) =
                usage.references.into_iter().filter(|r| wanted(&r.variable)).partition(|r| !r.references.is_empty());
            let unused_all: Vec<String> = unused_refs.into_iter().map(|r| format!("{}/{}", r.target, r.variable)).collect();
            let broken_all: Vec<BrokenLink> = usage.broken.into_iter().filter(|l| wanted(&l.name)).collect();
            let paginated = p.limit.is_some() || p.offset.is_some();

            if p.only_unused {
                let (unused, total, truncated) = paginate(unused_all, p.offset, p.limit);
                return Ok(XrefOut {
                    count: 0,
                    total: paginated.then_some(total),
                    truncated: paginated.then_some(truncated),
                    references: Vec::new(),
                    unused,
                    broken: Vec::new(),
                });
            }
            if p.only_broken {
                let (broken, total, truncated) = paginate(broken_all, p.offset, p.limit);
                return Ok(XrefOut {
                    count: 0,
                    total: paginated.then_some(total),
                    truncated: paginated.then_some(truncated),
                    references: Vec::new(),
                    unused: Vec::new(),
                    broken,
                });
            }
            let (references, total, truncated) = paginate(references, p.offset, p.limit);
            Ok(XrefOut {
                count: references.len(),
                total: paginated.then_some(total),
                truncated: paginated.then_some(truncated),
                references,
                unused: unused_all,
                broken: broken_all,
            })
        })
        .await
    }

    /// Revisa scripts de un proyecto abierto (`project`) o de un `.vdz` offline (`path`), o un fragmento `script`, con el compilador de Vijeo y reglas estáticas.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn script_lint(&self, Parameters(p): Parameters<ScriptLintParams>) -> ToolResult<ScriptLintOut> {
        self.blocking(move |b| {
            let reports = ops(b.reports(), Capability::ScriptLint, b)?;
            let all = match (p.project, &p.path) {
                (Some(id), None) => reports.lint_scripts(ProjectId(id), p.target.as_deref(), p.script.as_deref())?,
                (None, Some(path)) => reports.lint_file_scripts(path, p.target.as_deref(), p.script.as_deref())?,
                _ => return Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            };
            let count = |s| all.iter().flat_map(|l| &l.issues).filter(|i| i.severity == s).count();
            let (errors, warnings) = (count(MessageSeverity::Error), count(MessageSeverity::Warning));
            let scripts_checked = all.len();
            let not_compiled = all.iter().filter(|l| l.compiles.is_none()).count();
            let scripts = all.into_iter().filter(|l| p.include_clean || !l.issues.is_empty() || l.compiles.is_none()).collect();
            Ok(ScriptLintOut { scripts_checked, errors, warnings, not_compiled, scripts })
        })
        .await
    }

    /// Abre un panel base del proyecto en la ventana de Vijeo (como el doble clic en el Navigator), para que el
    /// usuario lo vea o lo edite. No cambia el proyecto.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn project_goto(&self, Parameters(p): Parameters<GotoParams>) -> ToolResult<GotoOut> {
        self.blocking(move |b| Ok(GotoOut { opened: ops(b.targets(), Capability::PanelOpen, b)?.open_panel(ProjectId(p.project), &p.target, &p.panel)? })).await
    }

    /// Crea un panel base vacío en el target (New Panel del Navigator) y lo deja abierto en Vijeo, o con kind=popup una
    /// ventana emergente nueva (New Popup Window: la ventana con su panel dentro). Vijeo le da el siguiente PanelID o
    /// WindowID libre. Después: panel_insert para ponerle objetos (un botón con open_popup la abre) y project_save.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn panel_create(&self, Parameters(p): Parameters<PanelCreateParams>) -> ToolResult<CreatedPanel> {
        self.blocking(move |b| ops(b.targets(), Capability::PanelCreate, b)?.create_panel(ProjectId(p.project), &p.target, p.kind, p.name.as_deref())).await
    }

    /// Renombra un panel base o una ventana emergente (kind=popup) del target en el Navigator. Su número (PanelID o
    /// WindowID) no cambia, así que las acciones que la abren siguen valiendo. Después: project_save.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn panel_rename(&self, Parameters(p): Parameters<PanelRenameParams>) -> ToolResult<RenamedPanel> {
        self.blocking(move |b| ops(b.targets(), Capability::PanelManage, b)?.rename_panel(ProjectId(p.project), &p.target, p.kind, &p.panel, &p.new_name)).await
    }

    /// Borra un panel base o una ventana emergente (kind=popup, con sus paneles) del target. Si alguna acción
    /// (cambiar de panel, abrir/cerrar el popup), el panel inicial u otra propiedad la usa, se niega y lista dónde;
    /// con force la borra igual y devuelve esas referencias sin destino. Después: project_build y project_save.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_delete(&self, Parameters(p): Parameters<PanelDeleteParams>) -> ToolResult<DeletedPanel> {
        self.blocking(move |b| ops(b.targets(), Capability::PanelManage, b)?.delete_panel(ProjectId(p.project), &p.target, p.kind, &p.panel, p.force)).await
    }

    /// Añade un equipo de comunicación (PLC, variador…) a un target del proyecto abierto: a un driver que ya tiene
    /// (por su nombre en el proyecto, como en target_config) o en un driver nuevo (New Driver de Vijeo, por el nombre
    /// que muestra el diálogo), con su nombre y, en equipos de red como Modbus TCP, IP y Unit ID. Devuelve el driver
    /// como queda (equipos, direcciones). Después: project_save.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn equipment_add(&self, Parameters(p): Parameters<EquipmentAddRequest>) -> ToolResult<EquipmentAddResult> {
        self.blocking(move |b| ops(b.targets(), Capability::EquipmentAdd, b)?.add_equipment(&p)).await
    }

    /// Valida un XML de proyecto (.vxml) contra el public.xsd de la instalación, sin Vijeo. Devuelve los errores con
    /// línea y columna y un resumen agrupado por mensaje.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn xml_validate(&self, Parameters(p): Parameters<XmlValidateParams>) -> ToolResult<XmlValidation> {
        self.blocking(move |b| ops(b.files(), Capability::XmlValidate, b)?.validate_xml(&p.path, p.max_issues.unwrap_or(50))).await
    }

    /// Escribe un CSV de variables con el formato de Export Variables de Vijeo, listo para Variables › Import Variables.
    /// Valida tipos, direcciones, valores iniciales y alarmas; con `project` avisa de nombres que ya existen y grupos de
    /// escaneo desconocidos. No importa nada en el proyecto.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn variables_generate_csv(&self, Parameters(p): Parameters<VariableCsvRequest>) -> ToolResult<VariableCsvResult> {
        self.blocking(move |b| ops(b.files(), Capability::VariableCsv, b)?.variables_csv(&p)).await
    }

    /// Importa variables en un target del proyecto abierto (CSV o `variables`). Prefiere `vdz_variables_import` para modo offline.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn variables_import(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VariableImportRequest>) -> ToolResult<VariableImportResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.variables(), Capability::VariableImport, b)?.import_csv(&p)).await
    }

    /// Objetos de un panel base del proyecto abierto (vía portapapeles de Vijeo). Para leer offline sin abrir Vijeo, usa `vdz_panel_objects`.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn panel_objects(&self, Parameters(p): Parameters<GotoParams>) -> ToolResult<PanelObjectsResult> {
        self.blocking(move |b| ops(b.panels(), Capability::PanelObjects, b)?.objects(ProjectId(p.project), &p.target, &p.panel)).await
    }

    /// Edita objetos de un panel base (`rename`, `move`, `move_to`, `resize`, `set_text`, `replace`, `delete`, `animate`, `remove_animations`, `set_actions`, `set_colors`, `set_properties`). Soporta `dry_run`, `defer_save` y `return_objects`. Ver `vijeo://guide/panels-and-ui`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_edit(&self, Parameters(p): Parameters<PanelEditRequest>) -> ToolResult<PanelChangeResult> {
        self.blocking(move |b| ops(b.panels(), Capability::PanelObjects, b)?.edit(&p)).await
    }

    /// Inserta objetos en un panel base (`create`, `toolchest` o `from_panel` + `object`). Soporta `defer_save` y `return_objects`. Ver `vijeo://guide/panels-and-ui`.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn panel_insert(&self, Parameters(p): Parameters<PanelInsertRequest>) -> ToolResult<PanelChangeResult> {
        self.blocking(move |b| ops(b.panels(), Capability::PanelObjects, b)?.insert(&p)).await
    }

    /// Toolchest de la instalación (offline): sin filtros lista bibliotecas; con `library` o `text` lista piezas.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn toolchest_list(&self, Parameters(f): Parameters<ToolchestFilter>) -> ToolResult<ToolchestResult> {
        self.blocking(move |b| ops(b.panels(), Capability::Toolchest, b)?.toolchest(&f)).await
    }

    /// Convierte con DataConverter.exe recetas (`.rcp`) y registros (`.dat`) a CSV/TXT, o CSV a `.rcp`.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn data_convert(&self, Parameters(p): Parameters<DataConvertRequest>) -> ToolResult<DataConvertResult> {
        self.blocking(move |b| ops(b.files(), Capability::DataConvert, b)?.convert_data(&p)).await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for VijeoServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_resources().build())
            .with_server_info(Implementation::new("vijeo-mcp", env!("CARGO_PKG_VERSION")).with_title("Vijeo-Designer"))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        Ok(crate::resources::list_resources())
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        crate::resources::read_resource(&request.uri).map(ReadResourceResponse::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_a_capability_or_is_global() {
        let names: Vec<String> = VijeoServer::tool_router().list_all().into_iter().map(|t| t.name.to_string()).collect();
        for n in &names {
            let global = n == "vijeo_installations" || n == "vijeo_status";
            assert!(global || TOOL_CAPS.iter().any(|(t, _)| t == n), "{n} sin capacidad en TOOL_CAPS");
        }
        for (t, _) in TOOL_CAPS {
            assert!(names.iter().any(|n| n == t), "{t} en TOOL_CAPS no existe");
        }
    }

    #[test]
    fn without_backend_only_global_tools() {
        let s = VijeoServer::new(State { registry: BackendRegistry::new(), installations: vec![], backend: None, backend_error: Some("x".into()) });
        let names: Vec<String> = s.tool_router.list_all().into_iter().map(|t| t.name.to_string()).collect();
        assert_eq!(names, vec!["vijeo_installations", "vijeo_status"]);
    }
}
