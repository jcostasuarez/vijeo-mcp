use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Deserialize;
use vijeo_core::{ExtendedTargetConfigChanges, PanelEditOp, PanelInsertItem, PanelKind, VariableSpec};

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SelectVersionParams {
    /// Target Vijeo-Designer version (e.g. `"6.2"`, `"6.3"`, `"6.2.9"`, or `"auto"` for the best available).
    #[serde(default)]
    pub version: Option<String>,
    /// When `true`, select the pure offline backend for that version (`.vdz`/`.SwxCF` without requiring an installation).
    #[serde(default)]
    pub offline: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectParam {
    /// ID returned by project_open/project_new.
    pub project: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetParam {
    pub project: u32,
    /// Target name (case-insensitive).
    pub target: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NewTargetSpec {
    /// Target name: ASCII, without \ / : * ? " < > | # , ; .
    pub name: String,
    /// Internal code (Model_HMIS5T), commercial name (HMIGTO5310), or full hmi_type.
    pub model: String,
    /// Display module for modular models (HMIGTU): name or prefix, e.g. HMIDT351.
    #[serde(default)]
    pub display: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectNewParams {
    /// Project name: ASCII, without \ / : * ? " < > | # , ; .
    pub name: String,
    /// Absolute path of the .vdz file to create.
    pub save_as: PathBuf,
    /// Overwrite the file if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// First target (Vijeo does not create projects without a target).
    pub target: NewTargetSpec,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectOpenParams {
    /// Absolute path to a .vdz file.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectShowParams {
    /// Absolute path to the .vdz file to open (or `project`).
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP: opens its saved .vdz as-is (or `path`).
    #[serde(default)]
    pub project: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzProjectNewParams {
    /// Absolute path for the new `.vdz` file to create.
    #[serde(alias = "path", alias = "save_as", alias = "vdz_path")]
    pub dest: PathBuf,
    /// Project name inside the `.vdz` (`<name>.SwxCF`). Defaults to the stem of `dest`.
    #[serde(default, alias = "name")]
    pub project_name: Option<String>,
    /// Initial target name (defaults to `"Target1"`).
    #[serde(default)]
    pub target_name: Option<String>,
    /// Hardware model selector resolved via `TargetInfo` (e.g. `"HMIGTO2310"`, `"HMIGTO5310"`, `"HMIG3U:HMIDT642"`, or `"Model_HMIGTO2310"`). Defaults to `Model_HMIGTO5310` (640x480).
    #[serde(default)]
    pub model: Option<String>,
    /// Optional hardware family override (e.g. `"Target_HMIGTO"`, `"Target_HMIGTU"`), useful when running without `TargetInfo`.
    #[serde(default)]
    pub family: Option<String>,
    /// Optional screen width override in pixels (`1..=8192`).
    #[serde(default)]
    pub width: Option<u16>,
    /// Optional screen height override in pixels (`1..=8192`).
    #[serde(default)]
    pub height: Option<u16>,
    /// Optional modular display unit index (`0..N` for modular models, `65535` for fixed display).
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
    /// Overwrite `dest` if it already exists (default `false`).
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzCopyParams {
    /// Absolute path to the source .vdz file (read-only).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Absolute path for the new .vdz file.
    pub dest: PathBuf,
    /// Project name in the copy (as seen by Vijeo). Defaults to the stem of `dest`.
    #[serde(default)]
    pub name: Option<String>,
    /// Overwrite `dest` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzRenameParams {
    /// Absolute path to the .vdz file.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// New file path (same or another directory). If omitted, only renames the project.
    #[serde(default)]
    pub dest: Option<PathBuf>,
    /// New project name. Defaults to the new file stem when `dest` is provided.
    #[serde(default)]
    pub name: Option<String>,
    /// Overwrite `dest` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzDeleteParams {
    /// Absolute path to the .vdz file to move to the Recycle Bin.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectSaveParams {
    pub project: u32,
    /// Save As destination (absolute .vdz path). If omitted, saves to the current path.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Overwrite `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectCloseParams {
    pub project: u32,
    /// Close even if there are unsaved changes (they will be lost).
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
    /// Absolute directory where <project>.vxml and the <project> images folder are written (created if missing).
    pub dir: PathBuf,
    /// Overwrite the .vxml file and images if they already exist.
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzVariableListParams {
    /// Absolute path to the .vdz file (offline). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP. Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// With `project`, if `true`, forces saving the working copy in Vijeo before reading (default `false`, faster).
    #[serde(default)]
    pub sync_from_ui: Option<bool>,
    /// Only this target (defaults to all).
    #[serde(default)]
    pub target: Option<String>,
    /// Text to search in variable name or description (case-insensitive).
    #[serde(default)]
    pub text: Option<String>,
    /// `Internal` or `External`.
    #[serde(default)]
    pub source: Option<String>,
    /// Variable folder (`MyController.Energy`); includes subfolders.
    #[serde(default)]
    pub folder: Option<String>,
    /// Data type (`BOOL`, `INT`, `REAL`, `STRING`, etc.; case-insensitive).
    #[serde(default)]
    pub data_type: Option<String>,
    /// Filter by alarm presence (`true` only with alarm, `false` only without alarm).
    #[serde(default)]
    pub has_alarm: Option<bool>,
    /// Include members of structured variables (`Instance.Member`).
    #[serde(default)]
    pub include_elements: bool,
    /// Include system variables (`_...`).
    #[serde(default)]
    pub include_system: bool,
    /// Maximum number of variables to return (pagination).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Starting offset (pagination, default 0).
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectRenameParams {
    pub project: u32,
    /// New name: ASCII, without \ / : * ? " < > | # , ; . (does not rename the .vdz file).
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetRenameParams {
    pub project: u32,
    /// Current name (case-insensitive).
    pub target: String,
    /// New name: ASCII, without \ / : * ? " < > | # , ; .
    pub new_name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzTargetSourceParams {
    /// Absolute path to the `.vdz` file (offline). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP. Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// With `project`, if `true`, forces saving the working copy in Vijeo before reading (default `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    /// Only this target (defaults to all).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzActionListParams {
    /// Absolute path to the `.vdz` file (offline). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP. Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// With `project`, if `true`, forces saving the working copy in Vijeo before reading (default `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    /// Only this target (defaults to all).
    #[serde(default)]
    pub target: Option<String>,
    /// Maximum number of actions to return (pagination).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Starting offset (pagination, default 0).
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzPanelObjectsParams {
    /// Absolute path to the `.vdz` file (offline). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP (reads directly from `.SwxCF`, without clipboard). Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// With `project`, if `true`, forces saving the working copy in Vijeo before reading (default `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Panel group: `base`, `master`, or `popup` (optional).
    #[serde(default)]
    pub group: Option<String>,
    /// Panel (`BP:\Folder\Panel`, `Folder\Panel`, `Window\Panel`, or unique name).
    #[serde(alias = "panel_name")]
    pub panel: String,
    /// Filter by object type (`Switch`, `Text`, `DataDisplay`, `Group`, etc.; case-insensitive).
    #[serde(default)]
    pub kind: Option<String>,
    /// Filter by text in name, path, strings, or variables (case-insensitive).
    #[serde(default)]
    pub text: Option<String>,
    /// Maximum number of top-level objects to return (pagination).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Starting offset (pagination, default 0).
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzValidateParams {
    /// Absolute path to the .vdz file (offline). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP. Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// With `project`, if `true`, saves the working copy before validating (default `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    /// Only this target (defaults to all).
    #[serde(default)]
    pub target: Option<String>,
    /// Report unused variables (default `true`).
    #[serde(default = "default_true")]
    pub include_unused: bool,
    /// Compile/check scripts with `script_lint` (default `true`).
    #[serde(default = "default_true")]
    pub include_scripts: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OfflineValidateParams {
    /// Absolute path to the `.vdz` file to validate offline.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Only this target (defaults to all).
    #[serde(default)]
    pub target: Option<String>,
    /// Include the full raw Feedback Zone-style `output` (default `true`).
    #[serde(default)]
    pub include_output: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ValidateDiffParams {
    /// Absolute path to the original `.vdz` file (before changes).
    pub before_path: PathBuf,
    /// Absolute path to the modified `.vdz` file (after changes).
    pub after_path: PathBuf,
    /// Only this target (defaults to all).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DiagnoseParams {
    /// Absolute path to the `.vdz` file to diagnose offline.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Only this target (defaults to all).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UnusedAuditParams {
    /// Absolute path to the `.vdz` file to audit offline.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Only this target (defaults to all).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetMigrateCheckParams {
    /// Absolute path to the `.vdz` file.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Name of the target to migrate.
    pub target: String,
    /// New destination HMI model (e.g. `Model_HMIGTO6310`, `Model_HMISTO531_532`).
    pub new_model: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VariableTypeImpactParams {
    /// Absolute path to the `.vdz` file.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Full variable name (e.g. `Folder.Var`).
    pub variable: String,
    /// New data type (`BOOL`, `INT`, `UINT`, `DINT`, `UDINT`, `REAL`, `STRING`).
    pub new_type: String,
    /// Only this target (defaults to all).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VariableRenamePreviewParams {
    /// Absolute path to the `.vdz` file.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Current variable name.
    pub old_name: String,
    /// Proposed new variable name.
    pub new_name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BuildParams {
    /// Open project. Specify either `project` or `path`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Absolute path to a .vdz file: builds a separate copy and discards it.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Include the full raw `output` log. Omitted by default when `messages` parses cleanly (saves tokens).
    #[serde(default)]
    pub include_output: Option<bool>,
    /// If `true` with `path`, runs the offline validator first (<100 ms) and returns its errors without launching Vijeo-Frame if errors are found.
    #[serde(default)]
    pub preflight: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetBuildParams {
    /// Open project. Specify either `project` or `path`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Absolute path to a .vdz file. Specify either `project` or `path`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Target name (case-insensitive).
    pub target: String,
    /// Include the full raw `output` log. Omitted by default when `messages` parses cleanly.
    #[serde(default)]
    pub include_output: Option<bool>,
    /// If `true` with `path`, runs the offline validator first (<100 ms) and returns its errors without launching Vijeo-Frame if errors are found.
    #[serde(default)]
    pub preflight: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetConfigParams {
    /// Open project. Specify either `project` or `path`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Absolute path to a .vdz file (offline). Specify either `project` or `path`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Only this target (defaults to all).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TargetConfigSetParams {
    /// Absolute path to the .vdz file (offline; cannot be open with project_open).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Save to another .vdz file (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Overwrite `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Compute changes only, without writing anything.
    #[serde(default)]
    pub dry_run: bool,
    /// If `true`, validates offline before and after writing and returns `validation_diff`.
    #[serde(default)]
    pub validate: Option<bool>,
    /// Target to modify (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    #[serde(flatten)]
    pub changes: ExtendedTargetConfigChanges,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ScriptLintParams {
    /// Open project. Specify either `project` or `path`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Absolute path to a .vdz file (offline). Specify either `project` or `path`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Only this target (defaults to all). Required with `script` if there are multiple targets.
    #[serde(default)]
    pub target: Option<String>,
    /// Check this code snippet instead of the project's scripts.
    #[serde(default)]
    pub script: Option<String>,
    /// Also include clean scripts (without issues) in the list.
    #[serde(default)]
    pub include_clean: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GotoParams {
    pub project: u32,
    pub target: String,
    /// Optional panel group (`Base Panels`, `Master Panels`, `Popup Windows`, or aliases `base`, `master`/`model`/`template`, `popup`).
    #[serde(default)]
    pub group: Option<String>,
    /// Panel (base, popup, or master/model): path (`BP:\Folder\Panel`, `Window\Panel`, `MP:\Panel`, `PW:\Window\Panel`), unique name, single-panel popup window name, or PanelID (`P10001` / `10001`).
    #[serde(alias = "panel_name")]
    pub panel: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelCreateParams {
    /// Absolute path to the `.vdz` file (offline mode). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP (online Vijeo-Frame mode). Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Target (required with `project`; optional with `path` if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// `base` (default: empty base panel), `popup` (new popup window with its empty inner `Panel1`), or `master` (empty master panel, offline `path` mode).
    #[serde(default)]
    pub kind: PanelKind,
    /// Name of the new panel or window (required with `path`; optional with `project`).
    #[serde(default, alias = "panel_name")]
    pub name: Option<String>,
    /// With `path`: base or master panel folder where the panel will be created (optional).
    #[serde(default)]
    pub folder: Option<String>,
    /// With `path`: save to another `.vdz` file (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// With `path`: overwrite `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// With `path`: check only without writing.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelRenameParams {
    /// Absolute path to the `.vdz` file (offline mode). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP (online Vijeo-Frame mode). Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Target (required with `project`; optional with `path` if there is only one).
    #[serde(default)]
    pub target: Option<String>,
    /// `base` (default) or `popup`. With `popup` (both online with `project` and offline with `path`),
    /// renames the popup window itself when `panel` has no `\`/`/` separator (including multi-panel,
    /// 0-panel, or unnamed/corrupt windows); pass `Window\Panel` to rename an inner popup panel.
    #[serde(default)]
    pub kind: PanelKind,
    /// With `path`: group (`Base Panels`, `Master Panels`, or `Popup Windows`, optional).
    #[serde(default)]
    pub group: Option<String>,
    /// Base panel (`BP:\Folder\Panel`, `Folder\Panel`, or unique name), inner popup panel (`Window\Panel`),
    /// or popup window (by display name, `W<window_number>` / `<window_number>`, `UniqueNameK`, or `""` for a unique unnamed window).
    #[serde(alias = "panel_name")]
    pub panel: String,
    /// New name: starts with a letter, followed by letters, digits, or `_` (Vijeo naming convention).
    pub new_name: String,
    /// With `path`: save to another `.vdz` file (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// With `path`: overwrite `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// With `path`: check only without writing.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelDeleteParams {
    /// Absolute path to the `.vdz` file (offline mode). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP (online Vijeo-Frame mode). Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Target (required with `project`; optional with `path` if there is only one).
    #[serde(default)]
    pub target: Option<String>,
    /// With `project`: `base` (default) or `popup` (popup window along with its panels).
    #[serde(default)]
    pub kind: PanelKind,
    /// With `path`: group (`Base Panels`, `Master Panels`, or `Popup Windows`, optional).
    #[serde(default)]
    pub group: Option<String>,
    /// Panel or popup window (same format as `panel_rename`).
    #[serde(alias = "panel_name")]
    pub panel: String,
    /// Delete even if actions or other references point to the screen (dangling references are returned).
    #[serde(default)]
    pub force: bool,
    /// With `path`: save to another `.vdz` file (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// With `path`: overwrite `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// With `path`: check only without writing.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelEditParams {
    /// Absolute path to the `.vdz` file (direct offline mode on `.SwxCF`). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP (online mode via Vijeo clipboard). Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Target (required with `project`; optional with `path` if there is only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Optional panel group (`Base Panels`, `Master Panels`, `Popup Windows`, or aliases `base`, `master`/`model`/`template`, `popup`). Supported in both offline (`path`) and online (`project`) modes.
    #[serde(default)]
    pub group: Option<String>,
    /// Panel (`BP:\Folder\Panel`, `Folder\Panel`, `Window\Panel`, `MP:\Panel`, `PW:\Window\Panel`, unique name, or PanelID like `P10001`).
    #[serde(alias = "panel_name")]
    pub panel: String,
    /// Edit operations, applied in order.
    #[serde(alias = "ops", alias = "edits")]
    pub operations: Vec<PanelEditOp>,
    /// With `path`: save to another `.vdz` file (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// With `path`: overwrite `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Check only without writing.
    #[serde(default)]
    pub dry_run: bool,
    /// With `project`: skips the immediate `Ctrl+S` in Vijeo so chained edits run without save pauses.
    #[serde(default)]
    pub defer_save: bool,
    /// If `false`, omits the full list of panel objects from the response to save tokens.
    #[serde(default = "default_true")]
    pub return_objects: bool,
    /// With `path`: if `true`, validates offline before and after writing and returns `validation_diff`.
    #[serde(default)]
    pub validate: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PanelInsertParams {
    /// Absolute path to the `.vdz` file (direct offline mode on `.SwxCF`). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP (online mode via Vijeo clipboard; required for `toolchest`). Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Target (required with `project`; optional with `path` if there is only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Optional panel group (`Base Panels`, `Master Panels`, `Popup Windows`, or aliases `base`, `master`/`model`/`template`, `popup`). Supported in both offline (`path`) and online (`project`) modes.
    #[serde(default)]
    pub group: Option<String>,
    /// Destination panel (`BP:\Folder\Panel`, `Folder\Panel`, `Window\Panel`, `MP:\Panel`, `PW:\Window\Panel`, unique name, or PanelID like `P10001`).
    #[serde(alias = "panel_name")]
    pub panel: String,
    /// Objects to insert (`create`, `from_panel` + `object`, offline `image_path`, offline `from_vdz` + `from_panel`, offline `toolchest_part`, or with `project`, `toolchest`).
    pub items: Vec<PanelInsertItem>,
    /// With `path`: save to another `.vdz` file (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// With `path`: overwrite `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// With `path`: check only without writing.
    #[serde(default)]
    pub dry_run: bool,
    /// With `project`: skips the immediate `Ctrl+S` in Vijeo so chained insertions run without save pauses.
    #[serde(default)]
    pub defer_save: bool,
    /// If `false`, omits the full list of panel objects from the response to save tokens.
    #[serde(default = "default_true")]
    pub return_objects: bool,
    /// With `path`: if `true`, validates offline before and after writing and returns `validation_diff`.
    #[serde(default)]
    pub validate: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VariablesImportParams {
    /// Absolute path to the `.vdz` file (direct offline mode in `TagDatabase`). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP (online mode via UI `Import Variables`). Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Absolute path to a Vijeo variables CSV file.
    #[serde(default)]
    pub csv: Option<PathBuf>,
    /// With `path`: plain-text CSV content (alternative to `csv` and `variables`).
    #[serde(default)]
    pub csv_text: Option<String>,
    /// Structured variables (alternative to `csv` and `csv_text`).
    #[serde(default)]
    pub variables: Option<Vec<VariableSpec>>,
    /// Language for alarm messages (used with `variables`).
    #[serde(default)]
    pub language: Option<String>,
    /// Overwrite variables that already exist.
    #[serde(default)]
    pub replace_existing: bool,
    /// With `path`: save to another `.vdz` file (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// With `path`: overwrite `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// With `path`: check only without writing.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct XmlValidateParams {
    /// Absolute path to the XML file (.vxml from project_export_xml or another public.xsd-formatted file). Read-only.
    pub path: PathBuf,
    /// Maximum number of errors in `issues` (default 50; `summary` groups all of them).
    #[serde(default)]
    pub max_issues: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VariableLookupParams {
    /// Open project. Specify either `project` or `path`.
    #[serde(default)]
    pub project: Option<u32>,
    /// Absolute path to a .vdz file (offline). Specify either `project` or `path`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Target (required with `project`; optional with `path` if there is only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Full variable name (e.g. MyController.Alarms.xAlarmEStop_1).
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzPanelListParams {
    /// Absolute path to the .vdz file (offline). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP. Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// With `project`, if `true`, forces saving the working copy in Vijeo before reading (default `false`).
    #[serde(default)]
    pub sync_from_ui: Option<bool>,
    /// Only this target (defaults to all).
    #[serde(default)]
    pub target: Option<String>,
    /// Only one group: `base`, `master`, or `popup`.
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzCrossReferencesParams {
    /// Absolute path to the .vdz file (offline). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP. Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// With `project`, if `true`, forces saving the working copy in Vijeo before reading (default `false`).
    #[serde(default)]
    pub sync_from_ui: Option<bool>,
    /// Only this target (defaults to all).
    #[serde(default)]
    pub target: Option<String>,
    /// Only variables whose name contains this text (case-insensitive).
    #[serde(default)]
    pub variable: Option<String>,
    /// Include system variables (`_...`).
    #[serde(default)]
    pub include_system: bool,
    /// Return only `unused` (omits `references` and `broken`).
    #[serde(default)]
    pub only_unused: bool,
    /// Return only `broken` (omits `references` and `unused`).
    #[serde(default)]
    pub only_broken: bool,
    /// Maximum number of items to return (pagination).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Starting offset (pagination, default 0).
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzPanelRenderParams {
    /// Absolute path to the `.vdz` or `.SwxCF` file (offline). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP. Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// With `project`, if `true`, forces saving the working copy in Vijeo before rendering (default `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    #[serde(flatten)]
    pub options: vijeo_core::PanelRenderOptions,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzDiffParams {
    /// Absolute path to the first `.vdz` or `.SwxCF` file (base / before).
    pub path_a: PathBuf,
    /// Absolute path to the second `.vdz` or `.SwxCF` file (compared / after).
    pub path_b: PathBuf,
    /// Filter by a specific target (optional).
    #[serde(default)]
    pub target: Option<String>,
    /// Compare graphical objects inside each screen (default `true`).
    #[serde(default = "default_true")]
    pub include_objects: bool,
    /// Compare extracted actions and scripts (default `true`).
    #[serde(default = "default_true")]
    pub include_scripts: bool,
    /// If `true`, disables `include_objects` and `include_scripts` for a fast high-level diff.
    #[serde(default)]
    pub summary_only: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzDocExportParams {
    /// Absolute path to the `.vdz` or `.SwxCF` file (offline). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP. Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// With `project`, if `true`, forces saving the working copy in Vijeo before exporting (default `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    #[serde(flatten)]
    pub options: vijeo_core::VdzDocExportOptions,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzSubsystemsParams {
    /// Absolute path to the `.vdz` or `.SwxCF` file (offline). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP. Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// With `project`, if `true`, forces saving the working copy in Vijeo before reading (default `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Section to read: `all` (default), `security`, `recipes`, `data_logging`, or `alarms`.
    #[serde(default)]
    pub section: vijeo_core::SubsystemSection,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VdzLanguageListParams {
    /// Absolute path to the `.vdz` or `.SwxCF` file (offline). Specify either `path` or `project`.
    #[serde(default, alias = "vdz_path", alias = "file")]
    pub path: Option<PathBuf>,
    /// Open project in the MCP. Specify either `path` or `project`.
    #[serde(default)]
    pub project: Option<u32>,
    /// With `project`, if `true`, forces saving the working copy in Vijeo before reading (default `false`).
    #[serde(default)]
    pub sync_from_ui: bool,
    /// Target name (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// If `true`, exports all translation rows (`string_id` → `{language: text}`) sorted by ID.
    #[serde(default)]
    pub include_translations: bool,
    /// Maximum number of translation rows to return when `include_translations: true` (pagination).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Starting offset for translation rows when `include_translations: true` (default 0).
    #[serde(default)]
    pub offset: Option<usize>,
}
