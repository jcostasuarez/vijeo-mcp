use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Serialize;
use vijeo_core::*;

#[derive(Debug, Serialize, JsonSchema)]
pub struct InstallationOut {
    #[serde(flatten)]
    pub installation: Installation,
    /// Backend that would serve this installation.
    pub backend: Option<String>,
    pub support: Support,
    /// Whether this is the installation currently used by this server.
    pub selected: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct InstallationsOut {
    pub installations: Vec<InstallationOut>,
    pub backends: Vec<String>,
    /// Currently active backend (installed or pure offline).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_backend: Option<BackendInfo>,
    pub error: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct StatusOut {
    pub backend: BackendInfo,
    pub capabilities: CapabilitySet,
    pub status: BackendStatus,
    pub projects: Vec<ProjectSummary>,
    /// All backends currently initialized and cached in this MCP server process.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loaded_backends: Vec<BackendInfo>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SelectVersionOut {
    pub backend: BackendInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_backend: Option<BackendInfo>,
    /// Whether an already-initialized backend from the pool was reused.
    pub reused: bool,
    pub capabilities: CapabilitySet,
    pub exposed_tools: usize,
    pub disabled_tools: usize,
    pub loaded_backends: Vec<BackendInfo>,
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
    /// Path from vdz_panel_list (`BP:\...`).
    pub panel: String,
    /// Number of objects returned (or total including children when no filters or pagination are applied).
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
    /// Number of variables returned in `references`.
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    pub references: Vec<CrossReference>,
    /// Variables not referenced in any panel, action, alarm, etc. (`Target/Variable`).
    pub unused: Vec<String>,
    /// Links from screens to variables that no longer exist (Vijeo reports a build error).
    pub broken: Vec<BrokenLink>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ScriptLintOut {
    pub scripts_checked: usize,
    pub errors: usize,
    pub warnings: usize,
    /// Scripts that could not be checked with the Vijeo compiler (see each entry's `compiler_note`).
    pub not_compiled: usize,
    /// Scripts with issues or not compiler-checked (or all scripts when `include_clean` is true).
    pub scripts: Vec<ScriptLint>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct GotoOut {
    /// Panel opened in the Vijeo window.
    pub opened: PanelRef,
}

/// Unified result for `panel_create` (offline `path` mode or online `project` mode).
#[derive(Debug, Serialize, JsonSchema)]
pub struct PanelCreateOut {
    /// Panel path (`BP:\Motors`, or popup window name).
    pub path: String,
    pub name: String,
    /// PanelID (base panels) or WindowID (popups).
    pub panel_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Path of the written `.vdz` (offline `path` mode only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vdz_path: Option<PathBuf>,
    /// Whether the `.vdz` was written to disk (offline `path` mode only; `false` with `dry_run`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Unified result for `panel_rename` (offline `path` mode or online `project` mode).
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

/// Unified result for `panel_delete` (offline `path` mode or online `project` mode).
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

/// Unified result for `panel_edit` and `panel_insert` (offline `path` mode or online `project` mode).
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
    /// Offline diagnostics delta (`before` vs `after`) when `validate: true` in offline mode (`path`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_diff: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Unified result for `variables_import` (offline `path` mode or online `project` mode).
#[derive(Debug, Serialize, JsonSchema)]
pub struct VariablesImportOut {
    pub target: String,
    /// Path of the written `.vdz` (offline `path` mode).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// Whether the `.vdz` was written (offline `path` mode).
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
    /// Path of the imported CSV (online `project` mode).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub csv: Option<PathBuf>,
    /// Number of variables imported according to Vijeo (online `project` mode).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imported: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub feedback: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}
