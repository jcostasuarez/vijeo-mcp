use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use super::{default_true, SwitchAction};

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
    /// Reemplazar `save_svg` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Incluir la cadena SVG en la respuesta JSON (por defecto `false` si se pasa `save_svg`, `true` en caso contrario).
    #[serde(default)]
    pub include_svg: Option<bool>,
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
    pub svg: Option<String>,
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

/// Resultado de `vdz_subsystems`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VdzSubsystemsResult {
    pub target: String,
    pub section: SubsystemSection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipes: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_logging: Option<serde_json::Value>,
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
