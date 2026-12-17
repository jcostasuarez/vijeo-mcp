//! P2 offline domain types: Advanced Recipes, Native Actions & Target Scripts,
//! Resource Libraries, Offline Toolchest, DataFiles, FunctionKeys/IlluminatedSwitches,
//! and Target Peripherals (Backlight/TimeZone, Email, Printer, Forms).

use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

// ============================================================================
// P2 #1: Advanced Recipes
// ============================================================================

/// Recipe group send mode (`0x0C85`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecipeSendMode {
    #[default]
    Conditional,
    Unconditional,
}

/// Recipe group type (`0x0C8B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecipeGroupType {
    #[default]
    Normal,
    Parison,
}

/// Target-level recipe download/storage drive (`0x0C25`).
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecipeDownloadLocation {
    MainDrive,
    #[default]
    SecondaryDrive,
    OptionalDrive,
}

/// Identifies an ingredient inside a recipe group by 0-based index or label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum IngredientSelector {
    Index(usize),
    Label(String),
}

/// Specification for adding an ingredient to an existing recipe group.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct AddIngredientSpec {
    /// Ingredient label stored in `LangManagerData` (must be non-empty and unique in the group).
    #[serde(alias = "name")]
    pub label: String,
    /// Optional variable name in `TagDatabase` bound to this ingredient.
    #[serde(default)]
    pub variable: Option<String>,
    /// Optional expected data type (e.g. `"INT"`, `"DINT"`, `"REAL"`, `"STRING"`, `"BOOL"`).
    #[serde(default)]
    pub data_type: Option<String>,
    /// When `true` and `variable` does not exist in `TagDatabase`, auto-create it as an internal variable of `data_type`.
    #[serde(default)]
    pub create_variable: bool,
    /// Value inserted into every existing recipe row for the new ingredient column.
    #[serde(default)]
    pub default_value: Option<String>,
    /// Optional minimum limit string.
    #[serde(default)]
    pub min: Option<String>,
    /// Optional maximum limit string.
    #[serde(default)]
    pub max: Option<String>,
    /// Whether the ingredient value is editable at runtime (default `true`).
    #[serde(default)]
    pub editable: Option<bool>,
    /// Optional 0-based insertion index; appends to the end when omitted.
    #[serde(default)]
    pub insert_at: Option<usize>,
}

/// Partial update for an existing ingredient in a recipe group.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct IngredientChanges {
    /// New label text.
    #[serde(default)]
    pub label: Option<String>,
    /// String binds/rebinds variable; `null` unbinds variable; omitted leaves unchanged.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub variable: Option<Option<String>>,
    /// Optional expected data type validation for the bound variable.
    #[serde(default)]
    pub data_type: Option<String>,
    /// String sets minimum limit; `null` clears it; omitted leaves unchanged.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub min: Option<Option<String>>,
    /// String sets maximum limit; `null` clears it; omitted leaves unchanged.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub max: Option<Option<String>>,
    /// Sets runtime editability.
    #[serde(default)]
    pub editable: Option<bool>,
}

/// Partial update for recipe group header settings (`0x0C80`) and optional manager `data_location`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct RecipeGroupChanges {
    /// New internal group name (must be non-empty and unique across groups).
    #[serde(default)]
    pub name: Option<String>,
    /// New localized label.
    #[serde(default)]
    pub label: Option<String>,
    /// New numeric `RecipeGroupID` (`1..=65535`, unique across groups).
    #[serde(default)]
    pub id: Option<u32>,
    /// New `SendMode` (`"conditional"` or `"unconditional"`).
    #[serde(default)]
    pub send_mode: Option<RecipeSendMode>,
    /// New `AccessRights` (`0..=65535`).
    #[serde(default)]
    pub access_rights: Option<u32>,
    /// New `RecipeGroupType` (`"normal"` or `"parison"`).
    #[serde(default)]
    pub group_type: Option<RecipeGroupType>,
    /// Integer binds to a specific control index; `null` clears it; omitted leaves unchanged.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub recipe_control_id: Option<Option<i16>>,
    /// Convenience alias for updating the target-level recipe `DownloadTo` drive.
    #[serde(default)]
    pub data_location: Option<RecipeDownloadLocation>,
}

/// Partial update for target-level `RecipeGroupManager` (`0x0C1C`) settings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct RecipeManagerChanges {
    /// `ProjectIdentifier` (letters/digits/`_` only; empty string clears it).
    #[serde(default)]
    pub project_identifier: Option<String>,
    /// `DownloadTo` storage drive (`"main_drive"`, `"secondary_drive"`, or `"optional_drive"`).
    #[serde(default)]
    pub download_to: Option<RecipeDownloadLocation>,
}

// ============================================================================
// P2 #2: Native Action Operations & Target Scripts (`vdz_scripts`)
// ============================================================================

/// Structured native or script operation inside a Global Action or Panel Action (`vdz_action_edit`).
///
/// 100% backward-compatible with `SwitchAction` tags via serde aliases (`set` → `bit_set`,
/// `reset` → `bit_reset`, `toggle` → `bit_toggle`, `momentary_on` → `bit_momentary_on`,
/// `momentary_off` → `bit_momentary_off`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum NativeActionOp {
    // Bit operations (0x00..=0x04)
    #[serde(alias = "set")]
    BitSet { variable: String },
    #[serde(alias = "reset")]
    BitReset { variable: String },
    #[serde(alias = "toggle")]
    BitToggle { variable: String },
    #[serde(alias = "momentary_on")]
    BitMomentaryOn { variable: String },
    #[serde(alias = "momentary_off")]
    BitMomentaryOff { variable: String },

    // Word operations (0x0A..=0x0F)
    WordSet { variable: String, value: String },
    WordAdd { variable: String, value: String },
    WordSubtract { variable: String, value: String },
    WordAnd { variable: String, value: String },
    WordOr { variable: String, value: String },
    WordXor { variable: String, value: String },

    // String operations (0x6E, 0x6F)
    StringOverwrite { variable: String, value: String },
    StringAdd { variable: String, value: String },

    // Panel & Popup navigation
    ChangePanel { panel: String },
    PreviousPanel,
    OpenPopup {
        popup: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<i32>,
    },
    ClosePopup { popup: String },

    // Sound & Beep
    PlaySound {
        file: String,
        #[serde(default)]
        repeat: bool,
    },
    StopSound,
    /// Runtime beep (encoded as deterministic `Sys.beep(false);` script).
    Beep,

    // System, Security & Runtime control
    Login,
    Logout,
    LockInput,
    UnlockInput,
    RestartRuntime,
    ExitRuntime,
    Configuration,
    EventLog,
    OpenAlarmPanel,
    ControllerStart,
    ControllerStop,
    BacklightColor { color: u32 },

    // Language switching
    /// Switch user application language (`0x46`). Accepts a target language name or 1-based display number.
    SetLanguage { language: String },
    /// Switch HMI system language (`0x47`). Accepts an official name (`"English"`, `"Spanish"`, …) or code (`0..=8`).
    SetSystemLanguage { language: String },

    // Timing
    /// Delay operation (`0x64`) in milliseconds (constant or integer variable/expression).
    Delay { ms: String },

    // Alarm Summary control (`0x28..=0x37`)
    AlarmSummary {
        operation: String,
        alarm_summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        jump_value: Option<String>,
    },

    // Compiled script (`0x5A`)
    Script {
        script: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compiled: Option<String>,
    },

    // Conditional branching (`0xF7`)
    Decision {
        condition: String,
        #[serde(default)]
        if_true: Vec<NativeActionOp>,
        #[serde(default)]
        if_false: Vec<NativeActionOp>,
    },

    // Lossless fallback for any other native operation opcode
    Other {
        kind: u32,
        #[serde(default)]
        name: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        exprs: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        strings: Vec<String>,
    },
}

/// Operation for `vdz_scripts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VdzScriptsOp {
    /// Lists all scripts across global actions, panel actions, and switches.
    List,
    /// Compiles and validates all target scripts via `ScriptEngine.dll`.
    Validate,
    /// Recompiles all target scripts via `ScriptEngine.dll` and updates their compiled Java in `.SwxCF`.
    Recompile,
}

/// Request for `vdz_scripts`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzScriptsRequest {
    /// Absolute path to the `.vdz` or `.SwxCF` file (offline; `.vdz` required for `recompile` when writing).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target name (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Operation: `"list"`, `"validate"`, or `"recompile"`.
    pub op: VdzScriptsOp,
    /// With `op: "recompile"`: save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// With `op: "recompile"`: replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// With `op: "recompile"`: validate and preview recompilation without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Scope where a script resides in a Vijeo-Designer 6.3 target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TargetScriptScope {
    GlobalAction,
    PanelAction,
    Switch,
}

/// One script entry returned by `vdz_scripts` (`op: "list"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TargetScriptEntryInfo {
    pub scope: TargetScriptScope,
    pub location: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
    pub source: String,
    pub compiled: String,
    pub has_compiled_java: bool,
}

/// Compiler diagnostic from `ScriptEngine.dll`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ScriptCompilerMessage {
    pub code: u32,
    pub line: u32,
    pub column: u32,
    pub message: String,
}

/// Per-script validation result from `vdz_scripts` (`op: "validate"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ScriptValidationEntryInfo {
    pub location: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<ScriptCompilerMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<ScriptCompilerMessage>,
}

/// Target-wide validation summary returned by `vdz_scripts` (`op: "validate"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TargetScriptValidationInfo {
    pub target: String,
    pub total: usize,
    pub ok_count: usize,
    pub error_count: usize,
    pub entries: Vec<ScriptValidationEntryInfo>,
}

/// Target-wide recompilation summary returned by `vdz_scripts` (`op: "recompile"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RecompileOutcomeInfo {
    pub target: String,
    pub scripts_checked: usize,
    pub scripts_updated: usize,
    pub streams_updated: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
}

/// Result of `vdz_scripts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzScriptsResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub op: VdzScriptsOp,
    /// Always `false` in Vijeo-Designer 6.3 (no standalone User Functions / Script Library subsystem in `.SwxCF`).
    pub supports_user_functions: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<TargetScriptEntryInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation: Option<TargetScriptValidationInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recompile: Option<RecompileOutcomeInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ============================================================================
// P2 #3: Resource Libraries (`vdz_subsystems` resources + `vdz_resource_edit`)
// ============================================================================

/// Summary of all resource libraries (`TextLibrary`, `ColorLibrary`, `ImageLibrary`, `FontLibrary`) and managed bitmaps.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResourceLibrarySummary {
    pub default_font: String,
    pub text_resources: Vec<TextResourceInfo>,
    pub color_resources: Vec<ColorResourceInfo>,
    pub image_resources: Vec<ImageResourceInfo>,
    pub font_resources: Vec<FontResourceInfo>,
    pub managed_bitmaps: Vec<ManagedBitmapInfo>,
}

/// Decoded `TextResource` (`CTextLibrary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TextResourceInfo {
    pub name: String,
    pub object_support: u32,
    pub dynamic_type: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_row: Option<TextResourceState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named_rows: Vec<TextResourceState>,
    pub states: Vec<TextResourceState>,
}

/// Single state or fixed row inside a `TextResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TextResourceState {
    pub index: usize,
    pub row_id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub localized_texts: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
}

/// Decoded `ColorResource` (`CColorLibrary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ColorResourceInfo {
    pub name: String,
    pub object_support: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_row: Option<ColorResourceState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named_rows: Vec<ColorResourceState>,
    pub states: Vec<ColorResourceState>,
}

/// Single state or fixed row inside a `ColorResource` (Win32 `COLORREF` `0x00BBGGRR`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ColorResourceState {
    pub index: usize,
    pub row_id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_color: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_color: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_color: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_3d: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_color: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plate_color: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fore_color: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back_color: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blink: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<u8>,
}

/// Decoded `ImageResource` (`CImageLibrary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ImageResourceInfo {
    pub name: String,
    pub object_support: u32,
    pub dynamic_type: u8,
    pub use_transparent_color: bool,
    pub transparent_color: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_row: Option<ImageResourceState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named_rows: Vec<ImageResourceState>,
    pub states: Vec<ImageResourceState>,
}

/// Single state or fixed row inside an `ImageResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ImageResourceState {
    pub index: usize,
    pub row_id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitmap_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitmap_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derived_bitmap_ids: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blink: Option<u8>,
}

/// Decoded `FontResource` (`CFontLibrary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FontResourceInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang_id: Option<u32>,
}

/// Summary of an original image registered in `BitmapManager`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ManagedBitmapInfo {
    pub key: String,
    pub primary_id: u32,
    pub original_path: String,
    pub image_type: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    pub ref_count: u32,
}

/// Input for a single state in a `TextResource`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TextStateInputSpec {
    /// Dynamic trigger value (defaults to the state's 0-based index when omitted).
    #[serde(default)]
    pub value: Option<String>,
    /// Primary text (fallback for languages omitted from `localized_texts`).
    pub text: String,
    /// Optional per-language overrides keyed by `LangManagerData` language name.
    #[serde(default)]
    pub localized_texts: BTreeMap<String, String>,
    /// Optional font resource name (defaults to target's default font when omitted).
    #[serde(default)]
    pub font: Option<String>,
}

/// State mutation operation for `edit_text`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum TextResourceStateOpSpec {
    Add { state: TextStateInputSpec },
    Set { index: usize, state: TextStateInputSpec },
    SetDefault { state: TextStateInputSpec },
    Remove { index: usize },
}

/// Input for a single state in a `ColorResource` (Win32 `COLORREF` `0x00BBGGRR`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ColorStateInputSpec {
    /// Foreground / text color (`0x00BBGGRR`).
    pub foreground_color: u32,
    /// Background / plate color (`0x00BBGGRR`).
    pub background_color: u32,
    #[serde(default)]
    pub frame_color: Option<u32>,
    #[serde(default)]
    pub color_3d: Option<u32>,
    /// Blink speed (`0 = None`, `1 = Slow`, `2 = Fast`).
    #[serde(default)]
    pub blink: Option<u8>,
    /// Fill pattern (0 to 9) for switch, lamp or color animation resources. Omit on plain lists.
    #[serde(default)]
    pub pattern: Option<u8>,
}

/// State mutation operation for `edit_color`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ColorResourceStateOpSpec {
    Add { state: ColorStateInputSpec },
    Set { index: usize, state: ColorStateInputSpec },
    SetDefault { state: ColorStateInputSpec },
    Remove { index: usize },
}

/// Source image for a state inside an `ImageResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImageSourceSpec {
    /// No image assigned to this state.
    Empty,
    /// Reference an existing bitmap registered in `BitmapManager` by numeric ID.
    ExistingBitmapId { id: u32 },
    /// Reference an existing bitmap registered in `BitmapManager` by stream key.
    ExistingBitmapKey { key: String },
    /// Import a PNG, JPEG, or BMP file from disk into `BitmapManager`.
    ImportFile { path: PathBuf },
    /// Import base64-encoded PNG, JPEG, or BMP bytes into `BitmapManager` under `label`.
    ImportBase64 { label: String, base64: String },
}

/// Input for a single state in an `ImageResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ImageStateInputSpec {
    /// Dynamic trigger value (defaults to the state's 0-based index when omitted).
    #[serde(default)]
    pub value: Option<String>,
    /// Image source (empty, existing `BitmapManager` ID/key, or disk/base64 import).
    pub image: ImageSourceSpec,
    /// Blink speed (`0 = None`, `1 = Slow`, `2 = Fast`).
    #[serde(default)]
    pub blink: Option<u8>,
}

/// State mutation operation for `edit_image`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ImageResourceStateOpSpec {
    Add { state: ImageStateInputSpec },
    Set { index: usize, state: ImageStateInputSpec },
    SetDefault { state: ImageStateInputSpec },
    Remove { index: usize },
}

/// Single CRUD operation in `vdz_resource_edit` and `VdzBatchStep::ResourceEdit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ResourceEditOp {
    AddText {
        name: String,
        states: Vec<TextStateInputSpec>,
        #[serde(default)]
        default_font: Option<String>,
    },
    EditText {
        name: String,
        #[serde(default)]
        new_name: Option<String>,
        #[serde(default)]
        state_ops: Vec<TextResourceStateOpSpec>,
    },
    DeleteText { name: String },
    AddColor {
        name: String,
        states: Vec<ColorStateInputSpec>,
    },
    EditColor {
        name: String,
        #[serde(default)]
        new_name: Option<String>,
        #[serde(default)]
        state_ops: Vec<ColorResourceStateOpSpec>,
    },
    DeleteColor { name: String },
    AddImage {
        name: String,
        states: Vec<ImageStateInputSpec>,
        #[serde(default)]
        transparent_color: Option<u32>,
    },
    EditImage {
        name: String,
        #[serde(default)]
        new_name: Option<String>,
        #[serde(default)]
        use_transparent_color: Option<bool>,
        #[serde(default)]
        transparent_color: Option<u32>,
        #[serde(default)]
        state_ops: Vec<ImageResourceStateOpSpec>,
    },
    DeleteImage { name: String },
}

/// Boxed payload for `VdzBatchStep::ResourceEdit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct BatchResourceEdit {
    pub operations: Vec<ResourceEditOp>,
}

/// Request for `vdz_resource_edit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzResourceEditRequest {
    /// Absolute path to the `.vdz` file (offline).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target name (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Ordered list of ResourceLibrary CRUD operations (`add_text`, `edit_text`, `delete_text`, `add_color`, `edit_color`, `delete_color`, `add_image`, `edit_image`, `delete_image`).
    pub operations: Vec<ResourceEditOp>,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and preview changes without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_resource_edit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzResourceEditResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub changes: Vec<String>,
    pub resources: ResourceLibrarySummary,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ============================================================================
// P2 #4: Offline Toolchest (`vdz_toolchest`)
// ============================================================================

/// Operation for `vdz_toolchest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VdzToolchestOp {
    /// Browse and filter installed Toolchest parts offline.
    List,
    /// Decode widget tree, SmartObject definition/properties, bindable parameters, texts, and bitmaps for one part.
    Inspect,
}

/// Request for `vdz_toolchest`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzToolchestRequest {
    /// Operation: `"list"` or `"inspect"`.
    pub op: VdzToolchestOp,
    /// With `op: "list"`: case-insensitive substring filter on part ID, name, description, or category.
    #[serde(default)]
    pub filter: Option<String>,
    /// With `op: "list"`: category/library folder filter (e.g. `"DateTime"`, `"Graph\\BarGraph\\Vertical"`).
    #[serde(default)]
    pub category: Option<String>,
    /// With `op: "inspect"`: addressable part path (`...\TCParts.tcp#Part350`), standalone `.bin`, or `Category\PartName` / `Category\PartNNN` query.
    #[serde(default)]
    pub part_path: Option<String>,
    /// Optional explicit Toolchest root directories (defaults to installed Vijeo 6.3 built-in + user Toolchest directories).
    #[serde(default)]
    pub roots: Vec<PathBuf>,
    /// With `op: "list"`: maximum number of parts to return (defaults to 100 when unfiltered).
    #[serde(default)]
    pub limit: Option<usize>,
    /// With `op: "list"`: pagination starting offset (defaults to 0).
    #[serde(default)]
    pub offset: Option<usize>,
}

/// High-level classification of a Toolchest part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolchestPartKindInfo {
    SmartObject,
    Object,
    Image,
    Panel,
    Legacy,
    Unknown,
}

/// Summary entry returned by `vdz_toolchest` (`op: "list"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolchestPartEntryInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub stream_name: String,
    pub archive_path: PathBuf,
    pub part_path: PathBuf,
    pub kind: ToolchestPartKindInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i32>,
    pub size: u64,
}

/// One node in a Toolchest part's widget tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolchestWidgetNodeInfo {
    pub name: String,
    pub kind: String,
    pub guid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class_version: Option<u32>,
    pub rect: [i32; 4],
    pub width: i32,
    pub height: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<String>,
    pub has_embedded_image: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ToolchestWidgetNodeInfo>,
}

/// Bindable parameter (SmartObject property or standard widget property).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolchestBindableParamInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub param_type: String,
    pub default_value: String,
    pub required: bool,
    pub disabled_by_default: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub combo_options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<String>,
}

/// Detailed SmartObject metadata extracted from a Toolchest part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolchestSmartObjectDetails {
    pub item_id: String,
    pub description: String,
    pub item_version: String,
    pub base_class: String,
    pub min_width: u32,
    pub min_height: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub properties: Vec<ToolchestBindableParamInfo>,
}

/// Embedded bitmap/metafile metadata inside a Toolchest part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolchestBitmapDetails {
    pub owner: String,
    pub format: String,
    pub byte_len: usize,
    pub original_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i32>,
}

/// Detailed offline inspection returned by `vdz_toolchest` (`op: "inspect"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolchestPartInspection {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub stream_name: String,
    pub archive_path: PathBuf,
    pub part_path: PathBuf,
    pub kind: ToolchestPartKindInfo,
    pub size: u64,
    pub width: i32,
    pub height: i32,
    pub anchor: (i32, i32),
    pub insertable_offline: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offline_notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<ToolchestWidgetNodeInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smart_object: Option<ToolchestSmartObjectDetails>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindable_params: Vec<ToolchestBindableParamInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bitmaps: Vec<ToolchestBitmapDetails>,
}

/// Result of `vdz_toolchest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzToolchestResult {
    pub op: VdzToolchestOp,
    pub roots_searched: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returned: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<ToolchestPartEntryInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<ToolchestPartInspection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ============================================================================
// P2 #5a: DataFiles (`vdz_data_files` + `VdzBatchStep::DataFiles`)
// ============================================================================

/// Operation for `vdz_data_files` and `VdzBatchStep::DataFiles`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DataFilesOp {
    List,
    Add,
    Delete,
    EditProperties,
}

/// DataFile category supported by Vijeo-Designer 6.3 (`DataFiles.dll`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DataFileCategoryDto {
    Sound,
    Text,
    Video,
    Browser,
    Fep,
}

/// Download destination drive for target DataFiles.
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DataFileDownloadToDto {
    MainDrive,
    SecondaryDrive,
    OptionalDrive,
}

/// Shared DataFiles operation payload (flattened into `VdzDataFilesRequest` and boxed in `VdzBatchStep::DataFiles`).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct DataFilesSpec {
    /// Operation: `"list"`, `"add"`, `"delete"`, or `"edit_properties"`.
    pub op: DataFilesOp,
    /// DataFile category (`"sound"`, `"text"`, `"video"`, `"browser"`, `"fep"`). Required for `"add"` and `"delete"`.
    #[serde(default)]
    pub category: Option<DataFileCategoryDto>,
    /// DataFile alias (for `"add"`) or alias/filename (for `"delete"`).
    #[serde(default, alias = "alias_or_filename")]
    pub alias: Option<String>,
    /// Optional explicit source filename (provides extension for `DataFilesBackup/T_<N>/<Cat>/<alias><ext>`).
    #[serde(default)]
    pub file_name: Option<String>,
    /// Disk path to read file contents from (`op: "add"`).
    #[serde(default)]
    pub source_path: Option<PathBuf>,
    /// Inline text content (`op: "add"`, alternative to `source_path` / `content_base64`; automatically encoded as UTF-16LE with BOM for `category: "text"`).
    #[serde(default)]
    pub content_text: Option<String>,
    /// Inline base64-encoded binary content (`op: "add"`, alternative to `source_path` / `content_text`).
    #[serde(default)]
    pub content_base64: Option<String>,
    /// Optional `DataFilePath` stored in `.SwxCF` (defaults to filename).
    #[serde(default)]
    pub data_file_path: Option<String>,
    /// Target DataFiles `DownloadTo` drive (`"main_drive"`, `"secondary_drive"`, or `"optional_drive"`).
    #[serde(default)]
    pub download_to: Option<DataFileDownloadToDto>,
    /// With `op: "add"`: replace an existing entry with the same alias (case-insensitive).
    #[serde(default)]
    pub replace_existing: bool,
    /// With `op: "edit_properties"`: `BROWSER/Properties` folder path.
    #[serde(default)]
    pub browser_folder_path: Option<String>,
    /// With `op: "edit_properties"`: `FEP/Properties` folder path.
    #[serde(default)]
    pub fep_folder_path: Option<String>,
}

/// Request for `vdz_data_files`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzDataFilesRequest {
    /// Absolute path to the `.vdz` (or `.SwxCF` for `op: "list"`).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target name (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    #[serde(flatten)]
    pub spec: DataFilesSpec,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and preview changes without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_data_files`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VdzDataFilesResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub op: DataFilesOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mutation: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub properties: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ============================================================================
// P2 #5b: FunctionKeys & IlluminatedSwitches (`vdz_function_keys` + `VdzBatchStep::FunctionKeys`)
// ============================================================================

/// Operation for `vdz_function_keys` and `VdzBatchStep::FunctionKeys`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FunctionKeysOp {
    List,
    EditKey,
    ListIlluminated,
    EditIlluminated,
}

/// Modifier key flags (`Shift`, `Ctrl`, `Alt`) for function keys.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FunctionKeyModifiersDto {
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
}

/// Trigger condition for a function key action list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FunctionKeyConditionDto {
    WhenTouch,
    WhileTouch,
    WhenRelease,
}

/// One action attached to a target function key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FunctionKeyActionDto {
    BitSet { variable: String },
    BitReset { variable: String },
    BitToggle { variable: String },
    BitMomentaryOn { variable: String },
    BitMomentaryOff { variable: String },
    WordSet { variable: String, value: String },
    WordAdd { variable: String, value: String },
    WordSubtract { variable: String, value: String },
    ChangePanel { panel_id: String },
    PreviousPanel,
    PopupOpenCentered { panel_id: String },
    PopupClose { panel_id: String },
    Configuration,
    Script {
        source: String,
        #[serde(default)]
        compiled: Option<String>,
    },
    Other {
        kind: u32,
        #[serde(default)]
        exprs: Vec<String>,
        #[serde(default)]
        strings: Vec<String>,
    },
}

/// Action list for one condition on a function key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FunctionKeyActionListDto {
    pub condition: FunctionKeyConditionDto,
    pub actions: Vec<FunctionKeyActionDto>,
}

/// Illuminated switch lamp control mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LampModeDto {
    AlarmGroup,
    Static,
    Variable,
}

/// Illuminated switch LED color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LampColorDto {
    Red,
    Yellow,
    Green,
    Blue,
    Orange,
    White,
    Off,
}

/// Illuminated switch LED blink rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LampBlinkDto {
    None,
    Fast,
    Mid,
    Slow,
}

/// Alarm operation bound to an illuminated switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlarmSwitchOperationDto {
    AlarmCursorOn,
    AlarmCursorOff,
    AlarmCursorUp,
    AlarmCursorDown,
    AlarmPageUp,
    AlarmPageDown,
    AlarmJump,
    AlarmMoveTop,
    AlarmMoveBottom,
    AlarmShowAction,
    AlarmAck,
    AlarmClear,
    AlarmAckAll,
    AlarmClearAll,
    AlarmDelete,
    AlarmDeleteAll,
}

/// LED state block for an illuminated switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IlluminatedSwitchLampStateDto {
    pub enabled: bool,
    #[serde(default)]
    pub color: Option<LampColorDto>,
    #[serde(default)]
    pub color_raw: u16,
    #[serde(default)]
    pub blink: Option<LampBlinkDto>,
    #[serde(default)]
    pub blink_raw: u16,
    #[serde(default)]
    pub dim: bool,
}

/// Shared FunctionKeys & IlluminatedSwitches payload (flattened into `VdzFunctionKeysRequest` and boxed in `VdzBatchStep::FunctionKeys`).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct FunctionKeysSpec {
    /// Operation: `"list"`, `"edit_key"`, `"list_illuminated"`, or `"edit_illuminated"`.
    pub op: FunctionKeysOp,
    /// With `op: "edit_key"`: key name (`"F1"`..`"F17"`, `"F19"`..`"F26"`, `"System"`, `"Print"`, or raw key number).
    #[serde(default)]
    pub key: Option<String>,
    /// With `op: "edit_key"`: combination modifier keys (`shift`, `ctrl`, `alt`).
    #[serde(default)]
    pub modifiers: FunctionKeyModifiersDto,
    /// With `op: "edit_key"`: when `true`, removes the matching key definition instead of upserting it.
    #[serde(default)]
    pub remove: bool,
    /// With `op: "edit_key"`: replaces action lists (`when_touch`, `while_touch`, `when_release`).
    #[serde(default)]
    pub states: Option<Vec<FunctionKeyActionListDto>>,
    /// With `op: "edit_key"`: enables or disables interlock.
    #[serde(default)]
    pub interlock_enabled: Option<bool>,
    /// With `op: "edit_key"`: interlock condition expression.
    #[serde(default)]
    pub interlock_expr: Option<String>,
    /// With `op: "edit_key"`: security group ID (`""` clears security).
    #[serde(default)]
    pub security_group_id: Option<String>,
    /// With `op: "edit_key"`: enables or disables hold delay.
    #[serde(default)]
    pub hold_delay_enabled: Option<bool>,
    /// With `op: "edit_key"`: hold delay duration in seconds.
    #[serde(default)]
    pub hold_delay: Option<i16>,
    /// With `op: "edit_illuminated"`: illuminated switch number (`1..=5`).
    #[serde(default)]
    pub switch_no: Option<i16>,
    /// With `op: "edit_illuminated"`: enable/disable lamp.
    #[serde(default)]
    pub lamp_enabled: Option<bool>,
    /// With `op: "edit_illuminated"`: lamp mode (`"alarm_group"`, `"static"`, or `"variable"`).
    #[serde(default)]
    pub lamp_mode: Option<LampModeDto>,
    /// With `op: "edit_illuminated"`: alarm group ID.
    #[serde(default)]
    pub alarm_group_id: Option<u32>,
    /// With `op: "edit_illuminated"`: alarm group name.
    #[serde(default)]
    pub alarm_group_name: Option<String>,
    /// With `op: "edit_illuminated"`: static lamp state.
    #[serde(default)]
    pub static_lamp: Option<IlluminatedSwitchLampStateDto>,
    /// With `op: "edit_illuminated"`: variable-ON lamp state.
    #[serde(default)]
    pub variable_on_lamp: Option<IlluminatedSwitchLampStateDto>,
    /// With `op: "edit_illuminated"`: variable-OFF lamp state.
    #[serde(default)]
    pub variable_off_lamp: Option<IlluminatedSwitchLampStateDto>,
    /// With `op: "edit_illuminated"`: lamp variable expression.
    #[serde(default)]
    pub lamp_variable_expr: Option<String>,
    /// With `op: "edit_illuminated"`: enable/disable switch press handling.
    #[serde(default)]
    pub switch_enabled: Option<bool>,
    /// With `op: "edit_illuminated"`: link switch press to a function key.
    #[serde(default)]
    pub link_to_function_key: Option<bool>,
    /// With `op: "edit_illuminated"`: linked function key name (e.g. `"F1"`, `"System"`).
    #[serde(default)]
    pub linked_key: Option<String>,
    /// With `op: "edit_illuminated"`: linked function key modifiers.
    #[serde(default)]
    pub linked_key_modifiers: Option<FunctionKeyModifiersDto>,
    /// With `op: "edit_illuminated"`: panel ID to navigate to on press.
    #[serde(default)]
    pub change_panel_id: Option<u32>,
    /// With `op: "edit_illuminated"`: panel name to navigate to on press.
    #[serde(default)]
    pub change_panel_name: Option<String>,
    /// With `op: "edit_illuminated"`: alarm operation on press.
    #[serde(default)]
    pub alarm_operation: Option<AlarmSwitchOperationDto>,
    /// With `op: "edit_illuminated"`: target Alarm Summary object name.
    #[serde(default)]
    pub alarm_summary_name: Option<String>,
}

/// Request for `vdz_function_keys`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzFunctionKeysRequest {
    /// Absolute path to the `.vdz` (or `.SwxCF` for list operations).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target name (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    #[serde(flatten)]
    pub spec: FunctionKeysSpec,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and preview changes without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_function_keys`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VdzFunctionKeysResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub op: FunctionKeysOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_keys: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_key: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub illuminated_switches: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_illuminated: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ============================================================================
// P2 #5c: Target Peripherals (`vdz_peripherals` + `VdzBatchStep::Peripherals`)
// ============================================================================

/// Operation for `vdz_peripherals` and `VdzBatchStep::Peripherals`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PeripheralsOp {
    Read,
    Edit,
}

/// Backlight brightness mode (`MainDocumentData`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BacklightBrightnessModeDto {
    Standard,
    ExtendedDimming,
}

/// USB keyboard layout language (`MainDocumentData`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UsbKeyboardLanguageDto {
    English,
    Japanese,
    French,
    German,
    Italian,
    Spanish,
    SimplifiedChinese,
    Portuguese,
    TraditionalChinese,
}

/// DST transition schedule type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DstAdjustmentTypeDto {
    Rule,
    Date,
}

/// DST rule week-of-month selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DstWeekRuleDto {
    First,
    Second,
    Third,
    Fourth,
    Last,
}

/// Daylight Saving Time rule parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DstRuleConfigDto {
    #[serde(default)]
    pub adjustment_type_raw: i16,
    #[serde(default)]
    pub adjustment_type: Option<DstAdjustmentTypeDto>,
    #[serde(default)]
    pub begin_rule_raw: i16,
    #[serde(default)]
    pub begin_rule: Option<DstWeekRuleDto>,
    pub begin_day_of_week: i16,
    pub begin_day: i16,
    pub begin_month: i16,
    pub begin_hour: i16,
    pub begin_minute: i16,
    #[serde(default)]
    pub end_rule_raw: i16,
    #[serde(default)]
    pub end_rule: Option<DstWeekRuleDto>,
    pub end_day_of_week: i16,
    pub end_day: i16,
    pub end_month: i16,
    pub end_hour: i16,
    pub end_minute: i16,
    #[serde(default)]
    pub dst_bias_raw: i32,
    pub amount_of_time_min: i32,
}

/// Partial edits for Backlight, TimeZone/DST, and USB/Touch input peripherals (`MainDocumentData`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BacklightTimeZoneEditsDto {
    #[serde(default)]
    pub backlight_saver_enabled: Option<bool>,
    #[serde(default)]
    pub backlight_timeout_minutes: Option<u32>,
    #[serde(default)]
    pub backlight_color_control_enabled: Option<bool>,
    #[serde(default)]
    pub backlight_color_expression: Option<String>,
    #[serde(default)]
    pub backlight_brightness_mode: Option<BacklightBrightnessModeDto>,
    /// Minutes west of UTC (`UTC-03:00` => `+180`, `UTC+01:00` => `-60`).
    #[serde(default)]
    pub timezone_bias_minutes: Option<i32>,
    #[serde(default)]
    pub timezone_display_text: Option<String>,
    #[serde(default)]
    pub auto_adjust_clock: Option<bool>,
    #[serde(default)]
    pub dst: Option<DstRuleConfigDto>,
    #[serde(default)]
    pub usb_keyboard_enabled: Option<bool>,
    #[serde(default)]
    pub usb_keyboard_language: Option<UsbKeyboardLanguageDto>,
    #[serde(default)]
    pub usb_mouse_enabled: Option<bool>,
    #[serde(default)]
    pub usb_mouse_auto_hide_sec: Option<u16>,
    #[serde(default)]
    pub panel_touch_enabled: Option<bool>,
}

/// SMTP server configuration entry (`EmailManager`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EmailServerConfigDto {
    #[serde(default)]
    pub server_id: i32,
    pub address: String,
    #[serde(default = "default_smtp_port")]
    pub port: i32,
    #[serde(default)]
    pub auth_enabled: bool,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub reply_address: String,
    #[serde(default = "default_retry_count")]
    pub retry_count: i32,
    #[serde(default = "default_time_before_retry")]
    pub time_before_retry: i32,
    #[serde(default)]
    pub is_selected: bool,
}

fn default_smtp_port() -> i32 {
    25
}
fn default_retry_count() -> i32 {
    3
}
fn default_time_before_retry() -> i32 {
    60
}

/// Email recipient / distribution group entry (`EmailManager`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EmailGroupConfigDto {
    #[serde(default)]
    pub email_id: i32,
    #[serde(default)]
    pub server_id: i32,
    pub alias_name: String,
    pub email_address: String,
}

/// Partial edits for `EmailManager/EmailManager`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EmailConfigEditsDto {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub selected_server_id: Option<i32>,
    #[serde(default)]
    pub servers: Option<Vec<EmailServerConfigDto>>,
    #[serde(default)]
    pub groups: Option<Vec<EmailGroupConfigDto>>,
}

/// Printer driver type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrinterTypeDto {
    EpsonEscp,
    Text,
    Pcl,
    Epson4,
    Epson6,
    WinDefault,
    HpPcl3,
}

/// Serial printer parity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrinterParityDto {
    None,
    Odd,
    Even,
    Mark,
    Space,
}

/// Serial printer stop bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrinterStopBitsDto {
    One,
    OnePointFive,
    Two,
}

/// Serial printer flow control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrinterFlowControlDto {
    DtrDsr,
    XonXoff,
    RtsCts,
    None,
    DtrCts,
}

/// Printer paper size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaperSizeDto {
    A4,
    Letter,
}

/// Printer paper orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaperOrientationDto {
    Portrait,
    Landscape,
}

/// Partial edits for `PrimaryTarget/Document` Printer configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PrinterConfigEditsDto {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub printer_type: Option<PrinterTypeDto>,
    #[serde(default)]
    pub port: Option<String>,
    #[serde(default)]
    pub baud_rate: Option<u32>,
    #[serde(default)]
    pub data_length: Option<u32>,
    #[serde(default)]
    pub parity: Option<PrinterParityDto>,
    #[serde(default)]
    pub stop_bits: Option<PrinterStopBitsDto>,
    #[serde(default)]
    pub flow_control: Option<PrinterFlowControlDto>,
    #[serde(default)]
    pub ip_address: Option<String>,
    #[serde(default)]
    pub port_number: Option<u32>,
    #[serde(default)]
    pub timeout: Option<u32>,
    #[serde(default)]
    pub host_name: Option<String>,
    #[serde(default)]
    pub user_name: Option<String>,
    #[serde(default)]
    pub printer_name: Option<String>,
    #[serde(default)]
    pub printer_uri: Option<String>,
    #[serde(default)]
    pub orientation: Option<PaperOrientationDto>,
    #[serde(default)]
    pub paper_size: Option<PaperSizeDto>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub top_margin: Option<u32>,
    #[serde(default)]
    pub bottom_margin: Option<u32>,
    #[serde(default)]
    pub transmit_delay: Option<u32>,
}

/// Shared Target Peripherals payload (flattened into `VdzPeripheralsRequest` and boxed in `VdzBatchStep::Peripherals`).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct PeripheralsSpec {
    /// Operation: `"read"` or `"edit"`.
    pub op: PeripheralsOp,
    /// With `op: "edit"`: partial edits to Backlight, TimeZone/DST, and USB/Touch input peripherals.
    #[serde(default)]
    pub backlight_timezone: Option<BacklightTimeZoneEditsDto>,
    /// With `op: "edit"`: partial edits to SMTP servers and email recipient groups.
    #[serde(default)]
    pub email: Option<EmailConfigEditsDto>,
    /// With `op: "edit"`: partial edits to target Printer configuration.
    #[serde(default)]
    pub printer: Option<PrinterConfigEditsDto>,
}

/// Request for `vdz_peripherals`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPeripheralsRequest {
    /// Absolute path to the `.vdz` (or `.SwxCF` for `op: "read"`).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target name (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    #[serde(flatten)]
    pub spec: PeripheralsSpec,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and preview changes without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_peripherals`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VdzPeripheralsResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub op: PeripheralsOp,
    pub backlight_timezone: serde_json::Value,
    pub email: serde_json::Value,
    pub printer: serde_json::Value,
    pub forms: serde_json::Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}
