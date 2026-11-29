use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use super::{
    default_true, ExtendedTargetConfigChanges, PanelEditOp, PanelInsertItem, SwitchAction, ValidationReport, VariableEdit,
};

/// Deserializes `Option<Option<T>>` so that an omitted field yields `None` (unchanged),
/// an explicit JSON `null` yields `Some(None)` (clear), and a value yields `Some(Some(v))`.
fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

// ---------------------------------------------------------------- vdz_panel_render

/// Incidencia de diseño detectada al renderizar un panel a SVG.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LayoutIssue {
    /// `"out_of_bounds"` o `"overlap"`.
    pub kind: String,
    pub object: String,
    pub detail: String,
}

/// Opciones de renderizado SVG offline de un panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PanelRenderOptions {
    /// Target (opcional si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Grupo de paneles: `base`, `master` o `popup` (opcional).
    #[serde(default)]
    pub group: Option<String>,
    /// Panel (`BP:\Carpeta\Panel`, `Carpeta\Panel`, `Ventana\Panel` o nombre único).
    pub panel: String,
    /// Ancho explícito en píxeles (por defecto se toma del target/catálogo).
    #[serde(default)]
    pub width: Option<u32>,
    /// Alto explícito en píxeles (por defecto se toma del target/catálogo).
    #[serde(default)]
    pub height: Option<u32>,
    /// Mostrar etiquetas de texto en botones/lámparas (por defecto `true`).
    #[serde(default = "default_true")]
    pub show_labels: bool,
    /// Mostrar nombres de variables en objetos vinculados (por defecto `true`).
    #[serde(default = "default_true")]
    pub show_variables: bool,
    /// Dibujar rejilla de 20/100 px (por defecto `false`).
    #[serde(default)]
    pub show_grid: bool,
    /// Resaltar objetos fuera de límites o solapados (por defecto `true`).
    #[serde(default = "default_true")]
    pub highlight_issues: bool,
    /// Ruta absoluta `.svg` donde guardar el resultado (opcional).
    #[serde(default)]
    pub save_svg: Option<PathBuf>,
    /// Ruta absoluta `.png` donde guardar el render rasterizado (opcional).
    #[serde(default)]
    pub save_png: Option<PathBuf>,
    /// Reemplazar `save_svg` / `save_png` si ya existen.
    #[serde(default)]
    pub overwrite: bool,
    /// Incluir la cadena SVG en la respuesta JSON (por defecto `false` si se pasa `save_svg`, `save_png` o `include_image: true`; `true` en caso contrario).
    #[serde(default)]
    pub include_svg: Option<bool>,
    /// Incluir vista previa visual PNG como bloque `image/png` en la respuesta MCP (por defecto `false`).
    #[serde(default)]
    pub include_image: bool,
}

/// Resultado de `vdz_panel_render`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzPanelRenderResult {
    pub target: String,
    pub group: String,
    pub panel: String,
    pub width: u32,
    pub height: u32,
    pub object_count: usize,
    pub svg_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub png_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub svg: Option<String>,
    /// PNG en base64 para el bloque `ContentBlock::image` de MCP (no se serializa en el JSON de texto).
    #[serde(skip)]
    pub png_base64: Option<String>,
    pub layout_issues: Vec<LayoutIssue>,
}

// ---------------------------------------------------------------- vdz_diff

/// Opciones de comparación semántica entre dos `.vdz` / `.SwxCF`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzDiffOptions {
    /// Filtrar por un target concreto (opcional).
    #[serde(default)]
    pub target: Option<String>,
    /// Comparar objetos gráficos dentro de cada pantalla (por defecto `true`).
    #[serde(default = "default_true")]
    pub include_objects: bool,
    /// Comparar acciones y scripts extraídos (por defecto `true`).
    #[serde(default = "default_true")]
    pub include_scripts: bool,
}

impl Default for VdzDiffOptions {
    fn default() -> Self {
        Self { target: None, include_objects: true, include_scripts: true }
    }
}

/// Contadores resumen de `vdz_diff`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzDiffSummary {
    pub targets_added: usize,
    pub targets_removed: usize,
    pub targets_modified: usize,
    pub config_changes: usize,
    pub variables_added: usize,
    pub variables_removed: usize,
    pub variables_modified: usize,
    pub screens_added: usize,
    pub screens_removed: usize,
    pub screens_modified: usize,
    pub objects_added: usize,
    pub objects_removed: usize,
    pub objects_modified: usize,
    pub actions_added: usize,
    pub actions_removed: usize,
    pub actions_modified: usize,
    pub scripts_changed: usize,
}

/// Informe semántico de diferencias entre dos `.vdz` / `.SwxCF`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VdzDiffResult {
    pub path_a: String,
    pub path_b: String,
    pub identical: bool,
    pub summary: VdzDiffSummary,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets_added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets_removed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_diffs: Vec<serde_json::Value>,
}

// ---------------------------------------------------------------- vdz_doc_export

/// Opciones de exportación de documentación Markdown offline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzDocExportOptions {
    /// Filtrar por un target concreto (opcional).
    #[serde(default)]
    pub target: Option<String>,
    /// Incluir variables de sistema (`_…`, por defecto `false`).
    #[serde(default)]
    pub include_system_vars: bool,
    /// Incluir bloques de scripts de acciones (por defecto `true`).
    #[serde(default = "default_true")]
    pub include_scripts: bool,
    /// Incluir resumen de referencias cruzadas y variables sin usar (por defecto `true`).
    #[serde(default = "default_true")]
    pub include_xrefs: bool,
    /// Ruta absoluta `.md` donde guardar la documentación (opcional).
    #[serde(default)]
    pub save_to: Option<PathBuf>,
    /// Reemplazar `save_to` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Incluir el Markdown completo en la respuesta JSON (por defecto `false` si se pasa `save_to`, `true` en caso contrario).
    #[serde(default)]
    pub include_markdown: Option<bool>,
}

impl Default for VdzDocExportOptions {
    fn default() -> Self {
        Self {
            target: None,
            include_system_vars: false,
            include_scripts: true,
            include_xrefs: true,
            save_to: None,
            overwrite: false,
            include_markdown: None,
        }
    }
}

/// Resultado de `vdz_doc_export`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzDocExportResult {
    pub targets: Vec<String>,
    pub variable_count: usize,
    pub alarm_count: usize,
    pub screen_count: usize,
    pub action_count: usize,
    pub markdown_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
}

// ---------------------------------------------------------------- vdz_action_edit

/// Especificación de disparador para acciones globales o de panel (`vdz_action_edit`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActionTriggerSpec {
    /// Disparador periódico (en un panel equivale a `While Open`).
    Periodic {
        /// Periodo en segundos (> 0).
        frequency: f32,
        /// `"Monitored"`, `"Normal"` (por defecto) o `"Low"`.
        #[serde(default)]
        scheduling: Option<String>,
    },
    /// Alias para acciones de panel `While Open`.
    WhileOpen {
        /// Periodo en segundos (> 0).
        frequency: f32,
        /// `"Monitored"`, `"Normal"` (por defecto) o `"Low"`.
        #[serde(default)]
        scheduling: Option<String>,
    },
    /// Disparador programado (`Daily` o `Weekly`).
    Scheduled {
        /// `"Daily"` (por defecto) o `"Weekly"`.
        #[serde(default)]
        schedule_kind: Option<String>,
        hour: u16,
        minute: u16,
        #[serde(default)]
        repeat_minutes: u16,
        /// Máscara de días (bit 0 = domingo … bit 6 = sábado).
        #[serde(default)]
        days_mask: u8,
    },
    /// Disparador condicional sobre una variable (`WhenTrue`, `WhenFalse`, `OnDataChange`).
    Conditional {
        variable: String,
        condition: String,
    },
    /// Disparador por evento (`OnStartup`, `OnShutdown`, `OnLowSpace`, `WhenTouch`, `OnOpen`, `OnClose`).
    Event {
        event: String,
    },
    /// Disparador por alarma de variable (`Active`, `Acknowledged`, `ReturnNormal`, `StateChange`).
    VariableAlarm {
        variable: String,
        condition: String,
    },
    /// Disparador por grupo de alarmas (`OverZero`, `ReturnZero`).
    AlarmGroup {
        /// Id numérico del grupo (si se omite, se resuelve por `group_name` en `TagDb`).
        #[serde(default)]
        group_id: Option<u32>,
        group_name: String,
        condition: String,
    },
}

/// Operación CRUD offline sobre acciones globales o de panel (`vdz_action_edit`).
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ActionEditOp {
    /// Añade una acción global al target.
    AddGlobal {
        trigger: ActionTriggerSpec,
        #[serde(default)]
        interlock: Option<String>,
        #[serde(default)]
        description: Option<String>,
        operations: Vec<SwitchAction>,
    },
    /// Actualiza una acción global existente por índice base 1 (`ActionInfo::index`).
    UpdateGlobal {
        index: u32,
        #[serde(default)]
        trigger: Option<ActionTriggerSpec>,
        /// Cadena fija enclavamiento, `null` lo quita, omitido lo deja igual.
        #[serde(default, deserialize_with = "deserialize_double_option")]
        interlock: Option<Option<String>>,
        /// Cadena fija descripción, `null` la quita, omitido la deja igual.
        #[serde(default, deserialize_with = "deserialize_double_option")]
        description: Option<Option<String>>,
        #[serde(default)]
        operations: Option<Vec<SwitchAction>>,
    },
    /// Elimina una acción global existente por índice base 1.
    DeleteGlobal {
        index: u32,
    },
    /// Añade una acción de panel (base, maestro o ventana emergente).
    AddPanelAction {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        trigger: ActionTriggerSpec,
        #[serde(default)]
        interlock: Option<String>,
        #[serde(default)]
        description: Option<String>,
        operations: Vec<SwitchAction>,
    },
    /// Actualiza una acción de panel existente por índice base 1.
    UpdatePanelAction {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        index: u32,
        #[serde(default)]
        trigger: Option<ActionTriggerSpec>,
        #[serde(default, deserialize_with = "deserialize_double_option")]
        interlock: Option<Option<String>>,
        #[serde(default, deserialize_with = "deserialize_double_option")]
        description: Option<Option<String>>,
        #[serde(default)]
        operations: Option<Vec<SwitchAction>>,
    },
    /// Elimina una acción de panel existente por índice base 1.
    DeletePanelAction {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        index: u32,
    },
}

/// Petición de `vdz_action_edit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzActionEditRequest {
    /// Ruta absoluta del `.vdz` (offline).
    pub path: PathBuf,
    /// Target (opcional si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Lista ordenada de operaciones CRUD sobre acciones globales o de panel.
    pub operations: Vec<ActionEditOp>,
    /// Guardar en otro `.vdz` (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Sólo validar y compilar scripts sin escribir el fichero.
    #[serde(default)]
    pub dry_run: bool,
    /// Si es `true`, valida offline antes y después de escribir y devuelve `validation_diff`.
    #[serde(default)]
    pub validate: Option<bool>,
}

/// Resultado de `vdz_action_edit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzActionEditResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub global_count: usize,
    /// Delta de diagnósticos offline (`before` vs `after`) cuando `validate: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_diff: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- vdz_subsystems & vdz_security_user_edit

/// Sección de subsistemas a leer con `vdz_subsystems`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubsystemSection {
    #[default]
    All,
    Security,
    Recipes,
    DataLogging,
}

/// Informe de seguridad / usuarios de un target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SecurityReport {
    pub enabled: bool,
    pub key_encrypted: String,
    pub groups: Vec<SecurityGroup>,
    pub users: Vec<SecurityUser>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password_policy: Option<PasswordPolicy>,
}

/// Grupo de seguridad de un target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SecurityGroup {
    pub name: String,
    pub level: u16,
    pub raw_flags: [u8; 8],
}

/// Usuario de seguridad del proyecto/target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SecurityUser {
    pub id: u32,
    pub name: String,
    pub description: String,
    pub password_hash: String,
    pub has_password: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// Política de contraseñas de seguridad.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PasswordPolicy {
    pub expire_after_days: u16,
    pub max_attempts: u32,
    pub min_length: u32,
    pub compare_previous: u32,
    pub min_uppercase: u32,
    pub min_lowercase: u32,
    pub min_digits_or_special: u32,
}

/// Informe de recetas y grupos de recetas de un target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RecipesReport {
    pub groups: Vec<RecipeGroup>,
    pub controls: Vec<RecipeControl>,
}

/// Control de recetas registrado en el gestor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RecipeControl {
    pub name: String,
    pub is_parison: bool,
    pub control_index: u32,
}

/// Grupo de recetas de un target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RecipeGroup {
    pub stream_name: String,
    pub id: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub is_parison: bool,
    pub ingredients: Vec<RecipeIngredient>,
    pub recipes: Vec<Recipe>,
}

/// Ingrediente de un grupo de recetas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RecipeIngredient {
    pub index: usize,
    pub label_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Receta individual dentro de un grupo de recetas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Recipe {
    pub id: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub values: Vec<String>,
}

/// Informe de registro de datos (Data Logging) de un target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DataLoggingReport {
    pub flush_time: String,
    pub start_of_day: String,
    pub groups: Vec<DataLogGroup>,
}

/// Grupo individual de registro de datos.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DataLogGroup {
    pub name: String,
    /// `"Periodic"` or `"Trigger"`.
    pub sampling_type: String,
    pub deviation: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_variable: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_variable: Option<String>,
    pub interval_seconds: u32,
    /// `"SRAM"`, `"FILE"`, or `"SRAMANDFILE"`.
    pub storage_type: String,
    pub ram_records: u16,
    /// `"Days"` or `"Records"`.
    pub file_limit: String,
    pub num_days: u16,
    pub num_files_to_keep: u16,
}

/// Resultado de `vdz_subsystems`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VdzSubsystemsResult {
    pub target: String,
    pub section: SubsystemSection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipes: Option<RecipesReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_logging: Option<DataLoggingReport>,
}

/// Operación sobre usuarios de seguridad en `vdz_security_user_edit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SecurityUserEditOp {
    /// Añade un usuario nuevo.
    Add {
        name: String,
        #[serde(default)]
        password: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        group: Option<String>,
    },
    /// Actualiza contraseña, descripción y/o grupo de un usuario existente.
    Set {
        name: String,
        #[serde(default)]
        password: Option<String>,
        #[serde(default)]
        description: Option<String>,
        /// Cadena asigna grupo, `null` quita el grupo, omitido lo deja igual.
        #[serde(default, deserialize_with = "deserialize_double_option")]
        group: Option<Option<String>>,
    },
    /// Elimina un usuario existente.
    Remove {
        name: String,
    },
    /// Añade un grupo de seguridad (inicializando el gestor de seguridad del target si no existe).
    AddGroup {
        name: String,
        #[serde(default)]
        level: Option<u16>,
    },
    /// Elimina un grupo de seguridad existente (y limpia sus asignaciones de usuarios).
    RemoveGroup {
        name: String,
    },
}

/// Petición de `vdz_security_user_edit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzSecurityUserEditRequest {
    /// Ruta absoluta del `.vdz` (offline).
    pub path: PathBuf,
    /// Target (opcional si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Lista ordenada de operaciones sobre usuarios (`add`, `set`, `remove`).
    pub operations: Vec<SecurityUserEditOp>,
    /// Guardar en otro `.vdz` (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Sólo comprobar y previsualizar cambios sin escribir.
    #[serde(default)]
    pub dry_run: bool,
}

/// Resultado de `vdz_security_user_edit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VdzSecurityUserEditResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub changes: Vec<String>,
    pub users: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- vdz_recipes_edit & vdz_datalogging_edit

/// Especificación de ingrediente al crear un grupo de recetas offline (`RecipeEditOp::AddGroup`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RecipeIngredientSpec {
    /// Etiqueta del ingrediente en la tabla de idiomas del target.
    #[serde(alias = "name")]
    pub label: String,
    /// Variable del target vinculada al ingrediente (obligatoria para que Vijeo compile sin `Error 4309`).
    #[serde(default)]
    pub variable: Option<String>,
}

/// Operación CRUD offline sobre recetas y grupos de recetas (`vdz_recipes_edit`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RecipeEditOp {
    /// Crea un grupo de recetas nuevo con sus ingredientes (inicializando `RecipeGroups` si no existe).
    AddGroup {
        name: String,
        #[serde(default)]
        label: Option<String>,
        ingredients: Vec<RecipeIngredientSpec>,
    },
    /// Añade una receta a un grupo de recetas existente.
    AddRecipe {
        group: String,
        name: String,
        #[serde(default)]
        label: Option<String>,
        values: Vec<String>,
    },
    /// Actualiza etiqueta y/o valores de una receta existente.
    SetRecipe {
        group: String,
        name: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        values: Option<Vec<String>>,
    },
    /// Elimina una receta de un grupo.
    DeleteRecipe { group: String, name: String },
    /// Renombra un grupo de recetas (y opcionalmente actualiza su etiqueta).
    RenameGroup {
        group: String,
        new_name: String,
        #[serde(default)]
        label: Option<String>,
    },
}

/// Petición de `vdz_recipes_edit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzRecipesEditRequest {
    /// Ruta absoluta del `.vdz` (offline).
    pub path: PathBuf,
    /// Target (opcional si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Lista ordenada de operaciones sobre recetas (`add_recipe`, `set_recipe`, `delete_recipe`, `rename_group`).
    pub operations: Vec<RecipeEditOp>,
    /// Guardar en otro `.vdz` (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Sólo comprobar y previsualizar cambios sin escribir.
    #[serde(default)]
    pub dry_run: bool,
}

/// Resultado de `vdz_recipes_edit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VdzRecipesEditResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub recipes: serde_json::Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Operación CRUD offline sobre grupos y horario de registro de datos (`vdz_datalogging_edit`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DataLogEditOp {
    /// Crea un grupo de registro de datos.
    AddGroup {
        name: String,
        #[serde(default)]
        sampling_type: Option<String>,
        #[serde(default)]
        interval_sec: Option<u32>,
        #[serde(default)]
        deviation: Option<f32>,
        #[serde(default)]
        storage_type: Option<String>,
        #[serde(default)]
        ram_records: Option<u16>,
        #[serde(default)]
        file_limit: Option<String>,
        #[serde(default)]
        num_days: Option<u16>,
        #[serde(default)]
        num_files_to_keep: Option<u16>,
    },
    /// Modifica propiedades y/o renombra un grupo de registro de datos existente.
    SetGroup {
        name: String,
        #[serde(default)]
        new_name: Option<String>,
        #[serde(default)]
        sampling_type: Option<String>,
        #[serde(default)]
        interval_sec: Option<u32>,
        #[serde(default)]
        deviation: Option<f32>,
        #[serde(default)]
        storage_type: Option<String>,
        #[serde(default)]
        ram_records: Option<u16>,
        #[serde(default)]
        file_limit: Option<String>,
        #[serde(default)]
        num_days: Option<u16>,
        #[serde(default)]
        num_files_to_keep: Option<u16>,
    },
    /// Elimina un grupo de registro de datos existente.
    DeleteGroup { name: String },
    /// Cambia el horario global (`flush_time` / `start_of_day` en formato `HH:MM`).
    SetSchedule {
        #[serde(default)]
        flush_time: Option<String>,
        #[serde(default)]
        start_of_day: Option<String>,
    },
}

/// Petición de `vdz_datalogging_edit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzDataLoggingEditRequest {
    /// Ruta absoluta del `.vdz` (offline).
    pub path: PathBuf,
    /// Target (opcional si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Lista ordenada de operaciones sobre registro de datos (`add_group`, `set_group`, `delete_group`, `set_schedule`).
    pub operations: Vec<DataLogEditOp>,
    /// Guardar en otro `.vdz` (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Sólo comprobar y previsualizar cambios sin escribir.
    #[serde(default)]
    pub dry_run: bool,
}

/// Resultado de `vdz_datalogging_edit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VdzDataLoggingEditResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub data_logging: serde_json::Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- vdz_batch

/// Paso individual de un lote transaccional offline (`vdz_batch`).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum VdzBatchStep {
    /// Edita variables y carpetas en `TagDatabase` (equivalente a `vdz_variable_edit`).
    Variables {
        #[serde(alias = "edits")]
        operations: Vec<VariableEdit>,
    },
    /// Edita configuración de red, propiedades, drivers y equipos (equivalente a `target_config_set`).
    Config { changes: ExtendedTargetConfigChanges },
    /// Crea un panel base vacío (opcionalmente dentro de `folder`).
    PanelCreate {
        name: String,
        #[serde(default)]
        folder: Option<String>,
    },
    /// Clona un panel base, maestro o ventana emergente existente (con `empty: true` lo vacía en paneles base).
    PanelClone {
        #[serde(default)]
        group: Option<String>,
        source_panel: String,
        new_name: String,
        #[serde(default)]
        dest_folder: Option<String>,
        #[serde(default)]
        empty: bool,
        #[serde(default)]
        panel_id: Option<u32>,
        #[serde(default)]
        master_panel_id: Option<u32>,
    },
    /// Renombra un panel base, maestro o ventana emergente.
    PanelRename {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        new_name: String,
    },
    /// Borra un panel base, maestro o ventana emergente.
    PanelDelete {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        #[serde(default)]
        force: bool,
    },
    /// Crea una carpeta de paneles base.
    PanelFolderCreate {
        #[serde(alias = "folder")]
        path: String,
    },
    /// Edita objetos de un panel base, maestro o popup.
    PanelEdit {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        #[serde(alias = "ops")]
        operations: Vec<PanelEditOp>,
    },
    /// Inserta objetos (`create` o `from_panel`) en un panel base, maestro o popup.
    PanelInsert {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        items: Vec<PanelInsertItem>,
    },
    /// Crea, actualiza o elimina acciones globales y de panel.
    Actions { operations: Vec<ActionEditOp> },
    /// Añade/clona un equipo Modbus TCP bajo un driver existente.
    EquipmentAdd {
        driver: String,
        name: String,
        #[serde(default, alias = "ip_address")]
        ip: Option<String>,
        #[serde(default)]
        port: Option<u16>,
        #[serde(default)]
        unit_id: Option<u8>,
        #[serde(default)]
        scan_rate_ms: Option<u32>,
    },
    /// Elimina un equipo de un driver.
    EquipmentRemove {
        driver: String,
        #[serde(alias = "equipment")]
        name: String,
    },
    /// Edita la frecuencia (`scan_rate_ms`) y/o renombra un grupo de escaneo.
    ScanGroupEdit {
        #[serde(default)]
        driver: Option<String>,
        #[serde(default)]
        equipment: Option<String>,
        scan_group: String,
        #[serde(default)]
        scan_rate_ms: Option<u32>,
        #[serde(default)]
        new_name: Option<String>,
    },
    /// Crea, modifica o elimina usuarios de seguridad.
    SecurityUsers { operations: Vec<SecurityUserEditOp> },
    /// Crea, modifica o elimina recetas y grupos de recetas.
    Recipes { operations: Vec<RecipeEditOp> },
    /// Crea, modifica o elimina grupos y horario de registro de datos (`data_logging`).
    DataLogging { operations: Vec<DataLogEditOp> },
}

/// Petición de `vdz_batch`: aplica múltiples pasos en memoria sobre un único `.vdz` y escribe una sola vez.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzBatchRequest {
    /// Ruta absoluta del `.vdz` (offline).
    pub path: PathBuf,
    /// Target sobre el que se aplican todos los pasos (opcional si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Pasos a ejecutar en orden sobre el mismo `.SwxCF` en memoria. Si alguno falla, no se escribe nada.
    pub steps: Vec<VdzBatchStep>,
    /// Ejecutar `vdz_validate` al final del lote sobre el `.SwxCF` resultante (por defecto `true`).
    #[serde(default = "default_true")]
    pub validate_after: bool,
    /// Si `validate_after` introduce nuevos errores, abortar sin escribir el `.vdz` (por defecto `true`).
    #[serde(default = "default_true")]
    pub fail_on_validation_errors: bool,
    /// Guardar en otro `.vdz` (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Ejecutar y validar todo en memoria sin escribir el fichero.
    #[serde(default)]
    pub dry_run: bool,
}

/// Resultado de `vdz_batch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzBatchResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub steps_executed: usize,
    pub step_summaries: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validation: Option<ValidationReport>,
    /// Delta de diagnósticos offline (`before` vs `after`) cuando `validate_after: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_diff: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

// ---------------------------------------------------------------- vdz_overview

/// Resumen compacto de una pantalla en `vdz_overview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OverviewPanelEntry {
    pub group: String,
    pub path: String,
    pub id: u32,
    pub objects: usize,
}

/// Resumen de pantallas de un target en `vdz_overview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OverviewPanels {
    pub base: usize,
    pub popup: usize,
    pub master: usize,
    pub total: usize,
    pub list: Vec<OverviewPanelEntry>,
}

/// Resumen de variables de un target en `vdz_overview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OverviewVariables {
    pub total: usize,
    pub internal: usize,
    pub external: usize,
    pub with_alarm: usize,
    pub folders: usize,
    pub by_type: std::collections::BTreeMap<String, usize>,
}

/// Resumen de un equipo de comunicación y sus grupos de escaneo en `vdz_overview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OverviewEquipment {
    pub driver: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip_address: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scan_groups: Vec<String>,
}

/// Contadores de subsistemas de un target en `vdz_overview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OverviewSubsystems {
    pub security_enabled: bool,
    pub security_groups: usize,
    pub security_users: usize,
    pub recipe_groups: usize,
    pub recipes: usize,
    pub data_logging_groups: usize,
}

/// Resumen ejecutivo de un target en `vdz_overview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OverviewTarget {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hmi_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip_address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eth2_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_panel_id: Option<u32>,
    pub variables: OverviewVariables,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipment: Vec<OverviewEquipment>,
    pub panels: OverviewPanels,
    pub global_actions: usize,
    pub panel_actions: usize,
    pub subsystems: OverviewSubsystems,
}

/// Resultado de `vdz_overview`: resumen ejecutivo de un `.vdz`/`.SwxCF` o proyecto abierto en una sola llamada.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzOverviewResult {
    pub source: PathBuf,
    pub targets: Vec<OverviewTarget>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vdz_subsystems_result_json_schema_is_strongly_typed() {
        let schema = schemars::schema_for!(VdzSubsystemsResult);
        let json = serde_json::to_string(&schema).expect("serialize schema");
        for expected in [
            "SecurityReport",
            "SecurityGroup",
            "SecurityUser",
            "PasswordPolicy",
            "RecipesReport",
            "RecipeControl",
            "RecipeGroup",
            "RecipeIngredient",
            "Recipe",
            "DataLoggingReport",
            "DataLogGroup",
        ] {
            assert!(json.contains(expected), "schema missing strongly-typed definition {expected}");
        }
    }

    #[test]
    fn vdz_overview_result_json_schema_is_strongly_typed() {
        let schema = schemars::schema_for!(VdzOverviewResult);
        let json = serde_json::to_string(&schema).expect("serialize overview schema");
        for expected in [
            "OverviewTarget",
            "OverviewVariables",
            "OverviewPanels",
            "OverviewPanelEntry",
            "OverviewEquipment",
            "OverviewSubsystems",
        ] {
            assert!(json.contains(expected), "schema missing definition {expected}");
        }
    }
}
