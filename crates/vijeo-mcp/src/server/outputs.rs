use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Serialize;
use vijeo_core::*;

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
pub struct PanelObjectsOut {
    pub target: String,
    /// Ruta de vdz_panel_list (`BP:\...`).
    pub panel: String,
    /// Número de objetos devueltos (o total incluyendo hijos si no se aplican filtros ni paginación).
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    pub objects: Vec<PanelObject>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ActionsOut {
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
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

/// Resultado unificado de `panel_create` (modo offline `path` o modo online `project`).
#[derive(Debug, Serialize, JsonSchema)]
pub struct PanelCreateOut {
    /// Ruta del panel (`BP:\Motores`, o nombre de la ventana emergente).
    pub path: String,
    pub name: String,
    /// PanelID (paneles base) o WindowID (popups).
    pub panel_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Ruta del `.vdz` escrito (sólo modo offline `path`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vdz_path: Option<PathBuf>,
    /// Si se escribió el `.vdz` en disco (sólo modo offline `path`; `false` con `dry_run`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Resultado unificado de `panel_rename` (modo offline `path` o modo online `project`).
#[derive(Debug, Serialize, JsonSchema)]
pub struct PanelRenameOut {
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<PanelKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub old_path: String,
    pub path: String,
    pub name: String,
    pub id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vdz_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Resultado unificado de `panel_delete` (modo offline `path` o modo online `project`).
#[derive(Debug, Serialize, JsonSchema)]
pub struct PanelDeleteOut {
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<PanelKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vdz_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dangling_references: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Resultado unificado de `panel_edit` y `panel_insert` (modo offline `path` o modo online `project`).
#[derive(Debug, Serialize, JsonSchema)]
pub struct PanelChangeOut {
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub panel: String,
    pub applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vdz_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written: Option<bool>,
    pub changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<PanelObject>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Delta de diagnósticos offline (`before` vs `after`) cuando `validate: true` en modo offline (`path`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_diff: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Resultado unificado de `variables_import` (modo offline `path` o modo online `project`).
#[derive(Debug, Serialize, JsonSchema)]
pub struct VariablesImportOut {
    pub target: String,
    /// Ruta del `.vdz` escrito (modo offline `path`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// Si se escribió el `.vdz` (modo offline `path`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folders_created: Option<usize>,
    /// Ruta del CSV importado (modo online `project`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub csv: Option<PathBuf>,
    /// Variables importadas según Vijeo (modo online `project`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imported: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub feedback: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}
