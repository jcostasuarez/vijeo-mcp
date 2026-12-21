use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use super::{
    default_true, AddIngredientSpec, BatchResourceEdit, DataFilesSpec, DriverEditOp, ExtendedTargetConfigChanges,
    FunctionKeysSpec, IngredientChanges, IngredientSelector, NativeActionOp, PanelEditOp, PanelInsertItem, PanelKind,
    PeripheralsSpec, PlcDialogTableOp, RecipeGroupChanges, RecipeManagerChanges, ResourceLibrarySummary, ScanGroupOp,
    ScanRateMode, TextReplace, ValidationReport, VariableEdit,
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

/// Layout issue detected while rendering a panel to SVG.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LayoutIssue {
    /// `"out_of_bounds"` or `"overlap"`.
    pub kind: String,
    pub object: String,
    pub detail: String,
}

/// Offline SVG rendering options for a panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PanelRenderOptions {
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Panel group: `base`, `master`, or `popup` (optional).
    #[serde(default)]
    pub group: Option<String>,
    /// Panel (`BP:\Folder\Panel`, `Folder\Panel`, `Window\Panel`, or unique name).
    pub panel: String,
    /// Explicit width in pixels (defaults to the target/catalog resolution).
    #[serde(default)]
    pub width: Option<u32>,
    /// Explicit height in pixels (defaults to the target/catalog resolution).
    #[serde(default)]
    pub height: Option<u32>,
    /// Show text labels on buttons/lamps (defaults to `true`).
    #[serde(default = "default_true")]
    pub show_labels: bool,
    /// Show variable names on bound objects (defaults to `true`).
    #[serde(default = "default_true")]
    pub show_variables: bool,
    /// Draw a 20/100 px grid (defaults to `false`).
    #[serde(default)]
    pub show_grid: bool,
    /// Highlight out-of-bounds or overlapping objects (defaults to `true`).
    #[serde(default = "default_true")]
    pub highlight_issues: bool,
    /// Absolute `.svg` path to save the output (optional).
    #[serde(default)]
    pub save_svg: Option<PathBuf>,
    /// Absolute `.png` path to save the rasterized render (optional).
    #[serde(default)]
    pub save_png: Option<PathBuf>,
    /// Replace `save_svg` / `save_png` if they already exist.
    #[serde(default)]
    pub overwrite: bool,
    /// Include the SVG string in the JSON response (defaults to `false` if `save_svg`, `save_png`, or `include_image: true` is set; `true` otherwise).
    #[serde(default)]
    pub include_svg: Option<bool>,
    /// Include a visual PNG preview as an `image/png` block in the MCP response (defaults to `false`).
    #[serde(default)]
    pub include_image: bool,
}

/// Result of `vdz_panel_render`.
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
    /// Base64-encoded PNG for the MCP `ContentBlock::image` block (not serialized in the text JSON).
    #[serde(skip)]
    pub png_base64: Option<String>,
    pub layout_issues: Vec<LayoutIssue>,
}

// ---------------------------------------------------------------- vdz_diff

/// Semantic comparison options between two `.vdz` / `.SwxCF` files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzDiffOptions {
    /// Filter by a specific target (optional).
    #[serde(default)]
    pub target: Option<String>,
    /// Compare graphical objects inside each screen (defaults to `true`).
    #[serde(default = "default_true")]
    pub include_objects: bool,
    /// Compare extracted actions and scripts (defaults to `true`).
    #[serde(default = "default_true")]
    pub include_scripts: bool,
}

impl Default for VdzDiffOptions {
    fn default() -> Self {
        Self { target: None, include_objects: true, include_scripts: true }
    }
}

/// Summary counters for `vdz_diff`.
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

/// Semantic diff report between two `.vdz` / `.SwxCF` files.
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

/// Offline Markdown documentation export options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzDocExportOptions {
    /// Filter by a specific target (optional).
    #[serde(default)]
    pub target: Option<String>,
    /// Include system variables (`_…`, defaults to `false`).
    #[serde(default)]
    pub include_system_vars: bool,
    /// Include action script blocks (defaults to `true`).
    #[serde(default = "default_true")]
    pub include_scripts: bool,
    /// Include cross-reference and unused-variable summary (defaults to `true`).
    #[serde(default = "default_true")]
    pub include_xrefs: bool,
    /// Absolute `.md` path to save the documentation (optional).
    #[serde(default)]
    pub save_to: Option<PathBuf>,
    /// Replace `save_to` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Include the full Markdown in the JSON response (defaults to `false` if `save_to` is set, `true` otherwise).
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

/// Result of `vdz_doc_export`.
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

/// Trigger specification for global or panel actions (`vdz_action_edit`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActionTriggerSpec {
    /// Periodic trigger (on a panel, equivalent to `While Open`).
    Periodic {
        /// Period in seconds (> 0).
        frequency: f32,
        /// `"Monitored"`, `"Normal"` (default), or `"Low"`.
        #[serde(default)]
        scheduling: Option<String>,
    },
    /// Alias for panel `While Open` actions.
    WhileOpen {
        /// Period in seconds (> 0).
        frequency: f32,
        /// `"Monitored"`, `"Normal"` (default), or `"Low"`.
        #[serde(default)]
        scheduling: Option<String>,
    },
    /// Scheduled trigger (`Daily` or `Weekly`).
    Scheduled {
        /// `"Daily"` (default) or `"Weekly"`.
        #[serde(default)]
        schedule_kind: Option<String>,
        hour: u16,
        minute: u16,
        #[serde(default)]
        repeat_minutes: u16,
        /// Days bitmask (bit 0 = Sunday … bit 6 = Saturday).
        #[serde(default)]
        days_mask: u8,
    },
    /// Conditional trigger on a variable (`WhenTrue`, `WhenFalse`, `OnDataChange`).
    Conditional {
        variable: String,
        condition: String,
    },
    /// Event trigger (`OnStartup`, `OnShutdown`, `OnLowSpace`, `WhenTouch`, `OnOpen`, `OnClose`).
    Event {
        event: String,
    },
    /// Variable alarm trigger (`Active`, `Acknowledged`, `ReturnNormal`, `StateChange`).
    VariableAlarm {
        variable: String,
        condition: String,
    },
    /// Alarm group trigger (`OverZero`, `ReturnZero`).
    AlarmGroup {
        /// Numeric group ID (if omitted, resolved via `group_name` in `TagDb`).
        #[serde(default)]
        group_id: Option<u32>,
        group_name: String,
        condition: String,
    },
}

/// Offline CRUD operation on global or panel actions (`vdz_action_edit`).
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ActionEditOp {
    /// Adds a global action to the target.
    AddGlobal {
        trigger: ActionTriggerSpec,
        #[serde(default)]
        interlock: Option<String>,
        #[serde(default)]
        description: Option<String>,
        operations: Vec<NativeActionOp>,
    },
    /// Updates an existing global action by 1-based index (`ActionInfo::index`).
    UpdateGlobal {
        index: u32,
        #[serde(default)]
        trigger: Option<ActionTriggerSpec>,
        /// String sets interlock, `null` clears it, omitted leaves it unchanged.
        #[serde(default, deserialize_with = "deserialize_double_option")]
        interlock: Option<Option<String>>,
        /// String sets description, `null` clears it, omitted leaves it unchanged.
        #[serde(default, deserialize_with = "deserialize_double_option")]
        description: Option<Option<String>>,
        #[serde(default)]
        operations: Option<Vec<NativeActionOp>>,
    },
    /// Deletes an existing global action by 1-based index.
    DeleteGlobal {
        index: u32,
    },
    /// Adds a panel action (base, master, or popup window).
    AddPanelAction {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        trigger: ActionTriggerSpec,
        #[serde(default)]
        interlock: Option<String>,
        #[serde(default)]
        description: Option<String>,
        operations: Vec<NativeActionOp>,
    },
    /// Updates an existing panel action by 1-based index.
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
        operations: Option<Vec<NativeActionOp>>,
    },
    /// Deletes an existing panel action by 1-based index.
    DeletePanelAction {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        index: u32,
    },
}

/// Request for `vdz_action_edit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzActionEditRequest {
    /// Absolute path of the `.vdz` (offline).
    pub path: PathBuf,
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Ordered list of CRUD operations on global or panel actions.
    pub operations: Vec<ActionEditOp>,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and compile scripts only, without writing the file.
    #[serde(default)]
    pub dry_run: bool,
    /// If `true`, validates offline before and after writing and returns `validation_diff`.
    #[serde(default)]
    pub validate: Option<bool>,
}

/// Result of `vdz_action_edit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzActionEditResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub global_count: usize,
    /// Offline diagnostic delta (`before` vs `after`) when `validate: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_diff: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- vdz_subsystems & vdz_security_user_edit

/// Subsystem section to read with `vdz_subsystems`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubsystemSection {
    #[default]
    All,
    Security,
    Recipes,
    DataLogging,
    Alarms,
    Resources,
}

/// Sentinel value in `SecurityManagerStream` meaning "Display Login Panel" (`0xFFDE`).
pub const SECURITY_PANEL_LOGIN: u32 = 0xFFDE;

/// Target-level security configuration decoded from `SecurityManagerStream`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SecurityConfig {
    pub target_security_enabled: bool,
    /// `"group"` (`0`) or `"level"` (`1`).
    pub mode: String,
    pub inactivity_timeout_enabled: bool,
    pub inactivity_timeout_minutes: u16,
    /// Action on logout from a secured panel: `"login_panel"` or `"panel"`.
    pub secured_panel_action: String,
    /// Base panel ID shown on logout from a secured panel (when `secured_panel_action == "panel"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secured_panel_id: Option<u32>,
    /// Action on logout from an unsecured panel: `"login_panel"`, `"no_change"`, or `"panel"`.
    pub unsecured_panel_action: String,
    /// Base panel ID shown on logout from an unsecured panel (when `unsecured_panel_action == "panel"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsecured_panel_id: Option<u32>,
    /// Action when touching a secured object: `"login_panel"`, `"no_change"`, or `"panel"`.
    pub secured_object_action: String,
    /// Base panel ID shown when touching a secured object (when `secured_object_action == "panel"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secured_object_panel_id: Option<u32>,
}

/// Security and user report for a target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SecurityReport {
    pub enabled: bool,
    pub key_encrypted: String,
    pub groups: Vec<SecurityGroup>,
    pub users: Vec<SecurityUser>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<SecurityConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password_policy: Option<PasswordPolicy>,
}

/// Security group of a target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SecurityGroup {
    pub name: String,
    pub level: u16,
    pub raw_flags: [u8; 8],
}

/// Security user of the project/target.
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

/// Security password policy.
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

/// Recipes and recipe groups report for a target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RecipesReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_to: Option<String>,
    pub groups: Vec<RecipeGroup>,
    pub controls: Vec<RecipeControl>,
}

/// Recipe control registered in the manager.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RecipeControl {
    pub name: String,
    pub is_parison: bool,
    pub control_index: u32,
}

/// Recipe group of a target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RecipeGroup {
    pub stream_name: String,
    pub id: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub is_parison: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_rights: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe_control_id: Option<i16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<u32>,
    pub ingredients: Vec<RecipeIngredient>,
    pub recipes: Vec<Recipe>,
}

/// Ingredient in a recipe group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RecipeIngredient {
    pub index: usize,
    pub label_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variable_id_str: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variable: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_index: Option<u32>,
}

/// Individual recipe within a recipe group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Recipe {
    pub id: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_rights: Option<u32>,
    pub values: Vec<String>,
}

/// Data Logging report for a target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DataLoggingReport {
    pub flush_time: String,
    pub start_of_day: String,
    pub groups: Vec<DataLogGroup>,
}

/// Individual data logging group.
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
    /// `"DRAM"`, `"SRAM"`, or `"SRAMANDFILE"`.
    pub storage_type: String,
    pub ram_records: u16,
    /// `"Days"` or `"Records"`.
    pub file_limit: String,
    pub num_days: u16,
    pub num_files_to_keep: u16,
}

/// Decoded target-level security flags (`SecurityManagerStream` `header_flags[21..25]` + `tail[0]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SecurityTargetFlagsInfo {
    /// Display behavior of secured objects: `"normal"`, `"lock_icon"`, `"gray_out"`, or `"invisible"`.
    pub secured_object_display: String,
    /// Target-level WebGate security enabled.
    pub webgate_security: bool,
    /// Target-level Data Manager security: `"deny_access"`, `"use_security"`, or `"anonymous"`.
    pub data_manager_security: String,
    /// Target-level Download security enabled.
    pub download_security: bool,
    /// USB Media Install security flag.
    pub usb_media_install: bool,
}

/// Alarm group configuration decoded from `Alarms/AlarmUnitManager`, `Alarms/AlarmUnits`, `TagDatabase`, and `LangManagerData`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AlarmGroupInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tagdb_id: Option<u32>,
    pub name_id: u32,
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_lang_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_records: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_records: Option<u16>,
    /// `"MandatoryACK"` or `"OptionalACK"`.
    pub alarm_behavior: String,
    pub save_to_file: bool,
    pub data_location: String,
    pub save_to_subfolder: bool,
    pub auto_increment: bool,
    pub batch_printing: bool,
    /// `"None"`, `"ReadOnly"`, or `"Read/Write"`.
    pub alarm_data_sharing: String,
    pub alarm_dynamic_enabled: bool,
    pub alarm_max_dynamic_record_sram: u32,
    /// `"OnActiveState"` or `"OnEveryState"`.
    pub alarm_update_dynamic_text: String,
    pub order: u32,
    pub variable_count: usize,
}

/// Operation for `vdz_alarm_group_edit` and `VdzBatchStep::AlarmGroupEdit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlarmGroupOp {
    Add,
    Edit,
    Delete,
}

/// Shared alarm group edit payload (flattened into `VdzAlarmGroupEditRequest` and boxed in `VdzBatchStep::AlarmGroupEdit`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct AlarmGroupEditSpec {
    /// Operation: `"add"`, `"edit"`, or `"delete"`.
    pub op: AlarmGroupOp,
    /// Alarm group name to create, edit, or delete.
    pub name: String,
    /// New alarm group name (`op: "edit"`).
    #[serde(default)]
    pub new_name: Option<String>,
    /// Localized alarm group label (`description`).
    #[serde(default)]
    pub description: Option<String>,
    /// History buffer record count (`1..=10000`; `null` disables history; omitted leaves unchanged).
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub history_records: Option<Option<u16>>,
    /// Log buffer record count (`1..=10000`; `null` disables log; omitted leaves unchanged).
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub log_records: Option<Option<u16>>,
    /// Alarm acknowledgment behavior: `"MandatoryACK"` / `"mandatory_ack"` or `"OptionalACK"` / `"optional_ack"`.
    #[serde(default)]
    pub alarm_behavior: Option<String>,
    /// Enable saving alarms to file.
    #[serde(default)]
    pub save_to_file: Option<bool>,
    /// Save destination folder string (`SaveTo` / `data_location`).
    #[serde(default)]
    pub data_location: Option<String>,
    /// Save alarm files into a date subfolder.
    #[serde(default)]
    pub save_to_subfolder: Option<bool>,
    /// Auto-increment alarm save file numbers.
    #[serde(default)]
    pub auto_increment: Option<bool>,
    /// Alarm data sharing: `"None"`, `"ReadOnly"`, or `"Read/Write"`.
    #[serde(default)]
    pub alarm_data_sharing: Option<String>,
    /// Enable dynamic alarm records in SRAM.
    #[serde(default)]
    pub alarm_dynamic_enabled: Option<bool>,
    /// Dynamic alarm text update mode: `"OnActiveState"` or `"OnEveryState"`.
    #[serde(default)]
    pub alarm_update_dynamic_text: Option<String>,
    /// With `op: "delete"`, unbind variables referencing this group instead of refusing.
    #[serde(default)]
    pub force: bool,
}

/// Request for `vdz_alarm_group_edit`: creates, edits, or deletes an alarm group offline in a `.vdz`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzAlarmGroupEditRequest {
    /// Absolute path of the `.vdz` (offline).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target name (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    #[serde(flatten)]
    pub spec: AlarmGroupEditSpec,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and preview changes only, without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_alarm_group_edit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzAlarmGroupEditResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub op: AlarmGroupOp,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alarm_group: Option<AlarmGroupInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unbound_variables: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Result of `vdz_subsystems`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VdzSubsystemsResult {
    pub target: String,
    pub section: SubsystemSection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_target_flags: Option<SecurityTargetFlagsInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipes: Option<RecipesReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_logging: Option<DataLoggingReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alarms: Option<Vec<AlarmGroupInfo>>,
    /// Target SRAM backup across Runtime restarts. Absent when unknown or outside the requested section.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_alarm_group: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<ResourceLibrarySummary>,
}

/// Security user, group, config, and password policy operation in `vdz_security_user_edit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SecurityUserEditOp {
    /// Adds a new user.
    Add {
        name: String,
        #[serde(default)]
        password: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        group: Option<String>,
    },
    /// Updates password, description, and/or group of an existing user.
    Set {
        name: String,
        #[serde(default)]
        password: Option<String>,
        #[serde(default)]
        description: Option<String>,
        /// String assigns group, `null` removes group, omitted leaves it unchanged.
        #[serde(default, deserialize_with = "deserialize_double_option")]
        group: Option<Option<String>>,
    },
    /// Removes an existing user.
    Remove {
        name: String,
    },
    /// Adds a security group (initializing the target's security manager if missing) with optional privileges.
    AddGroup {
        name: String,
        /// Security level (`1..=65535`, default `1`).
        #[serde(default)]
        level: Option<u16>,
        /// Download privilege (`true` = Allowed [default], `false` = Denied).
        #[serde(default)]
        download_security: Option<bool>,
        /// Data Manager privilege: `"denied"` (default), `"read"`, `"read_write"`, or `"read_write_delete"`.
        #[serde(default)]
        data_manager_security: Option<String>,
        /// WebGate privilege: `"denied"`, `"read"` (default), or `"read_write"`.
        #[serde(default)]
        webgate_security: Option<String>,
        /// Authentication mode (project-level security only): `"pwd_only"` (default), `"fp_only"`, `"pwd_or_fp"`, or `"pwd_and_fp"`.
        #[serde(default)]
        authentication: Option<String>,
    },
    /// Edits an existing security group's name, level, and/or privileges.
    SetGroup {
        name: String,
        /// New group name (atomically updates all user assignments referencing the old name).
        #[serde(default)]
        new_name: Option<String>,
        /// Security level (`1..=65535`).
        #[serde(default)]
        level: Option<u16>,
        /// Download privilege (`true` = Allowed, `false` = Denied).
        #[serde(default)]
        download_security: Option<bool>,
        /// Data Manager privilege: `"denied"`, `"read"`, `"read_write"`, or `"read_write_delete"`.
        #[serde(default)]
        data_manager_security: Option<String>,
        /// WebGate privilege: `"denied"`, `"read"`, or `"read_write"`.
        #[serde(default)]
        webgate_security: Option<String>,
        /// Authentication mode (project-level security only): `"pwd_only"`, `"fp_only"`, `"pwd_or_fp"`, or `"pwd_and_fp"`.
        #[serde(default)]
        authentication: Option<String>,
    },
    /// Removes an existing security group (and clears user assignments to it).
    RemoveGroup {
        name: String,
    },
    /// Updates target-level security behavior (logout panels, inactivity timeout, target security enable, mode, and target-level security flags).
    SetConfig {
        #[serde(default)]
        target_security_enabled: Option<bool>,
        /// `"group"` or `"level"`.
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        inactivity_timeout_enabled: Option<bool>,
        #[serde(default)]
        inactivity_timeout_minutes: Option<u16>,
        /// Logout action from a secured panel: `"login_panel"` or `"panel"`.
        #[serde(default)]
        secured_panel_action: Option<String>,
        /// Base panel ID to display on logout from a secured panel (implies `secured_panel_action = "panel"`).
        #[serde(default)]
        secured_panel_id: Option<u32>,
        /// Logout action from an unsecured panel: `"login_panel"`, `"no_change"`, or `"panel"`.
        #[serde(default)]
        unsecured_panel_action: Option<String>,
        /// Base panel ID to display on logout from an unsecured panel (implies `unsecured_panel_action = "panel"`).
        #[serde(default)]
        unsecured_panel_id: Option<u32>,
        /// Action when touching a secured object: `"login_panel"`, `"no_change"`, or `"panel"`.
        #[serde(default)]
        secured_object_action: Option<String>,
        /// Base panel ID to display when touching a secured object (implies `secured_object_action = "panel"`).
        #[serde(default)]
        secured_object_panel_id: Option<u32>,
        /// Display mode for secured objects: `"normal"`, `"lock_icon"`, `"gray_out"`, or `"invisible"`.
        #[serde(default)]
        secured_object_display: Option<String>,
        /// Target-level WebGate security (`false` = SecurityDisabled, `true` = UseSecurity).
        #[serde(default)]
        webgate_security: Option<bool>,
        /// Target-level Data Manager security: `"deny_access"`, `"use_security"`, or `"anonymous"`.
        #[serde(default)]
        data_manager_security: Option<String>,
        /// Target-level Download security (`false` = SecurityDisabled, `true` = UseSecurity).
        #[serde(default)]
        download_security: Option<bool>,
    },
    /// Updates password policy rules (`0` disables an individual rule; positive values within Vijeo ranges enable it).
    SetPasswordPolicy {
        /// Days before password expires (`0` to disable, or `1..=3650`).
        #[serde(default)]
        expire_after_days: Option<u16>,
        /// Maximum failed login attempts (`0` to disable, or `1..=20`).
        #[serde(default)]
        max_attempts: Option<u32>,
        /// Minimum password length (`0` to disable password strength, or `3..=32`).
        #[serde(default)]
        min_length: Option<u32>,
        /// Number of previous passwords to disallow (`0` to disable, or `1..=10`).
        #[serde(default)]
        compare_previous: Option<u32>,
        /// Minimum uppercase characters (`0` to disable, or `1..=32`).
        #[serde(default)]
        min_uppercase: Option<u32>,
        /// Minimum lowercase characters (`0` to disable, or `1..=32`).
        #[serde(default)]
        min_lowercase: Option<u32>,
        /// Minimum digits or special characters (`0` to disable, or `1..=32`).
        #[serde(default)]
        min_digits_or_special: Option<u32>,
    },
}

/// Request for `vdz_security_user_edit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzSecurityUserEditRequest {
    /// Absolute path of the `.vdz` (offline).
    pub path: PathBuf,
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Ordered list of user operations (`add`, `set`, `remove`).
    pub operations: Vec<SecurityUserEditOp>,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and preview changes only, without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_security_user_edit`.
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

/// Ingredient specification when creating a recipe group offline (`RecipeEditOp::AddGroup`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RecipeIngredientSpec {
    /// Ingredient label in the target's language table.
    #[serde(alias = "name")]
    pub label: String,
    /// Target variable bound to the ingredient (required so Vijeo builds without `Error 4309`).
    #[serde(default)]
    pub variable: Option<String>,
}

/// Offline CRUD operation on recipes and recipe groups (`vdz_recipes_edit`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RecipeEditOp {
    /// Creates a new recipe group with its ingredients (initializing `RecipeGroups` if missing).
    AddGroup {
        name: String,
        #[serde(default)]
        label: Option<String>,
        ingredients: Vec<RecipeIngredientSpec>,
    },
    /// Deletes a recipe group cleanly (stream, manager entry, owned LangManager labels, empty auto-folder).
    DeleteGroup { group: String },
    /// Edits recipe group header settings (`name`, `label`, `id`, `send_mode`, `access_rights`, `group_type`, `recipe_control_id`, `data_location`).
    EditGroup {
        group: String,
        changes: Box<RecipeGroupChanges>,
    },
    /// Edits target-level `RecipeGroupManager` settings (`project_identifier`, `download_to`).
    EditManager { changes: RecipeManagerChanges },
    /// Adds (appends or inserts) an ingredient to an existing recipe group and extends every recipe row.
    AddIngredient {
        group: String,
        ingredient: Box<AddIngredientSpec>,
    },
    /// Removes an ingredient (by 0-based index or label) from a recipe group and drops its column from every recipe row.
    RemoveIngredient {
        group: String,
        ingredient: IngredientSelector,
    },
    /// Edits an existing ingredient's label, bound variable, data type, limits (`min`/`max`), or editability.
    EditIngredient {
        group: String,
        ingredient: IngredientSelector,
        changes: Box<IngredientChanges>,
    },
    /// Adds a recipe to an existing recipe group.
    AddRecipe {
        group: String,
        name: String,
        #[serde(default)]
        label: Option<String>,
        values: Vec<String>,
    },
    /// Updates label and/or values of an existing recipe.
    SetRecipe {
        group: String,
        name: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        values: Option<Vec<String>>,
    },
    /// Deletes a recipe from a group.
    DeleteRecipe { group: String, name: String },
    /// Renames a recipe group (and optionally updates its label).
    RenameGroup {
        group: String,
        new_name: String,
        #[serde(default)]
        label: Option<String>,
    },
}

/// Request for `vdz_recipes_edit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzRecipesEditRequest {
    /// Absolute path of the `.vdz` (offline).
    pub path: PathBuf,
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Ordered list of recipe operations (`add_recipe`, `set_recipe`, `delete_recipe`, `rename_group`).
    pub operations: Vec<RecipeEditOp>,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and preview changes only, without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_recipes_edit`.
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

/// Offline CRUD operation on data logging groups and schedule (`vdz_datalogging_edit`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DataLogEditOp {
    /// Creates a data logging group.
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
    /// Modifies properties and/or renames an existing data logging group.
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
    /// Deletes an existing data logging group.
    DeleteGroup { name: String },
    /// Updates the global schedule (`flush_time` / `start_of_day` in `HH:MM` format).
    SetSchedule {
        #[serde(default)]
        flush_time: Option<String>,
        #[serde(default)]
        start_of_day: Option<String>,
    },
}

/// Request for `vdz_datalogging_edit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzDataLoggingEditRequest {
    /// Absolute path of the `.vdz` (offline).
    pub path: PathBuf,
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Ordered list of data logging operations (`add_group`, `set_group`, `delete_group`, `set_schedule`).
    pub operations: Vec<DataLogEditOp>,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and preview changes only, without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_datalogging_edit`.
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

// ---------------------------------------------------------------- vdz_language_list & vdz_language_edit

/// One language in a target's `LangManagerData` text table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LanguageInfo {
    /// 0-based position in the table (`0` = primary language).
    pub index: usize,
    /// Internal language ID (value referenced by initial/active language header slots).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_id: Option<u32>,
    /// User language number (`UserLanguageID`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
    /// Locale code (`eSysLanguage`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<u32>,
    pub name: String,
    pub description: String,
    /// Summary of the language's default font (e.g. `"GP/GPFontModern8x13 8x13 Normal"`).
    pub default_font: String,
    pub entry_count: usize,
    pub is_initial: bool,
    pub is_active: bool,
}

/// One translation row: a `string_id` mapped to `{language_name_or_index: text}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TranslationRow {
    pub string_id: u32,
    pub texts: std::collections::BTreeMap<String, String>,
}

/// Result of `vdz_language_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzLanguageListResult {
    pub target: String,
    pub languages: Vec<LanguageInfo>,
    pub initial_language_index: usize,
    pub active_language_index: usize,
    pub total_string_ids: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translations: Option<Vec<TranslationRow>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translations_total: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translations_truncated: Option<bool>,
}

/// Offline language and batch-translation operation in `vdz_language_edit` and `vdz_batch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum LanguageEditOp {
    /// Adds a new language, cloning initial entries from `copy_from` (or language 0).
    Add {
        name: String,
        #[serde(default)]
        copy_from: Option<String>,
        /// Optional default font properties (`font`, `font_type`, `font_face`, `font_size`, `font_width`, `font_style`, `font_bold`, etc.).
        #[serde(default)]
        default_font: Option<std::collections::BTreeMap<String, String>>,
    },
    /// Removes a language (cannot remove the last remaining language).
    Remove {
        language: String,
    },
    /// Renames a language and optionally changes its description.
    Rename {
        language: String,
        new_name: String,
        #[serde(default)]
        description: Option<String>,
    },
    /// Sets the startup (initial) language by name (case-insensitive) or 0-based index.
    SetInitial {
        language: String,
    },
    /// Sets the active editing language by name (case-insensitive) or 0-based index.
    SetActive {
        language: String,
    },
    /// Updates a language's default font (`font`, `font_type`, `font_face`, `font_size`, `font_width`, `font_style`, `font_bold`, etc.).
    SetDefaultFont {
        language: String,
        properties: std::collections::BTreeMap<String, String>,
    },
    /// Batch-imports translations for existing string IDs across one or more languages.
    ImportTranslations {
        rows: Vec<TranslationRow>,
    },
}

/// Request for `vdz_language_edit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzLanguageEditRequest {
    /// Absolute path of the `.vdz` file (offline).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target name (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Ordered list of language operations (`add`, `remove`, `rename`, `set_initial`, `set_active`, `set_default_font`, `import_translations`).
    pub operations: Vec<LanguageEditOp>,
    /// Save to another `.vdz` file (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and preview changes without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_language_edit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzLanguageEditResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub changes: Vec<String>,
    pub languages: Vec<LanguageInfo>,
    pub initial_language_index: usize,
    pub active_language_index: usize,
    pub total_string_ids: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- vdz_target_lifecycle

/// Operation for `vdz_target_lifecycle` and `VdzBatchStep::TargetLifecycle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TargetLifecycleOp {
    /// List all targets in the project with IDs, GUIDs, models, resolutions, IPs, and backup file counts.
    List,
    /// Deep-clone an existing target under a new name (optionally migrating its HMI model).
    Clone,
    /// Delete a target from a multi-target project (refuses to delete the last remaining target).
    Delete,
}

/// Detailed target metadata returned by `vdz_target_lifecycle` (`op: "list"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TargetDetailInfo {
    pub storage: String,
    pub name: String,
    pub target_id: u32,
    pub target_guid: String,
    pub ns_name_id: u32,
    pub ns_root_group: u32,
    pub component_ids: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_files_backup_dir: Option<String>,
    pub data_files_count: usize,
}

/// Outcome of `vdz_target_lifecycle` (`op: "clone"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloneTargetInfo {
    pub source_name: String,
    pub source_storage: String,
    pub source_target_id: u32,
    pub new_name: String,
    pub new_storage: String,
    pub new_target_id: u32,
    pub new_component_ids: Vec<u32>,
    pub copied_streams: usize,
    pub remapped_ns_ids: usize,
    pub copied_backup_entries: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_changes: Vec<String>,
}

/// Outcome of `vdz_target_lifecycle` (`op: "delete"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteTargetInfo {
    pub deleted_name: String,
    pub deleted_storage: String,
    pub deleted_target_id: u32,
    pub removed_streams: usize,
    pub removed_backup_entries: usize,
    pub remaining_targets: Vec<String>,
}

/// Shared target lifecycle payload (flattened into `VdzTargetLifecycleRequest` and boxed in `VdzBatchStep::TargetLifecycle`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct TargetLifecycleSpec {
    /// Operation: `"list"`, `"clone"`, or `"delete"`.
    pub op: TargetLifecycleOp,
    /// Target name/storage to clone (`source_target` alias) or delete. Required for `"clone"` and `"delete"` unless the project has a single target for `"clone"`.
    #[serde(default, alias = "source_target")]
    pub target: Option<String>,
    /// Name of the newly cloned target (`op: "clone"`).
    #[serde(default)]
    pub new_name: Option<String>,
    /// Optional HMI model selector for `op: "clone"` (e.g. `"HMIGTO2310"`, `"Model_HMIGTO2310"`, or `"Model_HMIG3U:HMIDT642"`), resolved via the Vijeo catalog.
    #[serde(default)]
    pub new_model: Option<String>,
    /// Optional display module for modular models (e.g. `"HMIDT642"`) when resolving `new_model`.
    #[serde(default)]
    pub display: Option<String>,
    /// Optional explicit family (`"Target_HMIGTO"`, etc.) for `op: "clone"` model override or pure offline mode.
    #[serde(default)]
    pub family: Option<String>,
    /// Optional explicit internal model code (`"Model_HMIGTO2310"`) for `op: "clone"`.
    #[serde(default)]
    pub model: Option<String>,
    /// Optional explicit screen width in pixels for `op: "clone"`.
    #[serde(default)]
    pub width: Option<u16>,
    /// Optional explicit screen height in pixels for `op: "clone"`.
    #[serde(default)]
    pub height: Option<u16>,
    /// Optional explicit display unit index for `op: "clone"` (`0..N` for modular models, `65535` for non-modular).
    #[serde(default)]
    pub display_unit_index: Option<u16>,
    /// Optional explicit `CTargetColorMode` enum code for `op: "clone"`.
    #[serde(default)]
    pub color_mode: Option<u16>,
}

/// Request for `vdz_target_lifecycle`: lists, clones, or deletes targets offline in a `.vdz`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzTargetLifecycleRequest {
    /// Absolute path of the `.vdz` file (offline).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    #[serde(flatten)]
    pub spec: TargetLifecycleSpec,
    /// Save to another `.vdz` (absolute path; `clone`/`delete`). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Preview changes without writing (`clone`/`delete`).
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_target_lifecycle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzTargetLifecycleResult {
    pub path: PathBuf,
    pub written: bool,
    pub op: TargetLifecycleOp,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<TargetDetailInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloned: Option<CloneTargetInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted: Option<DeleteTargetInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Boxed payload for `VdzBatchStep::DriverEdit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct BatchDriverEdit {
    pub op: DriverEditOp,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub family: Option<String>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub from_vdz: Option<PathBuf>,
    #[serde(default)]
    pub source_target: Option<String>,
    #[serde(default)]
    pub source_driver: Option<String>,
    #[serde(default)]
    pub new_name: Option<String>,
    #[serde(default = "default_true")]
    pub include_equipments: bool,
    #[serde(default)]
    pub equipment_name_prefix: Option<String>,
    #[serde(default)]
    pub driver_config_overrides: std::collections::BTreeMap<String, Option<String>>,
}

/// Boxed payload for `VdzBatchStep::PlcDialogTable`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct BatchPlcDialogTable {
    #[serde(default)]
    pub op: Option<PlcDialogTableOp>,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub equipment: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub start_address: Option<String>,
    #[serde(default)]
    pub read_address: Option<String>,
    #[serde(default)]
    pub cycle_time_ms: Option<u32>,
    #[serde(default)]
    pub alarm_group_name: Option<String>,
    #[serde(default)]
    pub alarm_group_id: Option<u32>,
    #[serde(default)]
    pub plc_time_format: Option<String>,
    #[serde(default)]
    pub hmi_time_format: Option<String>,
    #[serde(default)]
    pub functions: Option<Vec<String>>,
    #[serde(default)]
    pub add_functions: Vec<String>,
    #[serde(default)]
    pub remove_functions: Vec<String>,
    #[serde(default)]
    pub alarm_table_size: Option<i16>,
    #[serde(default)]
    pub free_format_print_table_size: Option<i16>,
}

// ---------------------------------------------------------------- vdz_batch

/// Single step of an offline transactional batch (`vdz_batch`).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum VdzBatchStep {
    /// Edits variables and folders in `TagDatabase` (equivalent to `vdz_variable_edit`).
    Variables {
        #[serde(alias = "edits")]
        operations: Vec<VariableEdit>,
    },
    /// Edits network configuration, properties, drivers, and equipment (equivalent to `target_config_set`).
    Config { changes: Box<ExtendedTargetConfigChanges> },
    /// Creates an empty base panel (optionally inside `folder`), a master panel (`kind: "master"`, optionally inside `folder`), or a new popup window (`kind: "popup"`).
    PanelCreate {
        #[serde(default)]
        kind: PanelKind,
        name: String,
        #[serde(default)]
        folder: Option<String>,
    },
    /// Clones an existing base, master, or popup panel (with `empty: true`, clears base panel contents).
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
        /// Old to new native panel IDs for navigation actions. Java text is unchanged.
        #[serde(default, deserialize_with = "super::panels::deserialize_u32_map")]
        panel_id_map: std::collections::BTreeMap<u32, u32>,
        /// Omit OnOpen Java scripts from the clone. Defaults to preserving them.
        #[serde(default)]
        skip_on_open_scripts: bool,
    },
    /// Renames a base, master, or popup panel — or a popup window itself (when `kind: "popup"` or `group: "popup"` without `\`/`/`).
    PanelRename {
        #[serde(default)]
        kind: Option<PanelKind>,
        #[serde(default)]
        group: Option<String>,
        panel: String,
        new_name: String,
    },
    /// Deletes a base, master, or popup panel.
    PanelDelete {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        #[serde(default)]
        force: bool,
    },
    /// Creates a base panel folder.
    PanelFolderCreate {
        #[serde(alias = "folder")]
        path: String,
    },
    /// Renames (or repairs a corrupt/empty name on) a base, master, or popup panel folder.
    PanelFolderRename {
        #[serde(default)]
        group: Option<String>,
        #[serde(alias = "folder")]
        path: String,
        new_name: String,
    },
    /// Edits objects on a base, master, or popup panel.
    PanelEdit {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        #[serde(alias = "ops")]
        operations: Vec<PanelEditOp>,
    },
    /// Inserts objects (`create` or `from_panel`) into a base, master, or popup panel.
    PanelInsert {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        items: Vec<PanelInsertItem>,
    },
    /// Creates, updates, or deletes global and panel actions.
    Actions { operations: Vec<ActionEditOp> },
    /// Adds/clones an equipment item under an existing driver (Modbus TCP, Modbus RTU, SoMachine OMS, or any driver with a template equipment).
    EquipmentAdd {
        driver: String,
        name: String,
        /// Existing equipment under the same driver to clone `ProtocolConfig` and `DeviceProperties` from.
        #[serde(default)]
        clone_from: Option<String>,
        /// Optional explicit protocol ID override.
        #[serde(default)]
        protocol_id: Option<String>,
        /// Optional protocol-specific configuration overrides.
        #[serde(default)]
        config_overrides: std::collections::BTreeMap<String, String>,
        #[serde(default, alias = "ip_address")]
        ip: Option<String>,
        #[serde(default)]
        port: Option<u16>,
        #[serde(default)]
        unit_id: Option<u8>,
        #[serde(default)]
        scan_group_name: Option<String>,
        #[serde(default)]
        scan_mode: Option<ScanRateMode>,
        #[serde(default, alias = "user_defined_interval", alias = "interval")]
        scan_interval: Option<String>,
        #[serde(default)]
        scan_rate_ms: Option<u32>,
    },
    /// Removes an equipment item from a driver.
    EquipmentRemove {
        driver: String,
        #[serde(alias = "equipment")]
        name: String,
    },
    /// Renames an equipment item under a driver (updates `ProtocolList`, `/Services/NameServer`, and `/Services/TagDatabase` block `4010`).
    EquipmentRename {
        /// Driver name (optional if the equipment name is unique in the target).
        #[serde(default)]
        driver: Option<String>,
        /// Current equipment name (case-insensitive).
        #[serde(alias = "equipment")]
        name: String,
        /// New equipment name (Vijeo identifier: starts with a letter, followed by letters, digits, or `_`).
        new_name: String,
    },
    /// Edits (`op: "edit"`, default), adds (`op: "add"`), or deletes (`op: "delete"`) a scan group.
    ScanGroupEdit {
        #[serde(default)]
        op: ScanGroupOp,
        #[serde(default)]
        driver: Option<String>,
        #[serde(default)]
        equipment: Option<String>,
        #[serde(default)]
        scan_group: Option<String>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        clone_from: Option<String>,
        #[serde(default)]
        scan_mode: Option<ScanRateMode>,
        #[serde(default, alias = "user_defined_interval", alias = "interval")]
        scan_interval: Option<String>,
        #[serde(default)]
        scan_rate_ms: Option<u32>,
        #[serde(default)]
        new_name: Option<String>,
        #[serde(default)]
        force: bool,
    },
    /// Adds, deletes, or imports an I/O Manager driver (`step: "driver_edit"`).
    DriverEdit(Box<BatchDriverEdit>),
    /// Lists, reads, or edits an equipment's PLC Dialog Table (`step: "plc_dialog_table"`).
    PlcDialogTable(Box<BatchPlcDialogTable>),
    /// Adds, edits, or deletes an alarm group (`step: "alarm_group_edit"`).
    AlarmGroupEdit(Box<AlarmGroupEditSpec>),
    /// Lists, clones, or deletes targets (`step: "target_lifecycle"`).
    TargetLifecycle(Box<TargetLifecycleSpec>),
    /// Creates, modifies, or deletes security users.
    SecurityUsers { operations: Vec<SecurityUserEditOp> },
    /// Creates, modifies, or deletes recipes and recipe groups.
    Recipes { operations: Vec<RecipeEditOp> },
    /// Creates, modifies, or deletes data logging groups and schedule (`data_logging`).
    DataLogging { operations: Vec<DataLogEditOp> },
    /// Edits a popup window's geometry (`width`, `height`, `top`, `left`) and/or display properties
    /// (`mode`, `always_on_top`, `window_style`, `lock_out_base_panel`, `description`) in `PageListProperties`.
    PopupWindowEdit {
        /// Popup window name, `W<window_id>` / `<window_id>`, or CFB storage (`UniqueNameK`).
        window: String,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        #[serde(default)]
        top: Option<i32>,
        #[serde(default)]
        left: Option<i32>,
        /// `"Persistent"` or `"PanelOnly"`.
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        always_on_top: Option<bool>,
        /// `"None"`, `"FrameOnly"`, or `"FrameWithTitleBar"`.
        #[serde(default)]
        window_style: Option<String>,
        #[serde(default)]
        lock_out_base_panel: Option<bool>,
        #[serde(default)]
        description: Option<String>,
    },
    /// Migrates the target's hardware model, family, resolution, display unit, and color mode in
    /// `PrimaryTarget/Document` (e.g. `HMIG3U` → `HMIGTO2310`).
    TargetMigrate {
        /// Target model selector: internal code (`Model_HMIGTO2310`), commercial name (`HMIGTO2310`),
        /// or `Model_HMIG3U:HMIDT642`.
        model: String,
        /// Optional display unit for modular models (`HMIDT351`, `HMIDT642`, etc.).
        #[serde(default)]
        display: Option<String>,
        /// Optional explicit family override (only needed when no Vijeo catalog is installed).
        #[serde(default)]
        family: Option<String>,
        /// Optional explicit resolution override (`"320x240"`).
        #[serde(default)]
        resolution: Option<String>,
    },
    /// Edits panel `WindowObject` properties (`back_color`, `description`, `security_group`, `publish_to_webgate`/`publish_to`, `panel_id`).
    PanelPropsEdit {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        #[serde(default)]
        back_color: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        security_group: Option<String>,
        #[serde(default)]
        publish_to_webgate: Option<bool>,
        #[serde(default)]
        publish_to: Option<String>,
        #[serde(default)]
        panel_id: Option<u32>,
    },
    /// Moves a panel across folders (or to root when `dest_folder` is omitted/empty) within Base, Master, or a Popup Window.
    PanelMove {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        #[serde(default)]
        dest_folder: Option<String>,
    },
    /// Deletes a panel folder (refuses non-empty unless `recursive: true`; checks references unless `force: true`).
    PanelFolderDelete {
        #[serde(default)]
        group: Option<String>,
        #[serde(alias = "folder")]
        path: String,
        #[serde(default)]
        recursive: bool,
        #[serde(default)]
        force: bool,
    },
    /// Imports a whole base panel or popup window from another `.vdz` / `.SwxCF`.
    PanelImport {
        from_vdz: PathBuf,
        #[serde(default)]
        from_target: Option<String>,
        #[serde(default)]
        from_group: Option<String>,
        from_panel: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        folder: Option<String>,
        #[serde(default)]
        replace: Vec<TextReplace>,
    },
    /// Manages target languages (`add`, `remove`, `rename`, `set_initial`, `set_active`, `set_default_font`) and batch translations (`import_translations`).
    Languages { operations: Vec<LanguageEditOp> },
    /// Creates, edits, or deletes ResourceLibrary entries (`TextLibrary`, `ColorLibrary`, `ImageLibrary`) (`step: "resource_edit"`).
    ResourceEdit(Box<BatchResourceEdit>),
    /// Lists, adds, deletes, or edits properties of target DataFiles (`step: "data_files"`).
    DataFiles(Box<DataFilesSpec>),
    /// Lists or edits target FunctionKeys and IlluminatedSwitches (`step: "function_keys"`).
    FunctionKeys(Box<FunctionKeysSpec>),
    /// Reads or edits target peripherals (`backlight_timezone`, `email`, `printer`, `forms`) (`step: "peripherals"`).
    Peripherals(Box<PeripheralsSpec>),
}

/// Request for `vdz_popup_window_edit`: edits a popup window's size, position, and style offline.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPopupWindowEditRequest {
    /// Absolute path of the `.vdz` (offline).
    pub path: PathBuf,
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Popup window name, `W<window_id>` / `<window_id>`, or CFB storage (`UniqueNameK`).
    pub window: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub top: Option<i32>,
    #[serde(default)]
    pub left: Option<i32>,
    /// `"Persistent"` or `"PanelOnly"`.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub always_on_top: Option<bool>,
    /// `"None"`, `"FrameOnly"`, or `"FrameWithTitleBar"`.
    #[serde(default)]
    pub window_style: Option<String>,
    #[serde(default)]
    pub lock_out_base_panel: Option<bool>,
    #[serde(default)]
    pub description: Option<String>,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Preview changes without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_popup_window_edit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzPopupWindowEditResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub window_name: String,
    pub window_id: u32,
    pub width: u32,
    pub height: u32,
    pub top: i32,
    pub left: i32,
    pub mode: String,
    pub always_on_top: bool,
    pub window_style: String,
    pub lock_out_base_panel: bool,
    pub description: String,
    pub changes: Vec<String>,
}

/// Request for `target_migrate`: migrates a target's hardware model/family/resolution offline in a `.vdz`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct TargetMigrateRequest {
    /// Absolute path of the `.vdz` (offline).
    pub path: PathBuf,
    /// Target to migrate (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Target model selector: internal code (`Model_HMIGTO2310`), commercial name (`HMIGTO2310`),
    /// or `Model_HMIG3U:HMIDT642`.
    pub model: String,
    /// Optional display unit for modular models (`HMIDT351`, `HMIDT642`, etc.).
    #[serde(default)]
    pub display: Option<String>,
    /// Optional explicit family override (only needed when no Vijeo catalog is installed).
    #[serde(default)]
    pub family: Option<String>,
    /// Optional explicit resolution override (`"320x240"`).
    #[serde(default)]
    pub resolution: Option<String>,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Preview migration impact without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `target_migrate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TargetMigrateResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub before_family: Option<String>,
    pub after_family: String,
    pub before_model: Option<String>,
    pub after_model: String,
    pub after_hmi_type: String,
    pub before_resolution: Option<String>,
    pub after_resolution: String,
    pub changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capability_changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub new_diagnostics: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolved_diagnostics: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Request for `vdz_batch`: applies multiple steps in memory on a single `.vdz` and writes once.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzBatchRequest {
    /// Absolute path of the `.vdz` (offline).
    pub path: PathBuf,
    /// Target on which all steps are applied (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Steps to execute in order on the same in-memory `.SwxCF`. If any step fails, nothing is written.
    pub steps: Vec<VdzBatchStep>,
    /// Run `vdz_validate` at the end of the batch on the resulting `.SwxCF` (defaults to `true`).
    #[serde(default = "default_true")]
    pub validate_after: bool,
    /// If `validate_after` introduces new errors, abort without writing the `.vdz` (defaults to `true`).
    #[serde(default = "default_true")]
    pub fail_on_validation_errors: bool,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Execute and validate everything in memory without writing the file.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_batch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzBatchResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub steps_executed: usize,
    pub step_summaries: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validation: Option<ValidationReport>,
    /// Offline diagnostic delta (`before` vs `after`) when `validate_after: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_diff: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

// ---------------------------------------------------------------- vdz_overview

/// Compact summary of a screen in `vdz_overview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OverviewPanelEntry {
    pub group: String,
    pub path: String,
    pub id: u32,
    pub objects: usize,
}

/// Screen summary for a target in `vdz_overview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OverviewPanels {
    pub base: usize,
    pub popup: usize,
    pub master: usize,
    pub total: usize,
    pub list: Vec<OverviewPanelEntry>,
}

/// Variable summary for a target in `vdz_overview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OverviewVariables {
    pub total: usize,
    pub internal: usize,
    pub external: usize,
    pub with_alarm: usize,
    pub folders: usize,
    pub by_type: std::collections::BTreeMap<String, usize>,
}

/// Summary of a communication equipment item and its scan groups in `vdz_overview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OverviewEquipment {
    pub driver: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip_address: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scan_groups: Vec<String>,
    /// Formatted scan rate summary (e.g. `"Medium (250 ms)"`, `"UserDefined (00:05)"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_rate: Option<String>,
}

/// Subsystem counters for a target in `vdz_overview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OverviewSubsystems {
    pub security_enabled: bool,
    pub security_groups: usize,
    pub security_users: usize,
    pub recipe_groups: usize,
    pub recipes: usize,
    pub data_logging_groups: usize,
}

/// Executive overview of a target in `vdz_overview`.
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

/// Result of `vdz_overview`: executive overview of a `.vdz`/`.SwxCF` or open project in a single call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzOverviewResult {
    pub source: PathBuf,
    /// Vijeo-Designer version that last saved the `.SwxCF` (from root `/Version`), if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_version: Option<String>,
    /// Vijeo-Designer version that originally created the `.SwxCF` (from root `/Version`), if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_version: Option<String>,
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
            "AlarmGroupInfo",
            "ResourceLibrarySummary",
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

/// Offline repair. The source is always preserved. A write requires dry_run=false and a new save_as path.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VdzRepairRequest {
    pub path: PathBuf,
    /// Select one target by name. Omit to analyze and repair all targets.
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default = "default_true")]
    pub dry_run: bool,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Optional extra byte-for-byte backup at a new .vdz path.
    #[serde(default)]
    pub backup_path: Option<PathBuf>,
    /// Disable automatic fixes to apply only the explicit corrections below.
    #[serde(default = "default_true")]
    pub automatic: bool,
    /// Confirmed [raw_min, raw_max, scaled_min, scaled_max] for damaged active scales. Requires target.
    #[serde(default)]
    pub scaling: std::collections::BTreeMap<String, [f64; 4]>,
    /// Confirmed ETH2 address, mask and gateway. All three and a target are required.
    #[serde(default)]
    pub eth2: Option<super::Eth2ConfigChanges>,
    /// Explicit corrections for existing panels on the specified target.
    #[serde(default)]
    pub panels: Vec<PanelRepair>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PanelRepair {
    pub panel_id: u32,
    /// Redirect native popup destinations on this panel. Java text is unchanged.
    #[serde(default, deserialize_with = "super::panels::deserialize_u32_map")]
    pub popup_map: std::collections::BTreeMap<u32, u32>,
    /// Explicitly remove all Java OnOpen operations on this panel.
    #[serde(default)]
    pub remove_on_open_scripts: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepairItem {
    pub target: String,
    pub kind: String,
    pub location: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct VdzRepairReport {
    pub dry_run: bool,
    pub written: bool,
    pub output: Option<PathBuf>,
    pub backup: Option<PathBuf>,
    pub targets: Vec<String>,
    pub changes: Vec<RepairItem>,
    pub review: Vec<RepairItem>,
    pub before_errors: usize,
    pub after_errors: usize,
    pub before_warnings: usize,
    pub after_warnings: usize,
    pub verified: bool,
    pub notes: Vec<String>,
}
