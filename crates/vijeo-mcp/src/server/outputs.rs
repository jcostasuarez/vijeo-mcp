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
