use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use super::{
    default_true, ExtendedTargetConfigChanges, PanelEditOp, PanelInsertItem, PanelKind, ScanRateMode, SwitchAction,
    ValidationReport, VariableEdit,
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
        operations: Vec<SwitchAction>,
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
        operations: Option<Vec<SwitchAction>>,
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
        operations: Vec<SwitchAction>,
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
        operations: Option<Vec<SwitchAction>>,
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
}

/// Individual recipe within a recipe group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Recipe {
    pub id: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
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
    /// `"SRAM"`, `"FILE"`, or `"SRAMANDFILE"`.
    pub storage_type: String,
    pub ram_records: u16,
    /// `"Days"` or `"Records"`.
    pub file_limit: String,
    pub num_days: u16,
    pub num_files_to_keep: u16,
}

/// Result of `vdz_subsystems`.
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

/// Security user operation in `vdz_security_user_edit`.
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
    /// Adds a security group (initializing the target's security manager if missing).
    AddGroup {
        name: String,
        #[serde(default)]
        level: Option<u16>,
    },
    /// Removes an existing security group (and clears user assignments to it).
    RemoveGroup {
        name: String,
    },
    /// Updates target-level security behavior (logout panels, inactivity timeout, target security enable, mode).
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
    /// Creates an empty base panel (optionally inside `folder`) or a new popup window (`kind: "popup"`).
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
    /// Adds/clones a Modbus TCP equipment item under an existing driver.
    EquipmentAdd {
        driver: String,
        name: String,
        /// Existing equipment under the same driver to clone `ProtocolConfig` and `DeviceProperties` from
        /// (required if existing equipment under the driver have differing Modbus protocol configurations).
        #[serde(default)]
        clone_from: Option<String>,
        #[serde(default, alias = "ip_address")]
        ip: Option<String>,
        #[serde(default)]
        port: Option<u16>,
        #[serde(default)]
        unit_id: Option<u8>,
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
    /// Edits the scan rate (`scan_mode` / `scan_interval` / `scan_rate_ms`) and/or renames a scan group.
    /// When `scan_group` is omitted, targets the single/default scan group of `equipment`.
    ScanGroupEdit {
        #[serde(default)]
        driver: Option<String>,
        #[serde(default)]
        equipment: Option<String>,
        #[serde(default)]
        scan_group: Option<String>,
        #[serde(default)]
        scan_mode: Option<ScanRateMode>,
        #[serde(default, alias = "user_defined_interval", alias = "interval")]
        scan_interval: Option<String>,
        #[serde(default)]
        scan_rate_ms: Option<u32>,
        #[serde(default)]
        new_name: Option<String>,
    },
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
