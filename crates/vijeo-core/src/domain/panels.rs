use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{default_true, ProjectId};

/// Action from Vijeo's report (global or panel-scoped).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ActionInfo {
    pub target: String,
    /// Action number in the report.
    pub index: Option<u32>,
    /// Trigger as formatted in the report (`Conditional - On Data Change, Var`).
    pub trigger: String,
    pub description: Option<String>,
    /// Interlock condition.
    pub interlock: Option<String>,
    /// Body kind (`Script`, …).
    pub kind: Option<String>,
    /// Script code or operations, in plain text.
    pub body: Option<String>,
}

/// Panel from the panel report.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PanelReport {
    pub target: String,
    /// Report group: `Base Panels`, `Master Panels`…
    pub group: String,
    pub name: String,
    /// Path within the group (`Folder\Panel`).
    pub path: String,
    /// Path from `vdz_panel_list` (`BP:\...`), base panels only.
    pub panel_ref: Option<String>,
    pub actions: Vec<ActionInfo>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PanelRef {
    /// Path as returned by Vijeo: `BP:\Start`, `BP:\Folder\Panel`.
    pub path: String,
}

/// Target screen read from the `.vdz` (`vdz_panel_list`).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ScreenInfo {
    pub target: String,
    /// `Base Panels`, `Master Panels`, or `Popup Windows`.
    pub group: String,
    /// Path within the group: `Folder\Panel`; for popup windows, `Window\Panel`.
    pub path: String,
    pub name: String,
    /// PanelID: the Navigator number (`21` in `21: RFID_1`) and the ID used by "Change Panel". Popup window
    /// panels start at 10001 and master panels start at 1000001.
    pub number: u32,
    /// Path for `project_goto` and screen tools (`BP:\Folder\Panel`), base panels only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_ref: Option<String>,
    /// Enclosing popup window and its WindowID (`1` in `1: ComErrorCodes`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_number: Option<u32>,
    /// Popup window width in pixels (popup windows only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_width: Option<u32>,
    /// Popup window height in pixels (popup windows only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_height: Option<u32>,
    /// Top-level objects (a group counts as one).
    pub objects: usize,
}

/// Newly created base panel or popup window from `panel_create`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CreatedPanel {
    /// Path as in `vdz_panel_list` (`BP:\Motors`); for a popup window, its name.
    pub path: String,
    pub name: String,
    /// PanelID assigned by Vijeo (next available): the "Change Panel" and Navigator number (`5: Motors`). For a
    /// popup window, its WindowID (`2: Alerts`).
    pub panel_id: u32,
}

/// Screen kind: a base panel, a popup window, or a master panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PanelKind {
    #[default]
    Base,
    Popup,
    Master,
}

/// Screen renamed by `panel_rename`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct RenamedPanel {
    pub target: String,
    pub kind: PanelKind,
    /// Previous path (`BP:\Folder\Panel`; for popups, `Folder\Window`).
    pub old_path: String,
    /// New path, in the same format.
    pub path: String,
    pub name: String,
    /// Navigator PanelID (base panels) or WindowID (popups), which does not change: actions opening it remain valid.
    pub id: u32,
    pub notes: Vec<String>,
}

/// Screen deleted by `panel_delete`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct DeletedPanel {
    pub target: String,
    pub kind: PanelKind,
    pub path: String,
    /// References to the screen left without a target (change-panel or open-popup actions, initial panel,
    /// security, etc.): `project_build` reports Error 2010 "invalid selection" on each. Empty if none.
    pub dangling_references: Vec<String>,
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- panel objects

/// Object on a panel (or inside a Toolchest part), read from its binary serialization.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PanelObject {
    /// Path used to reference it in `panel_edit`: enclosing group names and its own name, separated by `/`
    /// (`GroupObject03/CmdFwdYellow`). A bare name works if unique in the panel.
    pub path: String,
    pub name: String,
    /// Object type (Vijeo COM class): `Switch`, `Text`, `RoundRect` (rectangle), `Group` (group or smart object)…
    pub kind: String,
    /// Position and size in pixels, absolute on the panel (XML gives group children relative to the group).
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    /// Strings from the object's own data (labels, language name, fonts…), excluding variable references.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub strings: Vec<String>,
    /// Referenced variables (full path including folders).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<String>,
    /// Smart object (Toolchest "smart" part: date, time, login…): part ID (`SOItem` in XML).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub smart_object: Option<String>,
    /// Smart object properties (editable via `set_properties` in `panel_edit`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<SmartProperty>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<PanelObject>,
}

/// Property of a smart object.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SmartProperty {
    /// Property ID (`Property ID` in XML), used in `properties`.
    pub name: String,
    /// `variable`, `color`, `combo`, `alarm_group`, `bool`, `int`, `double`, `char`, `string`, `text`, `font`…
    /// Variables, colors, combos, alarm groups, numbers, booleans, chars, and strings are editable.
    pub kind: String,
    /// Display name in the editor, if different from the ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Value: the variable (empty if unset), `RRGGBB` color, combo value…
    pub value: String,
    /// Combos: `value "label"` options (either value or label may be passed).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PanelObjectsResult {
    pub target: String,
    /// Path from `vdz_panel_list` (`BP:\...`).
    pub panel: String,
    /// Total object count including objects inside groups.
    pub count: usize,
    pub objects: Vec<PanelObject>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// A single `panel_edit` operation. `object` is a path from `panel_objects` (`Group/Object`) or a unique bare name.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PanelEditOp {
    /// Renames the object. Vijeo does not allow duplicate names on a panel.
    Rename { object: String, new_name: String },
    /// Moves the object (and its children, if it is a group) by `dx`, `dy` pixels.
    Move { object: String, dx: i32, dy: i32 },
    /// Moves the object's top-left corner to `x`, `y` (along with its children).
    MoveTo { object: String, x: i32, y: i32 },
    /// Resizes the object while keeping its top-left corner fixed. Not supported for groups.
    Resize { object: String, width: i32, height: i32 },
    /// Set absolute integer pixel endpoints of a Line, preserving direction-dependent arrows, style and animations.
    SetLinePoints { object: String, start: [i32; 2], end: [i32; 2] },
    /// Proportionally scales an object (or the entire panel when `object` is omitted) by `(scale_x, scale_y)`
    /// relative to `(origin_x, origin_y)` (default `(0, 0)`). Handles groups recursively (refitting group bounds)
    /// and optionally scales fonts (`scale_fonts: true`) on `Text` and label-bearing widgets by `min(scale_x, scale_y)`.
    Scale {
        #[serde(default)]
        object: Option<String>,
        scale_x: f64,
        scale_y: f64,
        #[serde(default)]
        origin_x: i32,
        #[serde(default)]
        origin_y: i32,
        #[serde(default)]
        scale_fonts: bool,
    },
    /// Replaces a full text string on the object (a label, the text of a Text object) with another. `old` must
    /// match one of the `strings` from `panel_objects` exactly; line breaks use `\n`.
    SetText { object: String, old: String, new: String },
    /// Replaces `old` with `new` across strings, variable references, structured expressions (including
    /// interlock/visibility conditions such as `HMI_Local_SET == 3` → `HMI_Local_SET == 5`), and alarm group
    /// bindings (SmartObject alarm banners & AlarmSummary) on the object (or the entire panel if `object` is omitted).
    Replace {
        #[serde(default)]
        object: Option<String>,
        old: String,
        new: String,
    },
    /// Deletes the object (and its children, if it is a group). Cannot leave a group empty.
    Delete { object: String },
    /// Adds animations to the object or replaces existing ones of the same kind.
    Animate { object: String, animations: Vec<AnimationSpec> },
    /// Removes animations from the object: those in `kinds`, or all animations if `kinds` is empty.
    RemoveAnimations {
        object: String,
        #[serde(default)]
        kinds: Vec<AnimationKind>,
    },
    /// Replaces actions on a button (Switch). Omitted lists are left unchanged.
    /// At most 32 actions across events. Panel changes belong last in on_touch.
    /// For while_pressed, use word_add, word_subtract or script.
    SetActions {
        object: String,
        #[serde(default)]
        on_touch: Option<Vec<SwitchAction>>,
        #[serde(default)]
        on_release: Option<Vec<SwitchAction>>,
        #[serde(default)]
        while_pressed: Option<Vec<SwitchAction>>,
    },
    /// Changes an object's colors (`RRGGBB`; `none` = transparent). By type: Rectangle and Circle
    /// (`fill`, `line`), Line (`line`), Text (`text`, `fill` = background, `line` = border), Switch and Lamp (`on`, `off`,
    /// `text`), DataDisplay (`fill` = plate, `text`).
    SetColors {
        object: String,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        line: Option<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        on: Option<String>,
        #[serde(default)]
        off: Option<String>,
    },
    /// Updates object properties (`{id: value}`), including direct variable rebinding in-place (preserving position, size, styles, text/color resource lists, and updating OIDs + `StatusFlags`):
    /// - SmartObjects (IDs and options from `panel_objects`): variables (`Folder.Var`, empty to clear), `alarm_group`
    ///   (group name or ID), `RRGGBB` colors, combos by value or label, numbers, booleans (`true`/`false`), chars, strings.
    /// - `NativeList` (TextDisplay / MessageDisplay / ImageDisplay): `variable` (aliases `var`, `tag`, `index_variable`), `interlock`, `visibility`, `blink`, `security_group`, `text_align` / `h_align` / `v_align`.
    /// - `DataDisplay` (NumericDisplay / StringDisplay): `variable` (aliases `var`, `tag`), numeric formatting (`data_type` `integer`/`float`, `format` `dec`/`hex`/`oct`/`bin` for Integer or `fixed`/`auto`/`scientific` for Float, `whole_digits` `1..=32`, `decimal_digits` `0..=16` subject to format limits (10 total for decimal, 17 total for fixed/auto, 1..=5 decimals for scientific), `zero_suppress`, `display_zero`, `digit_grouping`), string `display_length` (`1..=300`), `text_align` / `h_align` / `v_align`, `interlock`, `visibility`, `blink`, `security_group`, `buzzer`, `input_enable`.
    /// - `Lamp` / `NStateLamp`: `variable` (2-state bit or word lamp) or `bit0`..`bit4` (N-state bit lamp), `text_align` / `h_align` / `v_align`, `visibility`, `blink`.
    /// - `BarGraph` / `Meter`: `variable`, `min`, `max`, `text_align` / `h_align` / `v_align`, `security_group`, `interlock`, `visibility`.
    /// - `TrendGraph`: `channel_1`..`channel_8` (empty disables), `variable` (when 1 active channel), `trigger_clear`, `description`, `interlock`, `visibility`.
    /// - `Switch`: `interlock`, `visibility`, `lamp`, `monitor` (variable or condition expression like `HMI_Local_SET == 5`,
    ///   empty to clear), `text_align` / `h_align` / `v_align`, `security_group`, `buzzer`, `hold_delay` (1..=60 seconds, 0 disables it, for touch actions use `set_actions`).
    ///   Offline only, `appearance_from` copies style, colors and state images from another plain Switch on the same panel, retaining labels and behavior.
    /// - `AlarmSummary`: `alarm_group`, `show_buttons`, `show_column_titles`, `double_line`.
    /// - Shapes & `Text` (`Rectangle`, `Circle`, `Line`, `Polyline`, `Polygon`, `Arc`, `Text`): `line_width` (`1..=9`), `line_style` (`solid`/`dash`/`dot`/`dash_dot`/`dash_dot_dot`/`invisible` or `0..=5`), `pattern`, `arrows`, `corner_shape`, `line_spacing`, `rotation`, `text_align` / `h_align` / `v_align` (e.g. `left`/`center`/`right`, `top`/`middle`/`bottom`).
    /// - `TouchAnimation` on shapes, images, and text: `touch_enabled`, `touch_action` / `touch_actions` (e.g. `set:Var`, `reset:Var`, `toggle:Var`, `word:Var=5`, `change_panel:Main`, `open_popup:Pop`, `close_popup:Pop`), `touch_script`, `touch_script_trigger` (`when_touch`/`while_touch`/`when_release`), `touch_condition`, `touch_buzzer`, `touch_output_buzzer`, `touch_reverse`.
    /// - Other leaf widgets with animations (e.g. `Text` with `ValueAnimation`): `variable`, numeric formatting (`data_type` `discrete`/`integer`/`real`/`string`, `format`, `whole_digits`, `decimal_digits`, `zero_suppress`, `round_off`, `display_length`), `input_status`, `interlock`, `visibility`.
    SetProperties { object: String, properties: std::collections::BTreeMap<String, String> },
    /// Moves `object` to the front of its sibling Z-order (drawn last / on top). Offline `.vdz` mode.
    BringToFront { object: String },
    /// Moves `object` to the back of its sibling Z-order (drawn first / behind others). Offline `.vdz` mode.
    SendToBack { object: String },
    /// Moves `object` one step forward in its sibling Z-order. Offline `.vdz` mode.
    MoveForward { object: String },
    /// Moves `object` one step backward in its sibling Z-order. Offline `.vdz` mode.
    MoveBackward { object: String },
    /// Groups 2 or more sibling objects into a plain `Group` container (`group_name` defaults to `GroupObject01`+). Offline `.vdz` mode.
    Group {
        objects: Vec<String>,
        #[serde(default)]
        group_name: Option<String>,
    },
    /// Ungroups a plain `Group` container, lifting its children back into the parent in Z-order (refuses `SmartObject`s). Offline `.vdz` mode.
    Ungroup { object: String },
    /// Remaps `PanelID` values in `ChangePanel`, `PopupOpen`, `PopupOpenCentered`, and `PopupClose` actions
    /// across all buttons (`Switch`) on the panel (including inside groups). Useful after cloning panels.
    RemapPanelIds {
        #[serde(deserialize_with = "deserialize_u32_map")]
        mapping: std::collections::BTreeMap<u32, u32>,
    },
    /// Links or unlinks a base panel with a master panel in `MasterPanelManagerStream` (offline only;
    /// `master_panel_id: null` unlinks the current master panel).
    SetMasterPanel {
        #[serde(default)]
        master_panel_id: Option<u32>,
    },
}

pub(super) fn deserialize_u32_map<'de, D>(deserializer: D) -> Result<std::collections::BTreeMap<u32, u32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: std::collections::BTreeMap<String, u32> = Deserialize::deserialize(deserializer)?;
    let mut out = std::collections::BTreeMap::new();
    for (k, v) in raw {
        let s = k.trim();
        let digits = s.strip_prefix('P').or_else(|| s.strip_prefix('p')).unwrap_or(s);
        let id = digits
            .parse::<u32>()
            .map_err(|_| serde::de::Error::custom(format!("invalid PanelID key: \"{k}\"")))?;
        out.insert(id, v);
    }
    Ok(out)
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct PanelEditRequest {
    pub project: ProjectId,
    pub target: String,
    /// Optional panel group (`Base Panels`, `Master Panels`, `Popup Windows`, or short aliases `base`, `master`/`model`/`template`, `popup`).
    #[serde(default)]
    pub group: Option<String>,
    /// Panel: path (`BP:\Folder\Panel`, `Folder\Panel`, `Window\Panel`, `MP:\Panel`, `PW:\Window\Panel`), unique name, popup window name (if single-panel), or PanelID (`P10001` / `10001`).
    pub panel: String,
    /// Operations, applied in order.
    pub operations: Vec<PanelEditOp>,
    /// Dry run: copies the objects, applies the operations, and returns the result without modifying the panel.
    #[serde(default)]
    pub dry_run: bool,
    /// If `true`, skips the immediate `Ctrl+S` in Vijeo to chain multiple edits without pauses (remember to save at the end).
    #[serde(default)]
    pub defer_save: bool,
    /// If `false`, omits the full panel object list from the response to save tokens.
    #[serde(default = "default_true")]
    pub return_objects: bool,
}

/// String replacement applied to an inserted object (labels, texts, variables).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct TextReplace {
    pub old: String,
    pub new: String,
}

/// Button action. Variables use their full path (`Folder.Variable`) and must exist in the project:
/// Vijeo binds them by name on paste.
#[derive(Debug, Clone, Deserialize, JsonSchema, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum SwitchAction {
    /// Sets a boolean variable to 1.
    Set { variable: String },
    /// Sets a boolean variable to 0.
    Reset { variable: String },
    /// Toggles a boolean variable.
    Toggle { variable: String },
    /// 1 while pressed, 0 on release.
    MomentaryOn { variable: String },
    /// 0 while pressed, 1 on release.
    MomentaryOff { variable: String },
    /// Writes `value` (a number or another variable name) to a numeric variable.
    WordSet { variable: String, value: String },
    /// Adds `value` to a numeric variable.
    WordAdd { variable: String, value: String },
    /// Subtracts `value` from a numeric variable.
    WordSubtract { variable: String, value: String },
    /// Switches to base panel `panel` (as in `project_goto`).
    ChangePanel { panel: String },
    /// Returns to the previous panel.
    PreviousPanel,
    /// Open the native Runtime login dialog. Credentials stay in Vijeo.
    Login,
    /// End the active Runtime session via the native LogOut operation.
    Logout,
    /// Opens popup window `popup` (its name or path under Popup Windows). With both `x` and `y`, opens at that
    /// pixel position; otherwise centered.
    OpenPopup {
        popup: String,
        #[serde(default)]
        x: Option<i32>,
        #[serde(default)]
        y: Option<i32>,
    },
    /// Closes popup window `popup` (its name or path under Popup Windows).
    ClosePopup { popup: String },
    /// Runs a Java action script using Vijeo's script API: variables (`Folder.Var.getIntValue()`,
    /// `.getFloatValue()`, `.getStringValue()`, `.write(…)`, `.X(n)`…), `Sys.…` (`setTime`, `beep`, `logout`…), `Math`,
    /// local variables, `if`, `for`… Compiled with Vijeo's compiler when applied: any error is returned with its
    /// line and column and nothing is changed. Other objects (sound, recipes, alarms, windows…) are not yet supported.
    Script { script: String },
}

/// Font for text or labels: Vijeo's bitmap (GP) fonts.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FontSize {
    /// GPFontModern6x10.
    #[default]
    Small,
    /// GPFontModern8x13.
    Medium,
    /// GPFontModern13x23.
    Large,
}

/// Horizontal alignment of text or a label.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HAlign {
    Left,
    Center,
    Right,
}

/// New object created from scratch by `panel_insert`. Colors are hex `RRGGBB` (`00FF00`).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum NewObject {
    /// Button (Switch). Default size 58×18.
    Switch {
        /// Button text (`\n` for multiple lines).
        label: String,
        /// On-touch actions, in order. Put panel navigation last. Up to 32 actions across all three events.
        #[serde(default)]
        on_touch: Vec<SwitchAction>,
        /// On-release actions. Panel changes and momentary bit operations are unavailable here.
        #[serde(default)]
        on_release: Vec<SwitchAction>,
        /// Repeat word_add, word_subtract or script while pressed.
        #[serde(default)]
        while_pressed: Vec<SwitchAction>,
        /// Boolean variable that illuminates the button lamp (`on_color`).
        #[serde(default)]
        lamp: Option<String>,
        /// Boolean variable that must be 1 for the button to respond (interlock).
        #[serde(default)]
        interlock: Option<String>,
        /// On-state button color (lamp = 1); defaults to `00FF00`.
        #[serde(default)]
        on_color: Option<String>,
        /// Off-state button color; defaults to `C0C0C0`.
        #[serde(default)]
        off_color: Option<String>,
        /// Text color; defaults to `626469`.
        #[serde(default)]
        text_color: Option<String>,
        #[serde(default)]
        font: FontSize,
        #[serde(default)]
        bold: bool,
        /// Vijeo drawing style (file in `NativeStyles\Primitive`, e.g. `Square03`, `Round01`).
        #[serde(default)]
        style: Option<String>,
        /// Beep on touch.
        #[serde(default)]
        buzzer: bool,
    },
    /// Lamp bound to a boolean variable: `on_color` when 1, `off_color` when 0. Default size 40×20.
    Lamp {
        variable: String,
        /// Static text on the lamp; or use `on_label`/`off_label`, one per state.
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        on_label: Option<String>,
        #[serde(default)]
        off_label: Option<String>,
        /// Defaults to `00FF00`.
        #[serde(default)]
        on_color: Option<String>,
        /// Defaults to `C0C0C0`.
        #[serde(default)]
        off_color: Option<String>,
        /// Text color; defaults to `000000`.
        #[serde(default)]
        text_color: Option<String>,
        #[serde(default)]
        font: FontSize,
        #[serde(default)]
        bold: bool,
        /// Shape: `blank_area` (rectangle, default), `square`, or `round` (round pilot light, no text).
        #[serde(default)]
        shape: LampShape,
    },
    /// Numeric display (`NumericDisplay`) for an integer or float variable, with optional keypad input.
    /// Default size 60×20.
    NumericDisplay {
        variable: String,
        /// Floating-point variable (Float): fixed format with `decimals` decimal places. Otherwise integer.
        #[serde(default)]
        float: bool,
        /// At least one whole digit (defaults to 5). Whole and fractional digits together must fit 10 for integer or 17 for float.
        #[serde(default)]
        digits: Option<u16>,
        /// Decimal places (defaults to 0; 2 if `float`).
        #[serde(default)]
        decimals: Option<u16>,
        /// Allow operator input (popup keypad).
        #[serde(default)]
        input: bool,
        /// With `input`: limits (a number or variable name).
        #[serde(default)]
        min: Option<String>,
        #[serde(default)]
        max: Option<String>,
        /// Plate color; defaults to `B0B0B0`.
        #[serde(default)]
        plate_color: Option<String>,
        /// Text color; defaults to `000000`.
        #[serde(default)]
        text_color: Option<String>,
        #[serde(default)]
        font: FontSize,
        #[serde(default)]
        bold: bool,
        /// Defaults to `center`.
        #[serde(default)]
        align: Option<HAlign>,
    },
    /// String display (`StringDisplay`) for a string variable. Default size 100×20.
    StringDisplay {
        variable: String,
        /// Number of characters displayed (defaults to 10).
        #[serde(default)]
        length: Option<u16>,
        #[serde(default)]
        input: bool,
        /// Plate color; defaults to `B0B0B0`.
        #[serde(default)]
        plate_color: Option<String>,
        /// Text color; defaults to `000000`.
        #[serde(default)]
        text_color: Option<String>,
        #[serde(default)]
        font: FontSize,
        #[serde(default)]
        bold: bool,
        /// Defaults to `center`.
        #[serde(default)]
        align: Option<HAlign>,
    },
    /// Static text (`Text`). Default size: auto-sized to the text and font.
    Text {
        /// `\n` for multiple lines.
        text: String,
        /// Defaults to `000000`.
        #[serde(default)]
        color: Option<String>,
        /// Background; transparent if omitted.
        #[serde(default)]
        background: Option<String>,
        /// Border; no border if omitted.
        #[serde(default)]
        border: Option<String>,
        #[serde(default)]
        font: FontSize,
        #[serde(default)]
        bold: bool,
        /// Defaults to `left`.
        #[serde(default)]
        align: Option<HAlign>,
    },
    /// Rectangle. Default size 60×40.
    Rectangle {
        /// Fill; `none` = transparent. Defaults to `9FA0A4`.
        #[serde(default)]
        fill: Option<String>,
        /// Border; `none` = no border. Defaults to `009530`.
        #[serde(default)]
        line: Option<String>,
        /// Border width in px (defaults to 2).
        #[serde(default)]
        line_width: Option<u16>,
        /// Corner radius in px (0 = square corners; defaults to 3).
        #[serde(default)]
        corner: Option<u16>,
    },
    /// Ellipse (circle if `width` = `height`). Default size 30×30.
    Ellipse {
        /// Fill; `none` = transparent. Defaults to `FF8000`.
        #[serde(default)]
        fill: Option<String>,
        /// Border; `none` = no border. Defaults to `FFFFFF`.
        #[serde(default)]
        line: Option<String>,
        #[serde(default)]
        line_width: Option<u16>,
    },
    /// Line from (`x`, `y`) to (`end_x`, `end_y`), in panel coordinates (without `width`/`height`).
    Line {
        end_x: i32,
        end_y: i32,
        /// Defaults to `009431`.
        #[serde(default)]
        color: Option<String>,
        /// Defaults to 2.
        #[serde(default)]
        width: Option<u16>,
        /// Arrowheads: `none` (default), `start`, `end`, or `both`.
        #[serde(default)]
        arrows: Option<Arrows>,
    },
    /// Bar graph (`BarGraph`) for an analog variable. Default size 60×160 (vertical) or 200×60 (horizontal).
    BarGraph {
        /// Displayed analog variable (full path `Folder.Variable`).
        variable: String,
        /// Floating-point variable (Float); if `false` (default), integer.
        #[serde(default)]
        float: bool,
        /// Scale minimum value (number or variable name; defaults to `"0"`).
        #[serde(default)]
        min: Option<String>,
        /// Scale maximum value (number or variable name; defaults to `"100"`).
        #[serde(default)]
        max: Option<String>,
        /// Bar growth direction: `up` (default), `down`, `left`, or `right`.
        #[serde(default)]
        direction: BarDirection,
        /// Bar color; defaults to `0000FF`.
        #[serde(default)]
        fill_color: Option<String>,
        /// Plate/background color; defaults to `FFFFFF`.
        #[serde(default)]
        back_color: Option<String>,
        /// Frame/line color; defaults to `707070`.
        #[serde(default)]
        line_color: Option<String>,
        /// Scale color; defaults to `000000`.
        #[serde(default)]
        scale_color: Option<String>,
        /// Major scale divisions (defaults to 10).
        #[serde(default)]
        major_divisions: Option<u16>,
        /// Minor scale divisions (defaults to 2).
        #[serde(default)]
        minor_divisions: Option<u16>,
        /// Bar width percentage (defaults to 50).
        #[serde(default)]
        bar_width_pct: Option<u16>,
        /// Unsupported. Omit this field and configure alarm thresholds in Designer.
        #[serde(default)]
        alarm_low: Option<u16>,
        /// Unsupported. Omit this field and configure alarm thresholds in Designer.
        #[serde(default)]
        alarm_high: Option<u16>,
        /// Native style name (defaults to `BarGraph_0001`).
        #[serde(default)]
        style_name: Option<String>,
    },
    /// Needle gauge (`Meter`) for an analog variable. Default size 160×160.
    Meter {
        /// Displayed analog variable (full path `Folder.Variable`).
        variable: String,
        /// Floating-point variable (Float); if `false` (default), integer.
        #[serde(default)]
        float: bool,
        /// Scale minimum value (number or variable name; defaults to `"0"`).
        #[serde(default)]
        min: Option<String>,
        /// Scale maximum value (number or variable name; defaults to `"100"`).
        #[serde(default)]
        max: Option<String>,
        /// Dial start angle in degrees (defaults to 225).
        #[serde(default)]
        start_angle: Option<u16>,
        /// Dial end angle in degrees (defaults to 315).
        #[serde(default)]
        end_angle: Option<u16>,
        /// Major scale divisions (defaults to 10).
        #[serde(default)]
        major_divisions: Option<u8>,
        /// Minor scale divisions (defaults to 2).
        #[serde(default)]
        minor_divisions: Option<u8>,
        /// Needle color; defaults to `0000FF`.
        #[serde(default)]
        needle_color: Option<String>,
        /// Scale color; defaults to `000000`.
        #[serde(default)]
        scale_color: Option<String>,
        /// Plate/background color; defaults to `FFFFFF`.
        #[serde(default)]
        back_color: Option<String>,
        /// Frame color; defaults to `707070`.
        #[serde(default)]
        frame_color: Option<String>,
        /// Native style name (defaults to `Meter_0002`).
        #[serde(default)]
        style_name: Option<String>,
    },
    /// Elliptical arc (`Arc`). Default size 80×80.
    Arc {
        /// Start angle in degrees (defaults to 0.0).
        #[serde(default)]
        start_angle: Option<f64>,
        /// End angle in degrees (defaults to 180.0).
        #[serde(default)]
        end_angle: Option<f64>,
        /// Line color; defaults to `FFFFFF`.
        #[serde(default)]
        line_color: Option<String>,
        /// Line pattern background color; defaults to `000000`.
        #[serde(default)]
        back_color: Option<String>,
        /// Line width in px (defaults to 1.0).
        #[serde(default)]
        line_width: Option<f64>,
        /// Line style (0 = solid, default).
        #[serde(default)]
        line_style: Option<u32>,
    },
    /// Polyline (`Polyline`) defined by vertices in absolute panel coordinates (without `width`/`height`).
    Polyline {
        /// `(x, y)` vertices in panel coordinates (at least 2).
        points: Vec<(f64, f64)>,
        /// Line color; defaults to `009431`.
        #[serde(default)]
        line_color: Option<String>,
        /// Line pattern background color; defaults to `000000`.
        #[serde(default)]
        back_color: Option<String>,
        /// Line width in px (defaults to 2.0).
        #[serde(default)]
        line_width: Option<f64>,
        /// Line style (0 = solid, default).
        #[serde(default)]
        line_style: Option<u32>,
        /// Arrowheads: `none` (default), `start`, `end`, or `both`.
        #[serde(default)]
        arrows: Option<Arrows>,
    },
    /// Closed polygon (`Polygon`) defined by vertices in absolute panel coordinates (without `width`/`height`).
    Polygon {
        /// `(x, y)` vertices in panel coordinates (at least 3).
        points: Vec<(f64, f64)>,
        /// Fill color; `none` = transparent. Defaults to `9FA0A4`.
        #[serde(default)]
        fill_color: Option<String>,
        /// Border color; `none` = no border. Defaults to `009530`.
        #[serde(default)]
        line_color: Option<String>,
        /// Pattern background color; defaults to `000000`.
        #[serde(default)]
        back_color: Option<String>,
        /// Border width in px (defaults to 2.0).
        #[serde(default)]
        line_width: Option<f64>,
        /// Line style (0 = solid, default).
        #[serde(default)]
        line_style: Option<u32>,
        /// Fill pattern (1 = solid, default).
        #[serde(default)]
        pattern: Option<u16>,
    },
    /// Trend graph (`TrendGraph`) with 1 to 8 variable channels. Default size 400×240.
    /// Vijeo 6.3 note: `TrendGraph` always reads logged values (Data Logging), so each channel variable
    /// must be assigned a `logging_group` (e.g. `LoggingGroup1`) or `project_build` will report `Error 1392`.
    TrendGraph {
        /// Active channels (1 to 8 variables).
        channels: Vec<TrendChannelSpec>,
        /// Data axis minimum value (defaults to `0.0`).
        #[serde(default)]
        min: Option<f64>,
        /// Data axis maximum value (defaults to `100.0`).
        #[serde(default)]
        max: Option<f64>,
        /// Number of visible samples. The default horizontal layout reserves 38 pixels and defaults to at most 480 samples.
        #[serde(default)]
        num_samples: Option<u16>,
        /// Scroll step in samples (defaults to 10).
        #[serde(default)]
        scroll: Option<u16>,
        /// Plate background color (`RRGGBB`; defaults to `000000`).
        #[serde(default)]
        plate_color: Option<String>,
        /// Border color (`RRGGBB`; defaults to `FFFFFF`).
        #[serde(default)]
        border_color: Option<String>,
        /// Optional graph description, up to 255 UTF-16 units.
        #[serde(default)]
        description: Option<String>,
    },
    /// Alarm summary viewer (`AlarmSummary`). Default size 400×200.
    AlarmSummary {
        /// Alarm group to bind (e.g. `AlarmGroup1`; if omitted offline, uses the target's first group).
        #[serde(default)]
        alarm_group: Option<String>,
        /// Show acknowledge/navigation buttons (`true` by default).
        #[serde(default = "default_true")]
        show_buttons: bool,
        /// Show column header row (`true` by default).
        #[serde(default = "default_true")]
        show_column_titles: bool,
        /// Row mode: `false` = single line (default), `true` = double line.
        #[serde(default)]
        double_line: bool,
        /// Alarm area background color (`RRGGBB`; defaults to `FFFFFF`).
        #[serde(default)]
        back_color: Option<String>,
        /// Column title text color (`RRGGBB`; defaults to `FFFFFF`).
        #[serde(default)]
        title_text_color: Option<String>,
        /// Column title background color (`RRGGBB`; defaults to `000000`).
        #[serde(default)]
        title_back_color: Option<String>,
        /// Active alarm background color (`RRGGBB`; defaults to `C0C0C0`).
        #[serde(default)]
        active_back_color: Option<String>,
        /// Unacknowledged alarm background color (`RRGGBB`; defaults to `01FF01`).
        #[serde(default)]
        unack_back_color: Option<String>,
        /// Font for titles and messages.
        #[serde(default)]
        font: FontSize,
        #[serde(default)]
        bold: bool,
    },
    /// Multi-state message display (`NativeList` `MessageDisplay`). Default size 120×30.
    MessageDisplay {
        /// Bound integer/discrete index variable (`Folder.Var`).
        variable: String,
        /// Number of configured states (`1..=255`, default `2`).
        #[serde(default = "default_two_u16")]
        num_states: u16,
        /// Text resource library name (`TextResourceID`).
        #[serde(default)]
        text_resource_id: String,
        /// Color resource library name (`ColorResourceID`).
        #[serde(default)]
        color_resource_id: String,
        /// Native style name (defaults to `"DD00001"`).
        #[serde(default)]
        style_name: Option<String>,
        /// Horizontal alignment (`0` Left, `1` Center [default], `2` Right).
        #[serde(default = "default_one_u8")]
        h_align: u8,
        /// Vertical alignment (`0` Top, `1` Middle [default], `2` Bottom).
        #[serde(default = "default_one_u8")]
        v_align: u8,
        /// Input mode (`0` disabled [default], `1..=6` keypad/rollover mode).
        #[serde(default)]
        input_mode: u8,
        /// Optional hold delay in seconds (`1..=60`).
        #[serde(default)]
        hold_delay: Option<u16>,
        /// Optional visibility condition expression.
        #[serde(default)]
        visibility: Option<String>,
        /// Optional interlock condition expression.
        #[serde(default)]
        interlock: Option<String>,
        /// Optional blink condition expression and speed (`0` Fast, `1` Slow).
        #[serde(default)]
        blink: Option<(String, u16)>,
        /// Beep on touch (`true` by default).
        #[serde(default = "default_true")]
        touch_sound: bool,
        /// Hide widget when variable value is invalid (`false` by default).
        #[serde(default)]
        invisible_when_invalid: bool,
        /// Security group name (empty = none).
        #[serde(default)]
        security_group: String,
    },
    /// Multi-state image display (`NativeList` `ImageDisplay`). Default size 60×60.
    ImageDisplay {
        /// Bound integer/discrete index variable (`Folder.Var`).
        variable: String,
        /// Number of configured states (`1..=255`, default `2`).
        #[serde(default = "default_two_u16")]
        num_states: u16,
        /// Image resource library name (`ImageResourceID`).
        #[serde(default)]
        image_resource_id: String,
        /// Optional on-disk image stream IDs.
        #[serde(default)]
        disk_image_ids: Vec<u32>,
        /// Trailing `u32` for on-disk `ImageDisplay` (defaults to `0`).
        #[serde(default)]
        disk_image_extra: u32,
        /// Native style name (defaults to `"DD00001"`).
        #[serde(default)]
        style_name: Option<String>,
        /// Horizontal alignment (`0` Left, `1` Center [default], `2` Right).
        #[serde(default = "default_one_u8")]
        h_align: u8,
        /// Vertical alignment (`0` Top, `1` Middle [default], `2` Bottom).
        #[serde(default = "default_one_u8")]
        v_align: u8,
        /// Input mode (`0` disabled [default], `1..=6` keypad/rollover mode).
        #[serde(default)]
        input_mode: u8,
        /// Optional hold delay in seconds (`1..=60`).
        #[serde(default)]
        hold_delay: Option<u16>,
        /// Optional visibility condition expression.
        #[serde(default)]
        visibility: Option<String>,
        /// Optional interlock condition expression.
        #[serde(default)]
        interlock: Option<String>,
        /// Optional blink condition expression and speed (`0` Fast, `1` Slow).
        #[serde(default)]
        blink: Option<(String, u16)>,
        /// Beep on touch (`true` by default).
        #[serde(default = "default_true")]
        touch_sound: bool,
        /// Hide widget when variable value is invalid (`false` by default).
        #[serde(default)]
        invisible_when_invalid: bool,
        /// Security group name (empty = none).
        #[serde(default)]
        security_group: String,
    },
}

fn default_two_u16() -> u16 {
    2
}

fn default_one_u8() -> u8 {
    1
}

/// Channel specification for `TrendGraph` (1..=8 channels).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrendChannelSpec {
    /// Variable displayed on the channel (full path `Folder.Variable`).
    pub variable: String,
    /// Line color (`RRGGBB`; defaults to the standard palette by channel index).
    #[serde(default)]
    pub color: Option<String>,
    /// Per-channel minimum value (defaults to the graph's `min` or `0.0`).
    #[serde(default)]
    pub min: Option<f64>,
    /// Per-channel maximum value (defaults to the graph's `max` or `100.0`).
    #[serde(default)]
    pub max: Option<f64>,
    /// Line width in pixels (defaults to `1.0`).
    #[serde(default)]
    pub line_width: Option<f64>,
}

/// Growth direction of a `BarGraph`.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum BarDirection {
    Left,
    Right,
    #[default]
    Up,
    Down,
}

/// Lamp shape (Vijeo drawing style).
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LampShape {
    /// Rectangle with text ("BlankArea").
    #[default]
    BlankArea,
    /// Raised square with text ("Square70").
    Square,
    /// Round pilot light, no text ("Round04").
    Round,
}

/// Line arrowheads.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Arrows {
    None,
    Start,
    End,
    Both,
}

/// Which color a color animation changes.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ColorPart {
    /// Fill (on a Text object, the text color).
    #[default]
    Fill,
    /// Border or line.
    Line,
    /// Background (pattern background; on a Text object, the box background).
    Background,
}

/// Object animation (matching Vijeo's Animation tab). Variables use their full path
/// (`Folder.Variable`). An object has at most one animation of each kind: `visibility` and `blink`
/// share the visibility slot.
#[derive(Debug, Clone, Deserialize, JsonSchema, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AnimationSpec {
    /// Visible while the boolean variable is 1 (or 0 with `invert`).
    Visibility {
        variable: String,
        #[serde(default)]
        invert: bool,
    },
    /// Blinks while the boolean variable is 1.
    Blink {
        variable: String,
        #[serde(default)]
        fast: bool,
    },
    /// Changes a color based on a boolean variable: `on_color` when 1, `off_color` when 0 (`RRGGBB`; `none` =
    /// transparent).
    Color {
        variable: String,
        on_color: String,
        off_color: String,
        #[serde(default)]
        part: ColorPart,
    },
    /// Fills the object based on a variable's value: `min` empty, `max` full.
    Fill {
        variable: String,
        min: f64,
        max: f64,
        /// `up` (from bottom, default) or `right` (from left).
        #[serde(default)]
        direction: FillDirection,
    },
    /// Moves the object based on a variable's value: at `min` it stays in place; at `max` it is shifted by
    /// `dx`, `dy` pixels.
    Position {
        variable: String,
        min: f64,
        max: f64,
        #[serde(default)]
        dx: i32,
        #[serde(default)]
        dy: i32,
    },
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FillDirection {
    #[default]
    Up,
    Right,
}

/// Animation kind (for removal via `panel_edit`).
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnimationKind {
    Visibility,
    Color,
    Fill,
    Position,
    Size,
    Rotate,
    Value,
}

/// Object inserted by `panel_insert`: a Toolchest part, an object from another panel (`from_panel`),
/// a local image file (`image_path`, offline), objects from another `.vdz` (`from_vdz` + `from_panel`, offline),
/// or a new object (`create`).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct PanelInsertItem {
    /// New object created from scratch.
    #[serde(default)]
    pub create: Option<NewObject>,
    /// Local PNG, JPEG, or BMP image file on disk to embed as a Vijeo `Image` widget (offline mode).
    #[serde(default)]
    pub image_path: Option<PathBuf>,
    /// Source `.vdz` or `.SwxCF` file path for cross-VDZ object copy (offline mode; use with `from_panel`, and optionally `object`/`objects`, `from_vdz_target`, `from_vdz_group`).
    #[serde(default)]
    pub from_vdz: Option<PathBuf>,
    /// With `from_vdz`: source target name (optional if the source `.vdz` has only one target).
    #[serde(default)]
    pub from_vdz_target: Option<String>,
    /// With `from_vdz`: source panel group (`"base"`, `"popup"`, `"master"`, optional).
    #[serde(default)]
    pub from_vdz_group: Option<String>,
    /// With `create` or `image_path`: size in pixels (defaults to each type's default size or image native size; with `image_path`, specifying only one preserves aspect ratio).
    #[serde(default)]
    pub width: Option<i32>,
    #[serde(default)]
    pub height: Option<i32>,
    /// Boolean variable controlling visibility (hidden when 0). On buttons it sets the button's own visibility;
    /// on other objects it adds a visibility animation.
    #[serde(default)]
    pub visibility: Option<String>,
    /// Animations on the inserted object (replacing any existing animation of the same kind).
    #[serde(default)]
    pub animations: Vec<AnimationSpec>,
    /// Toolchest part (online `project` mode): `id` from `toolchest_list` (`Library\PartNNN`) or `Library\<object name>`.
    #[serde(default)]
    pub toolchest: Option<String>,
    /// Offline Toolchest part (offline `path` mode): addressable path (`...\TCParts.tcp#PartNNN`), standalone `.bin`,
    /// or `Category\PartName` / `Category\PartNNN` query resolved via installed Vijeo 6.3 Toolchest libraries.
    #[serde(default)]
    pub toolchest_part: Option<String>,
    /// With `toolchest_part`: variable and property bindings (`{param_id: value}`) applied during offline Toolchest insertion.
    #[serde(default)]
    pub bindings: std::collections::BTreeMap<String, String>,
    /// Source panel (in the same target, or in `from_vdz` when `from_vdz` is set) from which object(s) are copied.
    #[serde(default)]
    pub from_panel: Option<String>,
    /// With `from_panel`: single object path on that panel (`panel_objects`).
    #[serde(default)]
    pub object: Option<String>,
    /// With `from_vdz` + `from_panel`: multiple object paths/names to copy (omit both `object` and `objects` to copy ALL top-level objects from the source panel).
    #[serde(default)]
    pub objects: Vec<String>,
    /// Top-left corner on the destination panel (or `(dx, dy)` offset when using `from_vdz`; defaults to `0`).
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    /// Name of the inserted object (if already taken on the panel, Vijeo assigns another).
    #[serde(default)]
    pub name: Option<String>,
    /// String replacements (like `replace` in `panel_edit`), e.g. to change a Switch's variable.
    #[serde(default)]
    pub replace: Vec<TextReplace>,
    /// With `toolchest`, if the part is a smart object: its `{id: value}` properties, like `set_properties` in
    /// `panel_edit` (without them, variables remain empty and `project_build` reports Error 4336).
    #[serde(default)]
    pub properties: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct PanelInsertRequest {
    pub project: ProjectId,
    pub target: String,
    /// Optional panel group (`Base Panels`, `Master Panels`, `Popup Windows`, or short aliases `base`, `master`/`model`/`template`, `popup`).
    #[serde(default)]
    pub group: Option<String>,
    /// Destination panel (base, popup, or master/model panel; same format as `panel_edit`).
    pub panel: String,
    pub items: Vec<PanelInsertItem>,
    /// If `true`, skips the immediate `Ctrl+S` in Vijeo to chain multiple insertions without pauses.
    #[serde(default)]
    pub defer_save: bool,
    /// If `false`, omits the full panel object list from the response to save tokens.
    #[serde(default = "default_true")]
    pub return_objects: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PanelChangeResult {
    pub target: String,
    /// Panel group (`Base Panels`, `Master Panels`, or `Popup Windows`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub panel: String,
    /// Whether changes were applied (`false` on `dry_run`).
    pub applied: bool,
    /// Actions performed, in order.
    pub changes: Vec<String>,
    /// Resulting panel objects (with `dry_run`, preview of the result).
    pub objects: Vec<PanelObject>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Part from the installation's Toolchest.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ToolchestPart {
    /// For `panel_insert`: `Library\PartNNN`.
    pub id: String,
    /// Library folder inside `Toolchest` (`Graph\BarGraph\Vertical`).
    pub library: String,
    /// Names of the top-level objects in the part.
    pub name: String,
    /// Distinct object types contained in the part.
    pub kinds: Vec<String>,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ToolchestLibrary {
    pub library: String,
    pub parts: usize,
}

#[derive(Debug, Clone, Deserialize, JsonSchema, Default)]
pub struct ToolchestFilter {
    /// Only libraries whose folder contains this text (case-insensitive). With neither `library` nor `text`,
    /// lists libraries rather than parts.
    #[serde(default)]
    pub library: Option<String>,
    /// Only parts whose name, kind, or library contains this text.
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ToolchestResult {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub libraries: Vec<ToolchestLibrary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<ToolchestPart>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- offline panel lifecycle (.vdz)

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelCreateRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    /// `base` (default: empty base panel) or `popup` (new popup window with empty inner `Panel1`).
    #[serde(default)]
    pub kind: PanelKind,
    pub name: String,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelCloneRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    /// Panel group: `"Base Panels"` (default), `"Popup Windows"`, or `"Master Panels"`.
    #[serde(default)]
    pub group: Option<String>,
    pub source_panel: String,
    pub new_name: String,
    #[serde(default)]
    pub dest_folder: Option<String>,
    #[serde(default)]
    pub empty: bool,
    /// Explicit `PanelID` for the cloned panel (if omitted, assigns the next free ID).
    #[serde(default)]
    pub panel_id: Option<u32>,
    /// For base panels: `PanelID` of the master panel to link in `MasterPanelManagerStream`.
    #[serde(default)]
    pub master_panel_id: Option<u32>,
    /// Old to new native panel IDs for navigation actions. Java text is unchanged.
    #[serde(default, deserialize_with = "deserialize_u32_map")]
    pub panel_id_map: std::collections::BTreeMap<u32, u32>,
    /// Omit OnOpen Java scripts from the clone. Defaults to preserving them.
    #[serde(default)]
    pub skip_on_open_scripts: bool,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelRenameRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    /// Optional kind (`base` or `popup`). When `Some(PanelKind::Popup)` and `panel` has no `\`/`/` separator,
    /// explicitly renames the popup window itself (including multi-panel, 0-panel, or unnamed/corrupt windows).
    #[serde(default)]
    pub kind: Option<PanelKind>,
    /// `Base Panels`, `Master Panels`, or `Popup Windows` (optional).
    #[serde(default)]
    pub group: Option<String>,
    pub panel: String,
    pub new_name: String,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelDeleteRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    pub panel: String,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelFolderCreateRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    pub folder: String,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelFolderRenameRequest {
    /// Absolute path to the `.vdz` file (offline).
    pub path: PathBuf,
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Panel group: `"Base Panels"` (default), `"Master Panels"`, or `"Popup Windows"` (or aliases `base`, `master`, `popup`).
    #[serde(default)]
    pub group: Option<String>,
    /// Current folder path (`Folder`, `Parent\Child`, or for popups `Window\Folder` / `Window\Folder0`).
    /// Each segment matches either the decoded folder name or its CFB storage name (`Folder0`), enabling repair of empty/corrupt folder names.
    #[serde(alias = "folder_path")]
    pub folder: String,
    /// New folder name: letters, digits, or `_`, starting with a letter or `_`.
    pub new_name: String,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzPanelCreateResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub group: String,
    pub panel_path: String,
    pub name: String,
    pub id: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzPanelRenameResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub group: String,
    pub old_path: String,
    pub panel_path: String,
    pub name: String,
    pub id: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzPanelDeleteResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub group: String,
    pub panel_path: String,
    pub name: String,
    pub id: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dangling_references: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzPanelFolderResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_folder: Option<String>,
    pub folder: String,
    pub name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- offline editing and insertion of panel objects (.vdz)

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelEditRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    /// `Base Panels`, `Master Panels`, or `Popup Windows` (optional).
    #[serde(default)]
    pub group: Option<String>,
    pub panel: String,
    /// Edit operations, in order.
    #[serde(alias = "ops")]
    pub operations: Vec<PanelEditOp>,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
    /// If `false`, omits the full panel object list from the response.
    #[serde(default = "default_true")]
    pub return_objects: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzPanelEditResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub group: String,
    pub panel: String,
    pub applied: bool,
    pub changes: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<PanelObject>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelInsertRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    /// `Base Panels`, `Master Panels`, or `Popup Windows` (optional).
    #[serde(default)]
    pub group: Option<String>,
    pub panel: String,
    pub items: Vec<PanelInsertItem>,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
    /// If `false`, omits the full panel object list from the response.
    #[serde(default = "default_true")]
    pub return_objects: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzPanelInsertResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub group: String,
    pub panel: String,
    pub applied: bool,
    pub changes: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<PanelObject>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- offline panel props, move, folder delete, cross-VDZ import

/// Request for `vdz_panel_props_edit`: reads and/or edits panel `WindowObject` properties offline
/// (`back_color`, `description`, `security_group`, `publish_to_webgate`/`publish_to`, `panel_id`).
/// Omit all edit fields to read current panel properties without modifying the `.vdz`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelPropsEditRequest {
    /// Absolute path to the `.vdz` file (offline).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target name (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Panel group (`"base"`, `"master"`, or `"popup"`, optional).
    #[serde(default)]
    pub group: Option<String>,
    /// Panel name, path (`BP:\Folder\Panel`, `Folder\Panel`, `Window\Panel`), or PanelID (`P21`).
    #[serde(alias = "panel_name")]
    pub panel: String,
    /// Background color as `"RRGGBB"` or `"#RRGGBB"` (e.g. `"808080"`, `"#FFFFFF"`).
    #[serde(default)]
    pub back_color: Option<String>,
    /// Panel description text.
    #[serde(default)]
    pub description: Option<String>,
    /// Assigned security group name (`""` clears restriction).
    #[serde(default)]
    pub security_group: Option<String>,
    /// Enables or disables WebGate publishing (`PublishTo` bit `0x02`).
    #[serde(default)]
    pub publish_to_webgate: Option<bool>,
    /// Explicit `PublishTo` mode: `"HMIRuntime"` (`1`), `"WebGate"` (`2`), or `"All"` (`3`).
    #[serde(default)]
    pub publish_to: Option<String>,
    /// New `PanelID` (validated for group range & uniqueness; syncs `MasterPanelManagerStream`).
    #[serde(default)]
    pub panel_id: Option<u32>,
    /// Save to another `.vdz` file (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Preview changes without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_panel_props_edit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzPanelPropsEditResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub group: String,
    pub panel_path: String,
    pub name: String,
    pub panel_id: u32,
    /// Background color formatted as uppercase `"RRGGBB"`.
    pub back_color: String,
    pub description: String,
    pub security_group: String,
    /// `"HMIRuntime"`, `"WebGate"`, or `"All"`.
    pub publish_to: String,
    pub publish_to_webgate: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_panel_id: Option<u32>,
    pub changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Request for `vdz_panel_move`: moves a panel across folders (or to root) within Base, Master, or a Popup Window offline.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelMoveRequest {
    /// Absolute path to the `.vdz` file (offline).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target name (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Panel group (`"base"`, `"master"`, or `"popup"`, optional).
    #[serde(default)]
    pub group: Option<String>,
    /// Panel name, path (`Folder\Panel`, `Window\Folder\Panel`), or PanelID (`P21`).
    #[serde(alias = "panel_name")]
    pub panel: String,
    /// Destination folder path within the group (or within the popup window); omit or pass `""` to move to root.
    #[serde(default)]
    pub dest_folder: Option<String>,
    /// Save to another `.vdz` file (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Preview move without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_panel_move`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzPanelMoveResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub group: String,
    pub old_path: String,
    pub panel_path: String,
    pub name: String,
    pub id: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Request for `vdz_panel_folder_delete`: deletes an empty or (with `recursive: true`) populated panel folder offline.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelFolderDeleteRequest {
    /// Absolute path to the `.vdz` file (offline).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target name (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Panel group (`"base"` default, `"master"`, or `"popup"`).
    #[serde(default)]
    pub group: Option<String>,
    /// Folder path (`Folder`, `Parent\Child`, or for popups `Window\Folder`).
    #[serde(alias = "folder_path")]
    pub folder: String,
    /// Required to delete a non-empty folder (deletes contained panels and subfolders).
    #[serde(default)]
    pub recursive: bool,
    /// Delete even if contained panels are still referenced by actions/initial panel (returns `dangling_references`).
    #[serde(default)]
    pub force: bool,
    /// Save to another `.vdz` file (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Preview deletion without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_panel_folder_delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzPanelFolderDeleteResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub group: String,
    pub folder: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_panels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_subfolders: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dangling_references: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Request for `vdz_panel_import`: imports a whole base panel or popup window from another `.vdz`/`.SwxCF` offline.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelImportRequest {
    /// Absolute path to the destination `.vdz` file (offline).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Destination target name (optional if the destination project has only one target).
    #[serde(default)]
    pub target: Option<String>,
    /// Absolute path to the source `.vdz` or `.SwxCF` file.
    pub from_vdz: PathBuf,
    /// Source target name (optional if the source project has only one target).
    #[serde(default)]
    pub from_target: Option<String>,
    /// Optional source panel group (`"base"`, `"popup"`, `"master"`).
    #[serde(default)]
    pub from_group: Option<String>,
    /// Source panel name, path (`Folder\Panel`, `Window\Panel`), or PanelID (`P21`).
    pub from_panel: String,
    /// Optional destination panel/popup name (defaults to source panel/window name).
    #[serde(default)]
    pub name: Option<String>,
    /// Optional destination folder (base panels only).
    #[serde(default)]
    pub folder: Option<String>,
    /// Optional `(old, new)` text/variable/alarm-group replacements applied to imported objects.
    #[serde(default)]
    pub replace: Vec<TextReplace>,
    /// Save to another `.vdz` file (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and preview without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_panel_import`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzPanelImportResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub group: String,
    pub panel_path: String,
    pub name: String,
    pub id: u32,
    pub objects_imported: usize,
    pub changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}
