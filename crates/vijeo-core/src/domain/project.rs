use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ModelRef;

/// Identifier of an open project in the MCP session (not assigned by Vijeo).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct ProjectId(pub u32);

impl std::fmt::Display for ProjectId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ProjectInfo {
    pub id: ProjectId,
    pub name: String,
    /// Path of the `.vdz` it was opened from or last saved to.
    pub path: Option<PathBuf>,
    /// Whether there are changes made via the MCP that are not yet in the `.vdz` (manual edits in the Vijeo window
    /// are not tracked, though `project_save` saves them as well).
    pub dirty: bool,
    pub targets: Vec<TargetInfo>,
    /// Actions Vijeo performed on the copy when opening it (version upgrade, unsupported model conversion, etc.) and,
    /// on create or save, where the `.vdz` was written.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// `.vdz` opened in Vijeo for the user via `project_show_in_vijeo`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ShownProject {
    pub path: PathBuf,
    /// Name under which it appears in Vijeo's project list.
    pub name: String,
    /// Launched Vijeo-Frame process (user-owned: not managed by the MCP).
    pub pid: u32,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ProjectSummary {
    pub id: ProjectId,
    pub name: String,
    pub path: Option<PathBuf>,
    /// PID of the `Vijeo-Frame.exe` process holding the project open.
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct TargetInfo {
    pub name: String,
    /// Saved model and, for modular models, the display unit (`Model_HMIG3U:HMIDT351 (800x480)`; without display
    /// if multiple displays share that resolution).
    pub hmi_type: String,
    /// Catalog model corresponding to `hmi_type`, if recognized.
    pub model: Option<ModelRef>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BuildResult {
    pub errors: i32,
    pub warnings: i32,
    pub duration_ms: u64,
    /// Errors and warnings with their text, read from Vijeo's output window.
    pub messages: Vec<BuildMessage>,
    /// Complete output window text for this build (excluding blank lines and separators).
    pub output: Vec<String>,
    /// Why messages are missing, if they could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_note: Option<String>,
    /// Actions Vijeo performed on the copy when opening it (version upgrade, unsupported model conversion, etc.).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MessageSeverity {
    Error,
    Warning,
}

/// An error or warning from the output window (`Error 1331: [Driver] [X] requires Equipment Address.`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct BuildMessage {
    pub severity: MessageSeverity,
    /// Vijeo message code (`1331`).
    pub code: Option<u32>,
    /// Text following the code, including `[Driver] [X]` paths identifying the affected object.
    pub text: String,
    /// Output section where it appears (`Target - HMI1`, `HMI1 - I/O`…).
    pub context: Option<String>,
}

/// Current contents of Vijeo's output window.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct FeedbackLog {
    pub messages: Vec<BuildMessage>,
    pub output: Vec<String>,
}

/// Result of `vdz_copy`, `vdz_rename`, and `vdz_delete`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzFileResult {
    /// Resulting `.vdz` path (for `vdz_delete`, the file sent to the Recycle Bin).
    pub path: PathBuf,
    /// Project name inside the `.vdz` (as shown in Vijeo when opened).
    pub name: String,
    /// Previous path (rename) or source path (copy).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<PathBuf>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Request to create a brand-new Vijeo-Designer 6.3 `.vdz` project completely offline.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct VdzProjectNewRequest {
    /// Absolute destination `.vdz` path to create.
    pub dest: PathBuf,
    /// Project name inside the `.vdz` (`<name>.SwxCF`). Defaults to the stem of `dest`.
    #[serde(default)]
    pub project_name: Option<String>,
    /// Optional initial target name (defaults to `"Target1"`).
    #[serde(default)]
    pub target_name: Option<String>,
    /// Optional hardware model selector (e.g. `"HMIGTO2310"`, `"HMIG3U:HMIDT642"`, or `"Model_HMIGTO2310"`).
    #[serde(default)]
    pub model: Option<String>,
    /// Optional hardware family override (e.g. `"Target_HMIGTO"`, `"Target_HMIGTU"`).
    #[serde(default)]
    pub family: Option<String>,
    /// Optional screen width override in pixels (`1..=8192`).
    #[serde(default)]
    pub width: Option<u16>,
    /// Optional screen height override in pixels (`1..=8192`).
    #[serde(default)]
    pub height: Option<u16>,
    /// Optional modular display unit index (`0..N` for modular models, `0xFFFF` for fixed display).
    #[serde(default)]
    pub display_unit_index: Option<u16>,
    /// Optional `CTargetColorMode` enum value (`3`=24-bit, `7`=64K, `6`=16-gray, etc.).
    #[serde(default)]
    pub color_mode: Option<u16>,
    /// Optional Ethernet download IPv4 address (e.g. `"192.168.1.10"`).
    #[serde(default)]
    pub ip_address: Option<String>,
    /// Optional Ethernet download subnet mask (e.g. `"255.255.255.0"`).
    #[serde(default)]
    pub subnet_mask: Option<String>,
    /// Optional target description.
    #[serde(default)]
    pub description: Option<String>,
    /// Overwrite `dest` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
}

/// Result of `vdz_project_new`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct VdzProjectNewResult {
    /// Path of the created `.vdz` file.
    pub path: PathBuf,
    /// Project name inside the `.vdz` (`<project_name>.SwxCF`).
    pub project_name: String,
    /// Initial target name.
    pub target_name: String,
    /// Hardware target family (e.g. `"Target_HMIGTO"`).
    pub family: String,
    /// Hardware target model (e.g. `"Model_HMIGTO5310"`).
    pub model: String,
    /// Screen resolution (e.g. `"640x480"`).
    pub resolution: String,
    /// Configured Ethernet download IPv4 address, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip_address: Option<String>,
    /// Hardware migration changes applied on top of the embedded seed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub migration_changes: Vec<String>,
    /// Non-fatal warnings emitted while creating the project.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Additional informational notes (e.g. Vijeo-Manager workspace collision notice).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Result of Export Project.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct XmlExportResult {
    /// Written `.vxml` file (public XML, `public.xsd`).
    pub path: PathBuf,
    /// Directory containing images referenced by the XML (`FileName`/`FilePath` attributes with absolute paths).
    pub images_dir: Option<PathBuf>,
    pub images: usize,
    pub targets: usize,
    /// Base panels across all targets.
    pub panels: usize,
}
