use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Deserialize;
use vijeo_core::{ExtendedTargetConfigChanges, PanelEditOp, PanelInsertItem, PanelKind, VariableSpec};

fn default_true() -> bool {
    true
}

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
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectShowParams {
    /// Ruta absoluta del .vdz que se abre (o `project`).
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP: se abre su .vdz tal como está guardado (o `path`).
    #[serde(default)]
    pub project: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzCopyParams {
    /// Ruta absoluta del .vdz de origen (sólo se lee).
    #[serde(alias = "vdz_path", alias = "file")]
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
    #[serde(alias = "vdz_path", alias = "file")]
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
    #[serde(alias = "vdz_path", alias = "file")]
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
    #[serde(default, alias = "vdz_path", alias = "file")]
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
pub struct VdzTargetSourceParams {
    /// Ruta absoluta del `.vdz` (offline). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP. Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Con `project`, si es `true` fuerza guardar la copia en Vijeo antes de leer (por defecto `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzActionListParams {
    /// Ruta absoluta del `.vdz` (offline). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP. Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Con `project`, si es `true` fuerza guardar la copia en Vijeo antes de leer (por defecto `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
    /// Máximo de acciones a devolver (paginación).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Desplazamiento inicial (paginación, por defecto 0).
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzPanelObjectsParams {
    /// Ruta absoluta del `.vdz` (offline). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP (lee directo del `.SwxCF`, sin portapapeles). Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Con `project`, si es `true` fuerza guardar la copia en Vijeo antes de leer (por defecto `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    /// Target (opcional si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Grupo de paneles: `base`, `master` o `popup` (opcional).
    #[serde(default)]
    pub group: Option<String>,
    /// Panel (`BP:\Carpeta\Panel`, `Carpeta\Panel`, `Ventana\Panel` o nombre único).
    #[serde(alias = "panel_name")]
    pub panel: String,
    /// Filtrar por tipo de objeto (`Switch`, `Text`, `DataDisplay`, `Group`…; sin distinguir mayúsculas).
    #[serde(default)]
    pub kind: Option<String>,
    /// Filtrar por texto en nombre, ruta, cadenas o variables (sin distinguir mayúsculas).
    #[serde(default)]
    pub text: Option<String>,
    /// Máximo de objetos de primer nivel a devolver (paginación).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Desplazamiento inicial (paginación, por defecto 0).
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzValidateParams {
    /// Ruta absoluta del .vdz (offline). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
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
pub struct OfflineValidateParams {
    /// Ruta absoluta del `.vdz` a validar offline.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
    /// Incluir la salida cruda `output` completa estilo Feedback Zone (por defecto `true`).
    #[serde(default)]
    pub include_output: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ValidateDiffParams {
    /// Ruta absoluta del `.vdz` original (antes del cambio).
    pub before_path: PathBuf,
    /// Ruta absoluta del `.vdz` modificado (después del cambio).
    pub after_path: PathBuf,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DiagnoseParams {
    /// Ruta absoluta del `.vdz` a diagnosticar offline.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UnusedAuditParams {
    /// Ruta absoluta del `.vdz` a auditar offline.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetMigrateCheckParams {
    /// Ruta absoluta del `.vdz`.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Nombre del target a migrar.
    pub target: String,
    /// Nuevo modelo HMI destino (p. ej. `Model_HMIGTO6310`, `Model_HMISTO531_532`).
    pub new_model: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VariableTypeImpactParams {
    /// Ruta absoluta del `.vdz`.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Nombre completo de la variable (p. ej. `Carpeta.Var`).
    pub variable: String,
    /// Nuevo tipo de dato (`BOOL`, `INT`, `UINT`, `DINT`, `UDINT`, `REAL`, `STRING`).
    pub new_type: String,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VariableRenamePreviewParams {
    /// Ruta absoluta del `.vdz`.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Nombre actual de la variable.
    pub old_name: String,
    /// Nuevo nombre propuesto para la variable.
    pub new_name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BuildParams {
    /// Proyecto abierto. Indica `project` o `path`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Ruta absoluta de un .vdz: compila una copia aparte y la descarta.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Incluir la salida cruda `output` completa. Por defecto se omite cuando `messages` se parsea bien (ahorra tokens).
    #[serde(default)]
    pub include_output: Option<bool>,
    /// Si es `true` con `path`, ejecuta primero el validador offline (<100 ms) y devuelve sus errores sin lanzar Vijeo-Frame si hay errores.
    #[serde(default)]
    pub preflight: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetBuildParams {
    /// Proyecto abierto. Indica `project` o `path`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Ruta absoluta de un .vdz. Indica `project` o `path`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Nombre del target (sin distinguir mayúsculas).
    pub target: String,
    /// Incluir la salida cruda `output` completa. Por defecto se omite cuando `messages` se parsea bien.
    #[serde(default)]
    pub include_output: Option<bool>,
    /// Si es `true` con `path`, ejecuta primero el validador offline (<100 ms) y devuelve sus errores sin lanzar Vijeo-Frame si hay errores.
    #[serde(default)]
    pub preflight: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetConfigParams {
    /// Proyecto abierto. Indica `project` o `path`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Ruta absoluta de un .vdz (offline). Indica `project` o `path`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Sólo este target (por defecto, todos).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetConfigSetParams {
    /// Ruta absoluta del .vdz (offline; no puede estar abierto con project_open).
    #[serde(alias = "vdz_path", alias = "file")]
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
    /// Si es `true`, valida offline antes y después de escribir y devuelve `validation_diff`.
    #[serde(default)]
    pub validate: Option<bool>,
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
    #[serde(default, alias = "vdz_path", alias = "file")]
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
    #[serde(alias = "panel_name")]
    pub panel: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelCreateParams {
    /// Ruta absoluta del `.vdz` (modo offline). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP (modo online Vijeo-Frame). Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Target (obligatorio con `project`; opcional con `path` si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Con `project`: `base` (por defecto) o `popup` (ventana emergente, con su panel dentro).
    #[serde(default)]
    pub kind: PanelKind,
    /// Nombre del panel o de la ventana nueva (obligatorio con `path`; opcional con `project`).
    #[serde(default, alias = "panel_name")]
    pub name: Option<String>,
    /// Con `path`: carpeta de paneles base donde crear el panel (opcional).
    #[serde(default)]
    pub folder: Option<String>,
    /// Con `path`: guardar en otro `.vdz` (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Con `path`: reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Con `path`: sólo comprobar sin escribir.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelRenameParams {
    /// Ruta absoluta del `.vdz` (modo offline). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP (modo online Vijeo-Frame). Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Target (obligatorio con `project`; opcional con `path` si sólo hay uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Con `project`: `base` (por defecto) o `popup` (ventana emergente).
    #[serde(default)]
    pub kind: PanelKind,
    /// Con `path`: grupo (`Base Panels`, `Master Panels` o `Popup Windows`, opcional).
    #[serde(default)]
    pub group: Option<String>,
    /// Panel base (`BP:\Carpeta\Panel`, `Carpeta\Panel` o nombre único) o ventana emergente.
    #[serde(alias = "panel_name")]
    pub panel: String,
    /// Nombre nuevo: una letra y luego letras, dígitos o `_` (la convención de Vijeo).
    pub new_name: String,
    /// Con `path`: guardar en otro `.vdz` (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Con `path`: reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Con `path`: sólo comprobar sin escribir.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelDeleteParams {
    /// Ruta absoluta del `.vdz` (modo offline). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP (modo online Vijeo-Frame). Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Target (obligatorio con `project`; opcional con `path` si sólo hay uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Con `project`: `base` (por defecto) o `popup` (ventana emergente, con sus paneles).
    #[serde(default)]
    pub kind: PanelKind,
    /// Con `path`: grupo (`Base Panels`, `Master Panels` o `Popup Windows`, opcional).
    #[serde(default)]
    pub group: Option<String>,
    /// Panel o ventana emergente (como en `panel_rename`).
    #[serde(alias = "panel_name")]
    pub panel: String,
    /// Borrar aunque haya acciones u otras referencias a la pantalla (quedan sin destino y se devuelven).
    #[serde(default)]
    pub force: bool,
    /// Con `path`: guardar en otro `.vdz` (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Con `path`: reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Con `path`: sólo comprobar sin escribir.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelEditParams {
    /// Ruta absoluta del `.vdz` (modo offline directo sobre `.SwxCF`). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP (modo online vía portapapeles de Vijeo). Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Target (obligatorio con `project`; opcional con `path` si sólo hay uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Con `path`: grupo (`Base Panels`, `Master Panels` o `Popup Windows`, opcional).
    #[serde(default)]
    pub group: Option<String>,
    /// Panel (`BP:\Carpeta\Panel`, `Carpeta\Panel`, `Ventana\Panel` o nombre único).
    #[serde(alias = "panel_name")]
    pub panel: String,
    /// Operaciones de edición, en orden.
    #[serde(alias = "ops", alias = "edits")]
    pub operations: Vec<PanelEditOp>,
    /// Con `path`: guardar en otro `.vdz` (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Con `path`: reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Sólo comprobar sin escribir.
    #[serde(default)]
    pub dry_run: bool,
    /// Con `project`: omite el `Ctrl+S` inmediato en Vijeo para encadenar ediciones sin pausas.
    #[serde(default)]
    pub defer_save: bool,
    /// Si es `false`, omite la lista completa de objetos del panel en la respuesta para ahorrar tokens.
    #[serde(default = "default_true")]
    pub return_objects: bool,
    /// Con `path`: si es `true`, valida offline antes y después de escribir y devuelve `validation_diff`.
    #[serde(default)]
    pub validate: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelInsertParams {
    /// Ruta absoluta del `.vdz` (modo offline directo sobre `.SwxCF`). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP (modo online vía portapapeles de Vijeo; necesario para `toolchest`). Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Target (obligatorio con `project`; opcional con `path` si sólo hay uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Con `path`: grupo (`Base Panels`, `Master Panels` o `Popup Windows`, opcional).
    #[serde(default)]
    pub group: Option<String>,
    /// Panel de destino (`BP:\Carpeta\Panel`, `Carpeta\Panel`, `Ventana\Panel` o nombre único).
    #[serde(alias = "panel_name")]
    pub panel: String,
    /// Objetos a insertar (`create`, `from_panel` + `object` o, con `project`, `toolchest`).
    pub items: Vec<PanelInsertItem>,
    /// Con `path`: guardar en otro `.vdz` (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Con `path`: reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Con `path`: sólo comprobar sin escribir.
    #[serde(default)]
    pub dry_run: bool,
    /// Con `project`: omite el `Ctrl+S` inmediato en Vijeo para encadenar inserciones sin pausas.
    #[serde(default)]
    pub defer_save: bool,
    /// Si es `false`, omite la lista completa de objetos del panel en la respuesta para ahorrar tokens.
    #[serde(default = "default_true")]
    pub return_objects: bool,
    /// Con `path`: si es `true`, valida offline antes y después de escribir y devuelve `validation_diff`.
    #[serde(default)]
    pub validate: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VariablesImportParams {
    /// Ruta absoluta del `.vdz` (modo offline directo en `TagDatabase`). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP (modo online vía UI `Import Variables`). Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Target (opcional si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Ruta absoluta de un CSV de variables de Vijeo.
    #[serde(default)]
    pub csv: Option<PathBuf>,
    /// Con `path`: contenido CSV en texto plano (alternativa a `csv` y `variables`).
    #[serde(default)]
    pub csv_text: Option<String>,
    /// Variables estructuradas (alternativa a `csv` y `csv_text`).
    #[serde(default)]
    pub variables: Option<Vec<VariableSpec>>,
    /// Idioma de los mensajes de alarma (con `variables`).
    #[serde(default)]
    pub language: Option<String>,
    /// Reemplazar las variables que ya existen.
    #[serde(default)]
    pub replace_existing: bool,
    /// Con `path`: guardar en otro `.vdz` (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Con `path`: reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Con `path`: sólo comprobar sin escribir.
    #[serde(default)]
    pub dry_run: bool,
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
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Target (obligatorio con `project`; opcional con `path` si sólo hay uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Nombre completo de la variable (p.ej. MyController.Alarms.xAlarmEStop_1).
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzPanelListParams {
    /// Ruta absoluta del .vdz (offline). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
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

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzCrossReferencesParams {
    /// Ruta absoluta del .vdz (offline). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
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

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzPanelRenderParams {
    /// Ruta absoluta del `.vdz` o `.SwxCF` (offline). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP. Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Con `project`, si es `true` fuerza guardar la copia en Vijeo antes de renderizar (por defecto `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    #[serde(flatten)]
    pub options: vijeo_core::PanelRenderOptions,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzDiffParams {
    /// Ruta absoluta del primer `.vdz` o `.SwxCF` (base / antes).
    pub path_a: PathBuf,
    /// Ruta absoluta del segundo `.vdz` o `.SwxCF` (comparado / después).
    pub path_b: PathBuf,
    /// Filtrar por un target concreto (opcional).
    #[serde(default)]
    pub target: Option<String>,
    /// Comparar objetos gráficos dentro de cada pantalla (por defecto `true`).
    #[serde(default = "default_true")]
    pub include_objects: bool,
    /// Comparar acciones y scripts extraídos (por defecto `true`).
    #[serde(default = "default_true")]
    pub include_scripts: bool,
    /// Si es `true`, desactiva `include_objects` e `include_scripts` para un diff rápido de alto nivel.
    #[serde(default)]
    pub summary_only: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzDocExportParams {
    /// Ruta absoluta del `.vdz` o `.SwxCF` (offline). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP. Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Con `project`, si es `true` fuerza guardar la copia en Vijeo antes de exportar (por defecto `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    #[serde(flatten)]
    pub options: vijeo_core::VdzDocExportOptions,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzSubsystemsParams {
    /// Ruta absoluta del `.vdz` o `.SwxCF` (offline). Indica `path` o `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Proyecto abierto en el MCP. Indica `path` o `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Con `project`, si es `true` fuerza guardar la copia en Vijeo antes de leer (por defecto `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    /// Target (opcional si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Sección a leer: `all` (por defecto), `security`, `recipes` o `data_logging`.
    #[serde(default)]
    pub section: vijeo_core::SubsystemSection,
}
