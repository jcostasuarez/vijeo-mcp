//! Offline reading and editing of actions and scripts directly from `.SwxCF` (`.vdz`), without exporting `.vxml` or opening Vijeo.
//!
//! Covers three sources within a target's streams:
//! 1. **Global actions**: `<comp>/ActionsManagerStorage/ActionsManagerStream`
//! 2. **Panel actions** (base panels, master panels, and popup windows): `<panel_dir>/ActionsManagerStorage/ActionsManagerStream`
//! 3. **Switch button actions (`Switch`)**: `WhenTouch`, `WhileTouch`, and `WhenRelease` lists inside `GraphicalObject`
//!
//! Format of `ActionsManagerStream` (`HMIManagers.dll`, `CActionsManager::Load/Save`, version 2):
//! ```text
//! u8   version        (2 in Vijeo 6.3)
//! u32  reserved       (0)
//! u8   trigger_count
//! trigger_count × (u16 trigger_kind, CTrigger*)
//!   CTriggerBase: u16 trigger_id | u16 publish_to (1=HMIRuntime) | u16 has_interlock [| CExpression interlock]
//!   kind 1 (Periodic):           f32 frequency | u16 scheduling (1=Monitored, 2=Normal, 3=Low)
//!   kind 2 (Scheduled):          u16 kind (1=Daily, 2=Weekly) | u16 hour | u16 minute | u16 repeat_minutes | u8 days_mask
//!   kind 3 (Conditional):        CExpression variable | u16 condition (1=WhenTrue, 2=WhenFalse, 3=OnDataChange)
//!   kind 4 (Event):              u16 event (1=OnStartup, 2=OnShutdown, 3=OnLowSpace, 4=WhenTouch, 5=OnOpen, 6=OnClose)
//!   kind 5 (VariableAlarm):      CExpression variable | u16 condition (1=Active, 2=Acknowledged, 3=ReturnNormal, 4=StateChange)
//!   kind 6 (AlarmGroupCategory): u32 group_id | BSTR group_name | u16 condition (1=OverZero, 2=ReturnZero)
//! u8   action_count   (paired 1:1 with triggers)
//! action_count × (BSTR description, CActionList)
//!   CActionList: u8 op_count | op_count × CNativeAction (versions 1..=7; v6+ appends u32 internal_id)
//! u32  0x1CED50DA     (end marker; may be followed by a padding byte ignored by Vijeo)
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::Path;

pub(crate) mod ip_guard;
use cfb::CompoundFile;
use serde::{Deserialize, Serialize};
use vijeo_core::{ActionInfo, PanelReport, SwitchAction};

use crate::objects::{strings_in, Node, PanelObjects};
use crate::screens::{self, ScreenFile};
use crate::tagdb::{prop, Prop, TagDb};
use crate::widgets::action::{self, Action, Op};
use crate::widgets::bin::{Reader, Writer, R};
use crate::widgets::expr::{Expr, ValueKind};
use crate::widgets::switch::mask as switch_mask;

const END_MARK: u32 = 0x1CED_50DA;

/// Trigger for an action in `ActionsManagerStream`.
#[derive(Debug, Clone, PartialEq)]
pub enum Trigger {
    Periodic {
        frequency: f32,
        /// `"Monitored"`, `"Normal"`, `"Low"` (or unknown code).
        scheduling: String,
    },
    Scheduled {
        /// `"Daily"` or `"Weekly"`.
        kind: String,
        hour: u16,
        minute: u16,
        repeat_minutes: u16,
        /// Day bitmask (bit 0 = Sunday … bit 6 = Saturday).
        days_mask: u8,
    },
    Conditional {
        variable: String,
        /// `"WhenTrue"`, `"WhenFalse"`, `"OnDataChange"`.
        condition: String,
    },
    Event {
        /// `"OnStartup"`, `"OnShutdown"`, `"OnLowSpace"`, `"WhenTouch"`, `"OnOpen"`, `"OnClose"`.
        event: String,
    },
    VariableAlarm {
        variable: String,
        /// `"Active"`, `"Acknowledged"`, `"ReturnNormal"`, `"StateChange"`.
        condition: String,
    },
    AlarmGroup {
        group_id: u32,
        group_name: String,
        /// `"OverZero"`, `"ReturnZero"`.
        condition: String,
    },
}

impl Trigger {
    /// Human-readable trigger string, compatible with the report / `.vxml` format.
    pub fn display(&self) -> String {
        match self {
            Trigger::Periodic { frequency, scheduling } => format!("Periodic - {scheduling}, {frequency}s"),
            Trigger::Scheduled { kind, hour, minute, repeat_minutes, days_mask } => {
                let mut s = format!("Scheduled - {kind} {hour:02}:{minute:02}");
                if *repeat_minutes > 0 {
                    if *repeat_minutes < 31 {
                        s.push_str(&format!(", every {repeat_minutes}m"));
                    } else if *repeat_minutes % 60 == 0 {
                        s.push_str(&format!(", every {}h", *repeat_minutes / 60));
                    } else {
                        s.push_str(&format!(", every {repeat_minutes}m"));
                    }
                }
                if kind == "Weekly" && *days_mask != 0 {
                    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
                    let ds: Vec<&str> = DAYS.iter().enumerate().filter(|(i, _)| (*days_mask & (1 << i)) != 0).map(|(_, d)| *d).collect();
                    if !ds.is_empty() {
                        s.push_str(&format!(" ({})", ds.join(",")));
                    }
                }
                s
            }
            Trigger::Conditional { variable, condition } => {
                if variable.is_empty() {
                    format!("Conditional - {condition}")
                } else {
                    format!("Conditional - {condition}, {variable}")
                }
            }
            Trigger::Event { event } => format!("Event - {event}"),
            Trigger::VariableAlarm { variable, condition } => {
                if variable.is_empty() {
                    format!("VariableAlarm - {condition}")
                } else {
                    format!("VariableAlarm - {condition}, {variable}")
                }
            }
            Trigger::AlarmGroup { group_name, condition, .. } => {
                if group_name.is_empty() {
                    format!("AlarmGroupCategory - {condition}")
                } else {
                    format!("AlarmGroupCategory - {condition}, {group_name}")
                }
            }
        }
    }
}

/// Deserialized action from `ActionsManagerStream`.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredAction {
    /// 1-based index within the stream.
    pub index: u32,
    pub trigger_id: u16,
    pub publish_to: u16,
    pub trigger: Trigger,
    pub interlock: Option<String>,
    pub description: Option<String>,
    pub operations: Vec<Action>,
    /// Preserves the raw interlock expression for byte-exact round-tripping.
    pub(crate) interlock_expr: Option<Expr>,
    /// Preserves the raw trigger expression (`Conditional` / `VariableAlarm`) for byte-exact round-tripping.
    pub(crate) trigger_expr: Option<Expr>,
    /// `true` if the `description` BSTR was null (`00 00 00 00`) rather than empty (`02 00 00 00 00 00`).
    pub(crate) description_null: bool,
    /// Exact `description` string (including whitespace) if present on disk.
    pub(crate) description_raw: Option<String>,
    /// `true` if the `group_name` BSTR (AlarmGroup) was null (`00 00 00 00`).
    pub(crate) group_name_null: bool,
}

/// Script extracted from global actions, panel actions, or `Switch` buttons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedScript {
    /// Human-readable location (`Global Action #1`, `Panel «Start» › Action #1`, `Panel «Start» › Switch «Switch01» › WhenTouch`).
    pub location: String,
    /// Clean source code (without `{F,…}` / `{T,…}` link markers).
    pub source: String,
    /// Java code compiled by Vijeo (may be empty if not yet compiled).
    pub compiled: String,
}

/// Reference to a `PanelID` from a panel-change or popup action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelIdRef {
    pub location: String,
    /// `"ChangePanel"`, `"PopupOpen"`, `"PopupOpenCentered"`, or `"PopupClose"`.
    pub kind: &'static str,
    /// Numeric PanelID (`u32::MAX` represents `-1`, i.e., close the current popup).
    pub panel_id: u32,
    /// `true` if targeting a popup window panel; `false` if targeting a base panel.
    pub is_popup: bool,
    /// `true` if the action lives inside a popup window panel.
    pub from_popup: bool,
}

// ---------------------------------------------------------------------------------------------------------------
// Stripping variable link markers and formatting operations
// ---------------------------------------------------------------------------------------------------------------

/// Strips internal variable/folder link markers (`{F,2:1.1,Folder}`, `{T,2:1.42,Var}`,
/// `{T,3:1.42.0,Member}`), replacing them with their plain names (`Folder`, `Var`, `Member`).
/// Leaves regular Java `{ ... }` braces untouched.
pub fn strip_tag_links(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' && i + 5 < bytes.len() && (bytes[i + 1] == b'T' || bytes[i + 1] == b'F') && bytes[i + 2] == b',' && bytes[i + 3].is_ascii_digit() && bytes[i + 4] == b':'
        {
            if let Some(rel_end) = s[i..].find('}') {
                let inner = &s[i + 1..i + rel_end];
                if let Some((_, name)) = inner.rsplit_once(',') {
                    if !name.is_empty() && !name.contains('{') && !name.contains('\n') {
                        out.push_str(name);
                        i += rel_end + 1;
                        continue;
                    }
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Human-readable text of a `CExpression` (without `{F,…}`, `{T,…}`, or `$`).
pub fn expr_text(e: &Expr) -> String {
    let raw = strip_tag_links(&e.raw).replace('$', "");
    let raw = raw.trim();
    if !raw.is_empty() {
        raw.to_owned()
    } else {
        e.compiled.strip_prefix("TagDB.").unwrap_or(&e.compiled).trim().to_owned()
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Complete CNativeAction (`eNP_ACTION_TYPE`) opcode catalog & structured decoding
// ---------------------------------------------------------------------------------------------------------------

/// Complete `eNP_ACTION_TYPE` opcodes verified against `HMIManagers.dll` (`CNativeAction::Load/Save/SaveXML`).
pub mod native_kind {
    // Bit (1 expr)
    pub const BIT_SET: u32 = 0x00;
    pub const BIT_RESET: u32 = 0x01;
    pub const BIT_MOMENTARY_ON: u32 = 0x02;
    pub const BIT_MOMENTARY_OFF: u32 = 0x03;
    pub const BIT_TOGGLE: u32 = 0x04;

    // Word (2 exprs)
    pub const WORD_SET: u32 = 0x0A;
    pub const WORD_ADD: u32 = 0x0B;
    pub const WORD_SUBTRACT: u32 = 0x0C;
    pub const WORD_AND: u32 = 0x0D;
    pub const WORD_OR: u32 = 0x0E;
    pub const WORD_XOR: u32 = 0x0F;

    // Panel & Popup
    pub const PREVIOUS_PANEL: u32 = 0x14;
    pub const CHANGE_PANEL: u32 = 0x15;
    pub const POPUP_OPEN_CENTERED: u32 = 0x1E;
    pub const POPUP_OPEN_WINDOW_CENTERED: u32 = 0x1F;
    pub const POPUP_OPEN: u32 = 0x20;
    pub const POPUP_OPEN_WINDOW: u32 = 0x21;
    pub const POPUP_CLOSE: u32 = 0x22;
    pub const POPUP_CLOSE_WINDOW: u32 = 0x23;

    // Alarm Summary (0x28..=0x37)
    pub const ALARM_CURSOR_ON: u32 = 0x28;
    pub const ALARM_CURSOR_OFF: u32 = 0x29;
    pub const ALARM_CURSOR_UP: u32 = 0x2A;
    pub const ALARM_CURSOR_DOWN: u32 = 0x2B;
    pub const ALARM_PAGE_UP: u32 = 0x2C;
    pub const ALARM_PAGE_DOWN: u32 = 0x2D;
    pub const ALARM_JUMP: u32 = 0x2E;
    pub const ALARM_MOVE_TOP: u32 = 0x2F;
    pub const ALARM_MOVE_BOTTOM: u32 = 0x30;
    pub const ALARM_RUN_TOUCH_ACTION: u32 = 0x31;
    pub const ALARM_ACK: u32 = 0x32;
    pub const ALARM_CLEAR: u32 = 0x33;
    pub const ALARM_ACK_ALL: u32 = 0x34;
    pub const ALARM_CLEAR_ALL: u32 = 0x35;
    pub const ALARM_DELETE: u32 = 0x36;
    pub const ALARM_DELETE_ALL: u32 = 0x37;

    // Sound (Special)
    pub const PLAY_SOUND: u32 = 0x3C;
    pub const PLAY_SOUND_REPEAT: u32 = 0x3D;
    pub const STOP_SOUND: u32 = 0x3E;

    // Language (Special)
    pub const SET_USER_LANGUAGE: u32 = 0x46;
    pub const SET_SYSTEM_LANGUAGE: u32 = 0x47;

    // System / Security / Runtime (Special, 0 exprs, 0 strings)
    pub const RESTART_RUNTIME: u32 = 0x50;
    pub const EXIT_RUNTIME: u32 = 0x51;
    pub const CONFIGURATION: u32 = 0x52;
    pub const EVENT_LOG: u32 = 0x53;
    pub const LOGIN_SCREEN: u32 = 0x54;
    pub const LOGOUT: u32 = 0x55;
    pub const LOCK_INPUT: u32 = 0x56;
    pub const UNLOCK_INPUT: u32 = 0x57;

    // Script (2 strings)
    pub const SCRIPT: u32 = 0x5A;

    // Delay (1 expr)
    pub const DELAY: u32 = 0x64;

    // String (2 exprs)
    pub const STRING_OVERWRITE: u32 = 0x6E;
    pub const STRING_ADD: u32 = 0x6F;

    // Controller / Backlight / Decision / AlarmPanel / SystemErrorLog
    pub const CONTROLLER_START: u32 = 0xED;
    pub const CONTROLLER_STOP: u32 = 0xEE;
    pub const BACKLIGHT_COLOR: u32 = 0xF2;
    pub const DECISION: u32 = 0xF7;
    pub const OPEN_ALARM_PANEL: u32 = 0xFA;
    pub const SYSTEM_ERROR_LOG: u32 = 0xFB;
}

/// Official Vijeo-Designer system language codes (`g_sysLangMap` in `HMIManagers.dll`).
const SYSTEM_LANGUAGES: [(u32, &str); 9] = [
    (0, "English"),
    (1, "Japanese"),
    (2, "French"),
    (3, "German"),
    (4, "Italian"),
    (5, "Spanish"),
    (6, "Simplified Chinese"),
    (7, "Portuguese"),
    (8, "Traditional Chinese"),
];

/// Returns the official Vijeo-Designer system language name for a numeric code (`0..=8`).
pub fn system_language_name(code: u32) -> Option<&'static str> {
    SYSTEM_LANGUAGES.iter().find(|(c, _)| *c == code).map(|(_, n)| *n)
}

/// Resolves a system language query (numeric code, `"5: Spanish"`, English name, or ISO shorthand)
/// into `(code, canonical_name)`.
pub fn parse_system_language(query: &str) -> Result<(u32, &'static str), String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("empty system language".into());
    }
    if let Some((head, _)) = q.split_once(':') {
        if let Ok(code) = head.trim().parse::<u32>() {
            if let Some(name) = system_language_name(code) {
                return Ok((code, name));
            }
        }
    }
    if let Ok(code) = q.parse::<u32>() {
        return system_language_name(code)
            .map(|name| (code, name))
            .ok_or_else(|| format!("unknown system language code {code} (valid: 0..=8)"));
    }
    let norm = q.to_ascii_lowercase().replace(['_', '-'], " ");
    for &(code, name) in &SYSTEM_LANGUAGES {
        if name.eq_ignore_ascii_case(q) || name.to_ascii_lowercase() == norm {
            return Ok((code, name));
        }
    }
    let alias = match norm.as_str() {
        "en" | "eng" => Some(0),
        "ja" | "jp" | "jpn" => Some(1),
        "fr" | "fra" | "fre" => Some(2),
        "de" | "deu" | "ger" => Some(3),
        "it" | "ita" => Some(4),
        "es" | "spa" | "espanol" | "español" => Some(5),
        "zh" | "zh cn" | "zh hans" | "chs" | "chinese" => Some(6),
        "pt" | "por" | "portugues" | "português" => Some(7),
        "zh tw" | "zh hant" | "cht" => Some(8),
        _ => None,
    };
    if let Some(code) = alias {
        return Ok((code, system_language_name(code).unwrap()));
    }
    let valid: Vec<String> = SYSTEM_LANGUAGES.iter().map(|(c, n)| format!("{c}: {n}")).collect();
    Err(format!("unknown system language «{q}» (valid: {})", valid.join(", ")))
}

/// Alarm Summary operations (`0x28..=0x37`) with canonical XML names from `HMIManagers.dll`.
const ALARM_SUMMARY_OPS: [(u32, &str); 16] = [
    (native_kind::ALARM_CURSOR_ON, "CursorOn"),
    (native_kind::ALARM_CURSOR_OFF, "CursorOff"),
    (native_kind::ALARM_CURSOR_UP, "CursorUp"),
    (native_kind::ALARM_CURSOR_DOWN, "CursorDown"),
    (native_kind::ALARM_PAGE_UP, "PageUp"),
    (native_kind::ALARM_PAGE_DOWN, "PageDown"),
    (native_kind::ALARM_JUMP, "Jump"),
    (native_kind::ALARM_MOVE_TOP, "MoveTop"),
    (native_kind::ALARM_MOVE_BOTTOM, "MoveBottom"),
    (native_kind::ALARM_RUN_TOUCH_ACTION, "RunTouchAction"),
    (native_kind::ALARM_ACK, "ACK"),
    (native_kind::ALARM_CLEAR, "Clear"),
    (native_kind::ALARM_ACK_ALL, "ACKAll"),
    (native_kind::ALARM_CLEAR_ALL, "ClearAll"),
    (native_kind::ALARM_DELETE, "Delete"),
    (native_kind::ALARM_DELETE_ALL, "DeleteAll"),
];

/// Resolves an Alarm Summary operation name (case- and separator-insensitive) to `(opcode, canonical_name)`.
pub fn parse_alarm_summary_op(name: &str) -> Result<(u32, &'static str), String> {
    let q = name.trim();
    let norm = q.to_ascii_lowercase().replace([' ', '_', '-'], "");
    for &(code, canon) in &ALARM_SUMMARY_OPS {
        if canon.to_ascii_lowercase() == norm {
            return Ok((code, canon));
        }
    }
    let alias = match norm.as_str() {
        "acknowledge" => Some(native_kind::ALARM_ACK),
        "acknowledgeall" => Some(native_kind::ALARM_ACK_ALL),
        "top" => Some(native_kind::ALARM_MOVE_TOP),
        "bottom" => Some(native_kind::ALARM_MOVE_BOTTOM),
        _ => None,
    };
    if let Some(code) = alias {
        let canon = ALARM_SUMMARY_OPS.iter().find(|(c, _)| *c == code).unwrap().1;
        return Ok((code, canon));
    }
    let valid: Vec<&str> = ALARM_SUMMARY_OPS.iter().map(|(_, n)| *n).collect();
    Err(format!("unknown alarm summary operation «{q}» (valid: {})", valid.join(", ")))
}

/// Official operation name for any `eNP_ACTION_TYPE` code (from `HMIManagers.dll`).
pub fn native_op_name(kind: u32) -> &'static str {
    use native_kind::*;
    match kind {
        BIT_SET => "BitSet",
        BIT_RESET => "BitReset",
        BIT_MOMENTARY_ON => "BitMomentaryOn",
        BIT_MOMENTARY_OFF => "BitMomentaryOff",
        BIT_TOGGLE => "BitToggle",
        WORD_SET => "WordSet",
        WORD_ADD => "WordAdd",
        WORD_SUBTRACT => "WordSubtract",
        WORD_AND => "WordAnd",
        WORD_OR => "WordOr",
        WORD_XOR => "WordXor",
        PREVIOUS_PANEL => "PreviousPanel",
        CHANGE_PANEL => "ChangePanel",
        POPUP_OPEN_CENTERED => "PopupOpenCentered",
        POPUP_OPEN_WINDOW_CENTERED => "PopupOpenWindowCentered",
        POPUP_OPEN => "PopupOpen",
        POPUP_OPEN_WINDOW => "PopupOpenWindow",
        POPUP_CLOSE => "PopupClose",
        POPUP_CLOSE_WINDOW => "PopupCloseWindow",
        ALARM_CURSOR_ON => "AlarmCursorOn",
        ALARM_CURSOR_OFF => "AlarmCursorOff",
        ALARM_CURSOR_UP => "AlarmCursorUp",
        ALARM_CURSOR_DOWN => "AlarmCursorDown",
        ALARM_PAGE_UP => "AlarmPageUp",
        ALARM_PAGE_DOWN => "AlarmPageDown",
        ALARM_JUMP => "AlarmJump",
        ALARM_MOVE_TOP => "AlarmMoveTop",
        ALARM_MOVE_BOTTOM => "AlarmMoveBottom",
        ALARM_RUN_TOUCH_ACTION => "AlarmRunTouchAction",
        ALARM_ACK => "AlarmACK",
        ALARM_CLEAR => "AlarmClear",
        ALARM_ACK_ALL => "AlarmACKAll",
        ALARM_CLEAR_ALL => "AlarmClearAll",
        ALARM_DELETE => "AlarmDelete",
        ALARM_DELETE_ALL => "AlarmDeleteAll",
        PLAY_SOUND => "PlaySound",
        PLAY_SOUND_REPEAT => "PlaySoundRepeat",
        STOP_SOUND => "StopSound",
        SET_USER_LANGUAGE => "ChangeUserApplicationLanguage",
        SET_SYSTEM_LANGUAGE => "ChangeSystemLanguage",
        RESTART_RUNTIME => "RestartRuntime",
        EXIT_RUNTIME => "ExitRuntime",
        CONFIGURATION => "Configuration",
        EVENT_LOG => "EventLog",
        LOGIN_SCREEN => "LoginScreen",
        LOGOUT => "LogOut",
        LOCK_INPUT => "LockInput",
        UNLOCK_INPUT => "UnlockInput",
        SCRIPT => "Script",
        DELAY => "Delay",
        STRING_OVERWRITE => "StringOverwrite",
        STRING_ADD => "StringAdd",
        0x70 => "InfoIPAddress1",
        0x71 => "InfoIPAddress2",
        0x72 => "InfoSubnetMask",
        0x73 => "InfoDefaultGateway",
        0x74 => "InfoBuildNumber",
        0x75 => "InfoVersionNumber",
        0x76 => "InfoProjectName",
        0x77 => "InfoTargetName",
        0x78 => "InfoTargetType",
        0x79 => "InfoDRAMUsage",
        0x7A => "InfoFreeSec",
        0x7B => "InfoFreeRem",
        0x7C => "InfoFreeMain",
        0x81 => "InfoMACAddress1",
        0x82 => "InfoMACAddress2",
        0x83 => "InfoDNSAddress1",
        0x84 => "InfoBuildDate",
        0x85 => "InfoBuildTime",
        0x86 => "InfoChecksum",
        0x88 => "InfoStationNumber",
        0x8A => "InfoSubnetMask2",
        0x8B => "InfoDefaultGateway2",
        0x8C => "InfoDNSAddress2",
        0xC8 => "VideoStart",
        0xC9 => "VideoStop",
        0xCA => "VideoPause",
        0xCB => "VideoResume",
        0xCC => "VideoRewind",
        0xCD => "VideoFastForward",
        0xCE => "VideoRecord",
        0xCF => "VideoSnapShot",
        0xD0 => "VideoMute",
        0xD1 => "VideoVolume",
        0xDC => "BrowserBack",
        0xDD => "BrowserForward",
        0xDE => "BrowserRefresh",
        0xDF => "BrowserStop",
        0xE0 => "CopyDataToDrive",
        0xE1 => "JPEGViewerForward",
        0xE2 => "JPEGViewerBackward",
        0xE3 => "JPEGViewerDelete",
        0xE6 => "DialogTableBitImpulse",
        0xE7 => "DialogTableBitToggle",
        0xEB => "PrintFormID",
        0xEC => "PrintFormIDExpr",
        CONTROLLER_START => "ControllerStart",
        CONTROLLER_STOP => "ControllerStop",
        0xEF => "EmailMessage",
        0xF0 => "EmailFormID",
        0xF1 => "TableLookup",
        BACKLIGHT_COLOR => "BacklightColor",
        0xF3 => "CopyDataFromDrive",
        0xF4 => "EventPredefinedMsg",
        0xF5 => "EventMsgIndexExpr",
        0xF6 => "VariableInitialization",
        DECISION => "Decision",
        0xF8 => "SetIPAddress",
        0xF9 => "SelfDownload",
        OPEN_ALARM_PANEL => "OpenAlarmPanel",
        SYSTEM_ERROR_LOG => "SystemErrorLog",
        0xFC => "SetIPAddress2",
        _ => "UnknownOperation",
    }
}

/// Short operation name (compatible with `.vxml` XML tags).
pub fn op_kind_name(op: &Op) -> &'static str {
    match op {
        Op::BitSet(_) | Op::BitReset(_) | Op::BitToggle(_) | Op::BitMomentaryOn(_) | Op::BitMomentaryOff(_) => "Bit",
        Op::WordSet { .. } | Op::WordAdd { .. } | Op::WordSubtract { .. } => "Word",
        Op::ChangePanel(_) | Op::PreviousPanel => "Panel",
        Op::PopupOpen { .. } | Op::PopupOpenCentered(_) | Op::PopupClose(_) => "PopupPanel",
        Op::Script { .. } => "Script",
        Op::Decision { .. } => "Decision",
        Op::Other { kind, .. } => match *kind {
            native_kind::WORD_AND | native_kind::WORD_OR | native_kind::WORD_XOR => "Word",
            native_kind::POPUP_OPEN_WINDOW_CENTERED | native_kind::POPUP_OPEN_WINDOW | native_kind::POPUP_CLOSE_WINDOW => "PopupPanel",
            0x28..=0x37 => "Alarm",
            0x3C..=0x3E | 0x46 | 0x47 | 0x50..=0x57 | 0xFA | 0xFB => "Special",
            native_kind::DELAY => "Delay",
            native_kind::STRING_OVERWRITE | native_kind::STRING_ADD => "String",
            0x70..=0x7C | 0x81..=0x86 | 0x88 | 0x8A..=0x8C => "Information",
            0xC8..=0xD1 => "VideoControl",
            0xDC..=0xDF => "BrowserControl",
            0xE0 => "CopyDataToDrive",
            0xE1..=0xE3 => "ImageCaptureViewerControl",
            0xE6 | 0xE7 => "DialogTableBit",
            0xEB | 0xEC => "PrintForm",
            native_kind::CONTROLLER_START | native_kind::CONTROLLER_STOP => "Controller",
            0xEF | 0xF0 => "Email",
            0xF1 => "TableLookup",
            native_kind::BACKLIGHT_COLOR => "BacklightColor",
            0xF3 => "CopyDataFromDrive",
            0xF4 | 0xF5 => "EventMessage",
            0xF6 => "VariableInitialization",
            0xF8 | 0xFC => "SetIPAddress",
            0xF9 => "SelfDownload",
            _ => "Operation",
        },
    }
}

/// Plain-text representation of an operation (matching `vxml.rs` style).
pub fn format_op(op: &Op) -> String {
    match op {
        Op::Script { source, .. } => strip_tag_links(source).trim_end().to_owned(),
        Op::BitSet(e) => format!("Bit(Operation=Set, Destination={})", expr_text(e)),
        Op::BitReset(e) => format!("Bit(Operation=Reset, Destination={})", expr_text(e)),
        Op::BitToggle(e) => format!("Bit(Operation=Toggle, Destination={})", expr_text(e)),
        Op::BitMomentaryOn(e) => format!("Bit(Operation=MomentaryON, Destination={})", expr_text(e)),
        Op::BitMomentaryOff(e) => format!("Bit(Operation=MomentaryOFF, Destination={})", expr_text(e)),
        Op::WordSet { dest, value } => format!("Word(Operation=Set, Destination={}, Source={})", expr_text(dest), expr_text(value)),
        Op::WordAdd { dest, value } => format!("Word(Operation=Add, Destination={}, Source={})", expr_text(dest), expr_text(value)),
        Op::WordSubtract { dest, value } => format!("Word(Operation=Subtract, Destination={}, Source={})", expr_text(dest), expr_text(value)),
        Op::ChangePanel(p) => format!("Panel(Operation=ChangePanel, PanelID=P{p})"),
        Op::PreviousPanel => "Panel(Operation=PreviousPanel)".to_owned(),
        Op::PopupOpen { x, y, target } => format!("PopupPanel(Operation=Open, PanelID=P{target}, X={}, Y={})", expr_text(x), expr_text(y)),
        Op::PopupOpenCentered(target) => format!("PopupPanel(Operation=Open, PanelID=P{target}, Position=Centered)"),
        Op::PopupClose(target) => format!("PopupPanel(Operation=Close, PanelID=P{target})"),
        Op::Decision { cond, if_true, if_false } => {
            let t: Vec<String> = if_true.iter().map(|a| format_op(&a.op)).collect();
            let f: Vec<String> = if_false.iter().map(|a| format_op(&a.op)).collect();
            let mut parts = Vec::new();
            if !t.is_empty() {
                parts.push(format!("DecisionTrueList() {{ {} }}", t.join("; ")));
            }
            if !f.is_empty() {
                parts.push(format!("DecisionFalseList() {{ {} }}", f.join("; ")));
            }
            if parts.is_empty() {
                format!("Decision(Condition={})", expr_text(cond))
            } else {
                format!("Decision(Condition={}) {{ {} }}", expr_text(cond), parts.join("; "))
            }
        }
        Op::Other { kind, exprs, strings } => {
            use native_kind::*;
            let s0 = strings.first().map(|s| strip_tag_links(s)).unwrap_or_default();
            let e0 = exprs.first().map(expr_text).unwrap_or_default();
            let e1 = exprs.get(1).map(expr_text).unwrap_or_default();
            match *kind {
                WORD_AND => format!("Word(Operation=AND, Destination={e0}, Source={e1})"),
                WORD_OR => format!("Word(Operation=OR, Destination={e0}, Source={e1})"),
                WORD_XOR => format!("Word(Operation=XOR, Destination={e0}, Source={e1})"),
                STRING_OVERWRITE => format!("String(Operation=Overwrite, Destination={e0}, Source={e1})"),
                STRING_ADD => format!("String(Operation=Add, Destination={e0}, Source={e1})"),
                POPUP_OPEN_WINDOW_CENTERED => format!("PopupPanel(Operation=Open, Window={s0}, PanelID={e0}, Position=Centered)"),
                POPUP_OPEN_WINDOW => {
                    let e2 = exprs.get(2).map(expr_text).unwrap_or_default();
                    format!("PopupPanel(Operation=Open, Window={s0}, PanelID={e0}, X={e1}, Y={e2})")
                }
                POPUP_CLOSE_WINDOW => format!("PopupPanel(Operation=Close, Window={s0})"),
                0x28..=0x37 => {
                    let op_nm = ALARM_SUMMARY_OPS.iter().find(|(c, _)| *c == *kind).map(|(_, n)| *n).unwrap_or("Unknown");
                    if *kind == ALARM_JUMP {
                        format!("Alarm(Operation={op_nm}, AlarmSummary={s0}, Value={e0})")
                    } else {
                        format!("Alarm(Operation={op_nm}, AlarmSummary={s0})")
                    }
                }
                PLAY_SOUND => format!("Special(SpecialFunction=PlaySound, File={s0}, Repeat=false)"),
                PLAY_SOUND_REPEAT => format!("Special(SpecialFunction=PlaySound, File={s0}, Repeat=true)"),
                STOP_SOUND => "Special(SpecialFunction=StopSound)".to_owned(),
                SET_USER_LANGUAGE => {
                    let lang = s0.trim_end_matches(':');
                    format!("Special(SpecialFunction=ChangeUserApplicationLanguage, Language={lang})")
                }
                SET_SYSTEM_LANGUAGE => format!("Special(SpecialFunction=ChangeSystemLanguage, Language={s0})"),
                RESTART_RUNTIME | EXIT_RUNTIME | CONFIGURATION | EVENT_LOG | LOGIN_SCREEN | LOGOUT | LOCK_INPUT
                | UNLOCK_INPUT | OPEN_ALARM_PANEL | SYSTEM_ERROR_LOG => {
                    format!("Special(SpecialFunction={})", native_op_name(*kind))
                }
                DELAY => format!("Delay(Time={e0})"),
                CONTROLLER_START => "Controller(Operation=Start)".to_owned(),
                CONTROLLER_STOP => "Controller(Operation=Stop)".to_owned(),
                BACKLIGHT_COLOR => format!("BacklightColor(Color={s0})"),
                _ => {
                    let mut args: Vec<String> = exprs.iter().map(expr_text).collect();
                    args.extend(strings.iter().map(|s| strip_tag_links(s)));
                    format!("{}[0x{kind:X}]({})", native_op_name(*kind), args.join(", "))
                }
            }
        }
    }
}

/// Structured representation of a native (or script) operation inside a Global Action or Panel Action.
///
/// Supports both structured readout ([`decode_op`], [`decode_action`]) and offline authoring
/// ([`edit_native_actions_offline`]) — including pure-native (zero-script) actions and mixed native+script actions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum NativeOperation {
    // Bit operations (0x00..=0x04)
    BitSet { variable: String },
    BitReset { variable: String },
    BitToggle { variable: String },
    BitMomentaryOn { variable: String },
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
    /// Runtime beep. Encoded as a deterministic `Sys.beep(false);` script (`0x5A`), since Vijeo-Designer 6.3
    /// has no dedicated native beep opcode (`CNativeAction`).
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
        if_true: Vec<NativeOperation>,
        #[serde(default)]
        if_false: Vec<NativeOperation>,
    },

    // Lossless fallback for any other native operation opcode
    Other {
        kind: u32,
        name: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        exprs: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        strings: Vec<String>,
    },
}

impl From<&SwitchAction> for NativeOperation {
    fn from(sa: &SwitchAction) -> Self {
        match sa {
            SwitchAction::Set { variable } => NativeOperation::BitSet { variable: variable.clone() },
            SwitchAction::Reset { variable } => NativeOperation::BitReset { variable: variable.clone() },
            SwitchAction::Toggle { variable } => NativeOperation::BitToggle { variable: variable.clone() },
            SwitchAction::MomentaryOn { variable } => NativeOperation::BitMomentaryOn { variable: variable.clone() },
            SwitchAction::MomentaryOff { variable } => NativeOperation::BitMomentaryOff { variable: variable.clone() },
            SwitchAction::WordSet { variable, value } => NativeOperation::WordSet { variable: variable.clone(), value: value.clone() },
            SwitchAction::WordAdd { variable, value } => NativeOperation::WordAdd { variable: variable.clone(), value: value.clone() },
            SwitchAction::WordSubtract { variable, value } => {
                NativeOperation::WordSubtract { variable: variable.clone(), value: value.clone() }
            }
            SwitchAction::ChangePanel { panel } => NativeOperation::ChangePanel { panel: panel.clone() },
            SwitchAction::PreviousPanel => NativeOperation::PreviousPanel,
            SwitchAction::Login => NativeOperation::Login,
            SwitchAction::Logout => NativeOperation::Logout,
            SwitchAction::OpenPopup { popup, x, y } => NativeOperation::OpenPopup { popup: popup.clone(), x: *x, y: *y },
            SwitchAction::ClosePopup { popup } => NativeOperation::ClosePopup { popup: popup.clone() },
            SwitchAction::Script { script } => NativeOperation::Script { script: script.clone(), compiled: None },
        }
    }
}

/// Structured readout of a [`StoredAction`] with all operations decoded as [`NativeOperation`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecodedAction {
    pub target: String,
    pub index: u32,
    pub trigger_id: u16,
    pub trigger: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interlock: Option<String>,
    pub operations: Vec<NativeOperation>,
}

/// Decodes a binary [`Op`] into a structured [`NativeOperation`].
pub fn decode_op(op: &Op) -> NativeOperation {
    match op {
        Op::BitSet(e) => NativeOperation::BitSet { variable: expr_text(e) },
        Op::BitReset(e) => NativeOperation::BitReset { variable: expr_text(e) },
        Op::BitToggle(e) => NativeOperation::BitToggle { variable: expr_text(e) },
        Op::BitMomentaryOn(e) => NativeOperation::BitMomentaryOn { variable: expr_text(e) },
        Op::BitMomentaryOff(e) => NativeOperation::BitMomentaryOff { variable: expr_text(e) },
        Op::WordSet { dest, value } => NativeOperation::WordSet { variable: expr_text(dest), value: expr_text(value) },
        Op::WordAdd { dest, value } => NativeOperation::WordAdd { variable: expr_text(dest), value: expr_text(value) },
        Op::WordSubtract { dest, value } => NativeOperation::WordSubtract { variable: expr_text(dest), value: expr_text(value) },
        Op::ChangePanel(p) => NativeOperation::ChangePanel { panel: format!("P{p}") },
        Op::PreviousPanel => NativeOperation::PreviousPanel,
        Op::PopupOpen { x, y, target } => NativeOperation::OpenPopup {
            popup: format!("P{target}"),
            x: expr_text(x).parse::<i32>().ok(),
            y: expr_text(y).parse::<i32>().ok(),
        },
        Op::PopupOpenCentered(target) => NativeOperation::OpenPopup { popup: format!("P{target}"), x: None, y: None },
        Op::PopupClose(target) => NativeOperation::ClosePopup {
            popup: if target == "-1" { "-1".to_owned() } else { format!("P{target}") },
        },
        Op::Script { source, compiled } => {
            let clean = strip_tag_links(source);
            let trimmed = clean.trim();
            if trimmed == crate::script::BEEP_SOURCE || trimmed == "Sys.beep();" {
                return NativeOperation::Beep;
            }
            NativeOperation::Script {
                script: clean,
                compiled: (!compiled.trim().is_empty()).then(|| compiled.clone()),
            }
        }
        Op::Decision { cond, if_true, if_false } => NativeOperation::Decision {
            condition: expr_text(cond),
            if_true: if_true.iter().map(|a| decode_op(&a.op)).collect(),
            if_false: if_false.iter().map(|a| decode_op(&a.op)).collect(),
        },
        Op::Other { kind, exprs, strings } => {
            use native_kind::*;
            let s0 = || strings.first().map(|s| strip_tag_links(s)).unwrap_or_default();
            let e0 = || exprs.first().map(expr_text).unwrap_or_default();
            let e1 = || exprs.get(1).map(expr_text).unwrap_or_default();
            match *kind {
                WORD_AND if exprs.len() == 2 => NativeOperation::WordAnd { variable: e0(), value: e1() },
                WORD_OR if exprs.len() == 2 => NativeOperation::WordOr { variable: e0(), value: e1() },
                WORD_XOR if exprs.len() == 2 => NativeOperation::WordXor { variable: e0(), value: e1() },
                STRING_OVERWRITE if exprs.len() == 2 => NativeOperation::StringOverwrite { variable: e0(), value: e1() },
                STRING_ADD if exprs.len() == 2 => NativeOperation::StringAdd { variable: e0(), value: e1() },
                PLAY_SOUND => NativeOperation::PlaySound { file: s0(), repeat: false },
                PLAY_SOUND_REPEAT => NativeOperation::PlaySound { file: s0(), repeat: true },
                STOP_SOUND => NativeOperation::StopSound,
                SET_USER_LANGUAGE => NativeOperation::SetLanguage { language: s0().trim_end_matches(':').to_owned() },
                SET_SYSTEM_LANGUAGE => NativeOperation::SetSystemLanguage { language: s0() },
                RESTART_RUNTIME => NativeOperation::RestartRuntime,
                EXIT_RUNTIME => NativeOperation::ExitRuntime,
                CONFIGURATION => NativeOperation::Configuration,
                EVENT_LOG | SYSTEM_ERROR_LOG => NativeOperation::EventLog,
                LOGIN_SCREEN => NativeOperation::Login,
                LOGOUT => NativeOperation::Logout,
                LOCK_INPUT => NativeOperation::LockInput,
                UNLOCK_INPUT => NativeOperation::UnlockInput,
                OPEN_ALARM_PANEL => NativeOperation::OpenAlarmPanel,
                CONTROLLER_START => NativeOperation::ControllerStart,
                CONTROLLER_STOP => NativeOperation::ControllerStop,
                BACKLIGHT_COLOR => NativeOperation::BacklightColor { color: s0().trim().parse::<u32>().unwrap_or(0) },
                DELAY if exprs.len() == 1 => NativeOperation::Delay { ms: e0() },
                0x28..=0x37 => {
                    let op_nm = ALARM_SUMMARY_OPS.iter().find(|(c, _)| *c == *kind).map(|(_, n)| *n).unwrap_or("Unknown");
                    NativeOperation::AlarmSummary {
                        operation: op_nm.to_owned(),
                        alarm_summary: s0(),
                        jump_value: (*kind == ALARM_JUMP).then(e0),
                    }
                }
                _ => NativeOperation::Other {
                    kind: *kind,
                    name: native_op_name(*kind).to_owned(),
                    exprs: exprs.iter().map(expr_text).collect(),
                    strings: strings.iter().map(|s| strip_tag_links(s)).collect(),
                },
            }
        }
    }
}

/// Converts a [`StoredAction`] into a structured [`DecodedAction`].
pub fn decode_action(target: &str, a: &StoredAction) -> DecodedAction {
    DecodedAction {
        target: target.to_owned(),
        index: a.index,
        trigger_id: a.trigger_id,
        trigger: a.trigger.display(),
        description: a.description.clone(),
        interlock: a.interlock.clone(),
        operations: a.operations.iter().map(|o| decode_op(&o.op)).collect(),
    }
}

/// Converts a [`StoredAction`] into the domain type [`ActionInfo`].
pub fn to_action_info(target: &str, a: &StoredAction) -> ActionInfo {
    let kind = (!a.operations.is_empty()).then(|| a.operations.iter().map(|o| op_kind_name(&o.op)).collect::<Vec<_>>().join(", "));
    let body = (!a.operations.is_empty()).then(|| a.operations.iter().map(|o| format_op(&o.op)).collect::<Vec<_>>().join("\n"));
    ActionInfo {
        target: target.to_owned(),
        index: Some(a.index),
        trigger: a.trigger.display(),
        description: a.description.clone(),
        interlock: a.interlock.clone(),
        kind,
        body,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Binary parser for CNativeAction (versions 1..=7) and ActionsManagerStream
// ---------------------------------------------------------------------------------------------------------------

fn op_from_parts(k: u32, mut exprs: Vec<Expr>, mut strings: Vec<String>) -> Op {
    use action::kind::*;
    match (k, exprs.len(), strings.len()) {
        (BIT_SET, 1, 0) => Op::BitSet(exprs.remove(0)),
        (BIT_RESET, 1, 0) => Op::BitReset(exprs.remove(0)),
        (BIT_TOGGLE, 1, 0) => Op::BitToggle(exprs.remove(0)),
        (BIT_MOMENTARY_ON, 1, 0) => Op::BitMomentaryOn(exprs.remove(0)),
        (BIT_MOMENTARY_OFF, 1, 0) => Op::BitMomentaryOff(exprs.remove(0)),
        (WORD_SET | WORD_ADD | WORD_SUBTRACT, 2, 0) => {
            let value = exprs.pop().unwrap();
            let dest = exprs.pop().unwrap();
            match k {
                WORD_SET => Op::WordSet { dest, value },
                WORD_ADD => Op::WordAdd { dest, value },
                _ => Op::WordSubtract { dest, value },
            }
        }
        (CHANGE_PANEL, 0, 1) => Op::ChangePanel(strings.remove(0)),
        (PREVIOUS_PANEL, 0, 0) => Op::PreviousPanel,
        (POPUP_OPEN, 2, 1) => {
            let y = exprs.pop().unwrap();
            let x = exprs.pop().unwrap();
            Op::PopupOpen { x, y, target: strings.remove(0) }
        }
        (POPUP_CLOSE, 0, 1) => Op::PopupClose(strings.remove(0)),
        (POPUP_OPEN_CENTERED, 0, 1) => Op::PopupOpenCentered(strings.remove(0)),
        (SCRIPT, 0, 2) => {
            let compiled = strings.pop().unwrap();
            Op::Script { source: strings.pop().unwrap(), compiled }
        }
        _ => Op::Other { kind: k, exprs, strings },
    }
}

/// Parses a `CNativeAction` supporting versions 1..=7 (`ActionsManagerStream` in 6.2/6.3 projects
/// uses both v6 and v7; `widgets::action::Action::parse` only accepts v7).
pub fn parse_native_action(r: &mut Reader) -> R<Action> {
    let at = r.p;
    let version = r.u32()?;
    if !(1..=7).contains(&version) {
        return Err(format!("unsupported CNativeAction version {version} at {at:#x}"));
    }
    let reserved = r.u32()?;
    let k = r.u32()?;
    if k == action::kind::DECISION {
        let cond = Expr::parse(r)?;
        let if_true = parse_action_list_u8(r)?;
        let if_false = parse_action_list_u8(r)?;
        let internal_id = if version >= 6 { r.u32()? } else { 0 };
        return Ok(Action { version, reserved, op: Op::Decision { cond, if_true, if_false }, internal_id });
    }
    let (ne, ns) = action::layout(k).ok_or_else(|| format!("unsupported CNativeAction kind {k:#x} at {at:#x}"))?;
    let mut exprs = Vec::with_capacity(ne);
    for _ in 0..ne {
        exprs.push(Expr::parse(r)?);
    }
    let mut strings = Vec::with_capacity(ns);
    for _ in 0..ns {
        strings.push(r.bstr()?);
    }
    let internal_id = if version >= 6 { r.u32()? } else { 0 };
    Ok(Action { version, reserved, op: op_from_parts(k, exprs, strings), internal_id })
}

/// `CActionList::Load`: `u8 n` + `n` actions (`CNativeAction`).
fn parse_action_list_u8(r: &mut Reader) -> R<Vec<Action>> {
    let n = r.u8()? as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(parse_native_action(r)?);
    }
    Ok(out)
}

/// `CArray<CNativeAction>` (used in `Switch`): `u32 n` + `n` actions.
fn parse_action_list_u32(r: &mut Reader) -> R<Vec<Action>> {
    let at = r.p;
    let n = r.u32()? as usize;
    if n > 256 {
        return Err(format!("action list too large ({n} actions) at {at:#x}"));
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(parse_native_action(r)?);
    }
    Ok(out)
}

fn scheduling_name(code: u16) -> String {
    match code {
        1 => "Monitored".to_owned(),
        2 => "Normal".to_owned(),
        3 => "Low".to_owned(),
        other => format!("Unknown({other})"),
    }
}

fn scheduled_kind_name(code: u16) -> String {
    match code {
        1 => "Daily".to_owned(),
        2 => "Weekly".to_owned(),
        other => format!("Unknown({other})"),
    }
}

fn condition_name(code: u16) -> String {
    match code {
        1 => "WhenTrue".to_owned(),
        2 => "WhenFalse".to_owned(),
        3 => "OnDataChange".to_owned(),
        other => format!("Unknown({other})"),
    }
}

fn event_name(code: u16) -> String {
    match code {
        1 => "OnStartup".to_owned(),
        2 => "OnShutdown".to_owned(),
        3 => "OnLowSpace".to_owned(),
        4 => "WhenTouch".to_owned(),
        5 => "OnOpen".to_owned(),
        6 => "OnClose".to_owned(),
        other => format!("Unknown({other})"),
    }
}

fn var_alarm_condition_name(code: u16) -> String {
    match code {
        1 => "Active".to_owned(),
        2 => "Acknowledged".to_owned(),
        3 => "ReturnNormal".to_owned(),
        4 => "StateChange".to_owned(),
        other => format!("Unknown({other})"),
    }
}

fn alarm_group_condition_name(code: u16) -> String {
    match code {
        1 => "OverZero".to_owned(),
        2 => "ReturnZero".to_owned(),
        other => format!("Unknown({other})"),
    }
}

fn parse_unknown_code(s: &str) -> Option<u16> {
    s.strip_prefix("Unknown(")?.strip_suffix(')')?.parse::<u16>().ok()
}

fn scheduling_code(s: &str) -> R<u16> {
    match s.trim().to_ascii_lowercase().as_str() {
        "monitored" => Ok(1),
        "normal" => Ok(2),
        "low" => Ok(3),
        _ => parse_unknown_code(s).ok_or_else(|| format!("unknown scheduling: «{s}» (use Monitored, Normal, or Low)")),
    }
}

fn scheduled_kind_code(s: &str) -> R<u16> {
    match s.trim().to_ascii_lowercase().as_str() {
        "daily" => Ok(1),
        "weekly" => Ok(2),
        _ => parse_unknown_code(s).ok_or_else(|| format!("unknown schedule kind: «{s}» (use Daily or Weekly)")),
    }
}

fn condition_code(s: &str) -> R<u16> {
    match s.trim().to_ascii_lowercase().replace([' ', '_', '-'], "").as_str() {
        "whentrue" => Ok(1),
        "whenfalse" => Ok(2),
        "ondatachange" => Ok(3),
        _ => parse_unknown_code(s).ok_or_else(|| format!("unknown condition: «{s}» (use WhenTrue, WhenFalse, or OnDataChange)")),
    }
}

fn event_code(s: &str) -> R<u16> {
    match s.trim().to_ascii_lowercase().replace([' ', '_', '-'], "").as_str() {
        "onstartup" => Ok(1),
        "onshutdown" => Ok(2),
        "onlowspace" => Ok(3),
        "whentouch" => Ok(4),
        "onopen" => Ok(5),
        "onclose" => Ok(6),
        _ => parse_unknown_code(s)
            .ok_or_else(|| format!("unknown event: «{s}» (use OnStartup, OnShutdown, OnLowSpace, WhenTouch, OnOpen, or OnClose)")),
    }
}

fn var_alarm_condition_code(s: &str) -> R<u16> {
    match s.trim().to_ascii_lowercase().replace([' ', '_', '-'], "").as_str() {
        "active" => Ok(1),
        "acknowledged" => Ok(2),
        "returnnormal" | "returntonormal" => Ok(3),
        "statechange" => Ok(4),
        _ => parse_unknown_code(s)
            .ok_or_else(|| format!("unknown alarm condition: «{s}» (use Active, Acknowledged, ReturnNormal, or StateChange)")),
    }
}

fn alarm_group_condition_code(s: &str) -> R<u16> {
    match s.trim().to_ascii_lowercase().replace([' ', '_', '-'], "").as_str() {
        "overzero" => Ok(1),
        "returnzero" | "returntozero" => Ok(2),
        _ => parse_unknown_code(s).ok_or_else(|| format!("unknown alarm group condition: «{s}» (use OverZero or ReturnZero)")),
    }
}

/// Reads a BSTR returning `(string, is_null)` to distinguish `00 00 00 00` from `02 00 00 00 00 00`.
fn read_bstr_nullable(r: &mut Reader) -> R<(String, bool)> {
    let is_null = r.b.get(r.p..r.p + 4) == Some(&[0, 0, 0, 0]);
    let s = r.bstr()?;
    Ok((s, is_null))
}

/// Exact header and trailing bytes of an `ActionsManagerStream` (for byte-exact round-tripping).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamHeader {
    pub version: u8,
    pub reserved: u32,
    pub trailing: Vec<u8>,
}

impl Default for StreamHeader {
    fn default() -> Self {
        Self { version: 2, reserved: 0, trailing: vec![0] }
    }
}

/// Parses an `ActionsManagerStream`, also returning its exact [`StreamHeader`].
pub fn parse_stream_with_header(bytes: &[u8]) -> R<(StreamHeader, Vec<StoredAction>)> {
    if bytes.is_empty() {
        return Ok((StreamHeader::default(), Vec::new()));
    }
    let mut r = Reader::new(bytes);
    let version = r.u8()?;
    if version != 1 && version != 2 {
        return Err(format!("unsupported ActionsManagerStream version {version}"));
    }
    let reserved = r.u32()?;
    let trigger_count = r.u8()? as usize;
    let mut triggers = Vec::with_capacity(trigger_count);
    for i in 0..trigger_count {
        let kind = r.u16()?;
        let trigger_id = r.u16()?;
        let publish_to = r.u16()?;
        let has_interlock = r.u16()?;
        let (interlock, interlock_expr) = if has_interlock == 1 {
            let e = Expr::parse(&mut r).map_err(|e| format!("trigger #{i} interlock: {e}"))?;
            let t = expr_text(&e);
            ((!t.is_empty()).then_some(t), Some(e))
        } else {
            (None, None)
        };
        let mut trigger_expr = None;
        let mut group_name_null = false;
        let trigger = match kind {
            1 => {
                let frequency = f32::from_bits(r.u32()?);
                let scheduling = scheduling_name(r.u16()?);
                Trigger::Periodic { frequency, scheduling }
            }
            2 => {
                let kind = scheduled_kind_name(r.u16()?);
                let hour = r.u16()?;
                let minute = r.u16()?;
                let repeat_minutes = r.u16()?;
                let days_mask = r.u8()?;
                Trigger::Scheduled { kind, hour, minute, repeat_minutes, days_mask }
            }
            3 => {
                let expr = Expr::parse(&mut r).map_err(|e| format!("trigger #{i} variable: {e}"))?;
                let condition = condition_name(r.u16()?);
                let variable = expr_text(&expr);
                trigger_expr = Some(expr);
                Trigger::Conditional { variable, condition }
            }
            4 => {
                let event = event_name(r.u16()?);
                Trigger::Event { event }
            }
            5 => {
                let expr = Expr::parse(&mut r).map_err(|e| format!("trigger #{i} alarm: {e}"))?;
                let condition = var_alarm_condition_name(r.u16()?);
                let variable = expr_text(&expr);
                trigger_expr = Some(expr);
                Trigger::VariableAlarm { variable, condition }
            }
            6 => {
                let group_id = r.u32()?;
                let (group_name, is_null) = read_bstr_nullable(&mut r)?;
                group_name_null = is_null;
                let condition = alarm_group_condition_name(r.u16()?);
                Trigger::AlarmGroup { group_id, group_name, condition }
            }
            other => return Err(format!("unknown trigger kind {other} at index {i} ({:#x})", r.p)),
        };
        triggers.push((trigger_id, publish_to, trigger, interlock, interlock_expr, trigger_expr, group_name_null));
    }

    let action_count = r.u8()? as usize;
    let mut actions_lists = Vec::with_capacity(action_count);
    for i in 0..action_count {
        let (desc, desc_null) = read_bstr_nullable(&mut r).map_err(|e| format!("action #{i} description: {e}"))?;
        let description = (!desc.trim().is_empty()).then_some(desc.clone());
        let ops = parse_action_list_u8(&mut r).map_err(|e| format!("action #{i} operations: {e}"))?;
        actions_lists.push((description, desc_null, Some(desc), ops));
    }

    if r.left() >= 4 {
        let mark = r.u32()?;
        if mark != END_MARK {
            return Err(format!("ActionsManagerStream end marker mismatch: expected {END_MARK:#x}, read {mark:#x}"));
        }
    }
    let trailing = r.b[r.p..].to_vec();

    let count = triggers.len().max(actions_lists.len());
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let (trigger_id, publish_to, trigger, interlock, interlock_expr, trigger_expr, group_name_null) = triggers
            .get(i)
            .cloned()
            .unwrap_or_else(|| (0, 1, Trigger::Event { event: "Unknown".to_owned() }, None, None, None, false));
        let (description, description_null, description_raw, operations) =
            actions_lists.get(i).cloned().unwrap_or((None, false, None, Vec::new()));
        out.push(StoredAction {
            index: (i + 1) as u32,
            trigger_id,
            publish_to,
            trigger,
            interlock,
            description,
            operations,
            interlock_expr,
            trigger_expr,
            description_null,
            description_raw,
            group_name_null,
        });
    }
    Ok((StreamHeader { version, reserved, trailing }, out))
}

/// Parses the binary contents of an `ActionsManagerStream` (global or panel).
pub fn parse_stream(bytes: &[u8]) -> R<Vec<StoredAction>> {
    parse_stream_with_header(bytes).map(|(_, actions)| actions)
}

/// Serializes a list of [`StoredAction`] items with an exact [`StreamHeader`] (byte-for-byte round-trip).
pub fn write_stream_with_header(actions: &[StoredAction], header: &StreamHeader) -> Result<Vec<u8>, String> {
    if header.version != 1 && header.version != 2 {
        return Err(format!("unsupported ActionsManagerStream version {} (use 1 or 2)", header.version));
    }
    if actions.len() > u8::MAX as usize {
        return Err(format!("ActionsManagerStream supports at most {} actions (got {})", u8::MAX, actions.len()));
    }
    let mut w = Writer::new();
    w.u8(header.version);
    w.u32(header.reserved);
    w.u8(actions.len() as u8);

    for (i, a) in actions.iter().enumerate() {
        let kind: u16 = match &a.trigger {
            Trigger::Periodic { .. } => 1,
            Trigger::Scheduled { .. } => 2,
            Trigger::Conditional { .. } => 3,
            Trigger::Event { .. } => 4,
            Trigger::VariableAlarm { .. } => 5,
            Trigger::AlarmGroup { .. } => 6,
        };
        w.u16(kind);
        w.u16(a.trigger_id);
        w.u16(a.publish_to);
        if let Some(expr) = &a.interlock_expr {
            w.u16(1);
            expr.write(&mut w);
        } else if let Some(il) = a.interlock.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            w.u16(1);
            Expr::cond(il).write(&mut w);
        } else {
            w.u16(0);
        }
        match &a.trigger {
            Trigger::Periodic { frequency, scheduling } => {
                w.u32(frequency.to_bits());
                w.u16(scheduling_code(scheduling)?);
            }
            Trigger::Scheduled { kind, hour, minute, repeat_minutes, days_mask } => {
                w.u16(scheduled_kind_code(kind)?);
                w.u16(*hour);
                w.u16(*minute);
                w.u16(*repeat_minutes);
                w.u8(*days_mask);
            }
            Trigger::Conditional { variable, condition } => {
                if let Some(expr) = &a.trigger_expr {
                    expr.write(&mut w);
                } else {
                    Expr::cond(variable.trim()).write(&mut w);
                }
                w.u16(condition_code(condition)?);
            }
            Trigger::Event { event } => {
                w.u16(event_code(event)?);
            }
            Trigger::VariableAlarm { variable, condition } => {
                if let Some(expr) = &a.trigger_expr {
                    expr.write(&mut w);
                } else {
                    Expr::cond(variable.trim()).write(&mut w);
                }
                w.u16(var_alarm_condition_code(condition)?);
            }
            Trigger::AlarmGroup { group_id, group_name, condition } => {
                w.u32(*group_id);
                if a.group_name_null && group_name.is_empty() {
                    w.u32(0);
                } else {
                    w.bstr(group_name);
                }
                w.u16(alarm_group_condition_code(condition)?);
            }
        }
        if a.operations.len() > u8::MAX as usize {
            return Err(format!("action #{}: supports at most {} operations (got {})", i + 1, u8::MAX, a.operations.len()));
        }
    }

    w.u8(actions.len() as u8);
    for a in actions {
        if a.description_null && a.description.is_none() {
            w.u32(0);
        } else if let Some(raw) = &a.description_raw {
            if a.description.as_deref() == (!raw.trim().is_empty()).then_some(raw.as_str()) {
                w.bstr(raw);
            } else {
                w.bstr(a.description.as_deref().unwrap_or(""));
            }
        } else {
            w.bstr(a.description.as_deref().unwrap_or(""));
        }
        w.u8(a.operations.len() as u8);
        for op in &a.operations {
            op.write(&mut w);
        }
    }

    w.u32(END_MARK);
    w.bytes(&header.trailing);
    Ok(w.o)
}

/// Serializes a list of [`StoredAction`] items into the canonical binary format of `ActionsManagerStream`
/// (`HMIManagers.dll`, `CActionsManager::Save`, version `1` or `2`).
pub fn write_stream(actions: &[StoredAction], version: u32) -> Result<Vec<u8>, String> {
    if version != 1 && version != 2 {
        return Err(format!("unsupported ActionsManagerStream version {version} (use 1 or 2)"));
    }
    let header = StreamHeader {
        version: version as u8,
        reserved: 0,
        trailing: if version >= 2 { vec![0] } else { Vec::new() },
    };
    write_stream_with_header(actions, &header)
}

// ---------------------------------------------------------------------------------------------------------------
// Reading from a target's streams
// ---------------------------------------------------------------------------------------------------------------

/// Target graphics component (`/Targets/Target 1/Component 1` or whichever holds `WindowList`/`ActionsManagerStorage`).
fn graphics_component(streams: &BTreeMap<String, Vec<u8>>) -> Option<String> {
    streams
        .keys()
        .find_map(|p| p.split_once("/WindowList/BasePanelsList/").map(|(c, _)| c.to_owned()))
        .or_else(|| {
            streams.keys().find_map(|p| {
                let (c, _) = p.split_once("/ActionsManagerStorage/ActionsManagerStream")?;
                // Exclude panel subfolders (`.../WindowList/...` or `.../PopupWindowList/...`).
                (!c.contains("/WindowList/") && !c.contains("/PopupWindowList/")).then(|| c.to_owned())
            })
        })
}

/// Global actions of the target (from `<comp>/ActionsManagerStorage/ActionsManagerStream`).
pub fn global_actions_raw(streams: &BTreeMap<String, Vec<u8>>) -> R<Vec<StoredAction>> {
    let Some(comp) = graphics_component(streams) else {
        return Ok(Vec::new());
    };
    let path = format!("{comp}/ActionsManagerStorage/ActionsManagerStream");
    match streams.get(&path) {
        Some(b) => parse_stream(b),
        None => Ok(Vec::new()),
    }
}

/// Global actions of the target converted to [`ActionInfo`].
pub fn global_actions(streams: &BTreeMap<String, Vec<u8>>, target: &str) -> R<Vec<ActionInfo>> {
    Ok(global_actions_raw(streams)?.iter().map(|a| to_action_info(target, a)).collect())
}

/// Global actions of the target with every operation decoded into [`NativeOperation`].
pub fn global_actions_decoded(streams: &BTreeMap<String, Vec<u8>>, target: &str) -> R<Vec<DecodedAction>> {
    Ok(global_actions_raw(streams)?.iter().map(|a| decode_action(target, a)).collect())
}

/// Actions of a specific panel given its storage path (`ScreenFile::dir`).
pub fn panel_actions_raw(streams: &BTreeMap<String, Vec<u8>>, panel_dir: &str) -> R<Vec<StoredAction>> {
    let path = format!("{panel_dir}/ActionsManagerStorage/ActionsManagerStream");
    match streams.get(&path) {
        Some(b) => parse_stream(b),
        None => Ok(Vec::new()),
    }
}

/// Actions of a specific panel with every operation decoded into [`NativeOperation`].
pub fn panel_actions_decoded(streams: &BTreeMap<String, Vec<u8>>, panel_dir: &str, target: &str) -> R<Vec<DecodedAction>> {
    Ok(panel_actions_raw(streams, panel_dir)?.iter().map(|a| decode_action(target, a)).collect())
}

/// Offline report of all panels in the target (base, master, and popup) with their panel actions.
/// For popup windows (`Popup Windows`), matches Vijeo's `.vxml` format: one entry per window using its
/// window name/path (e.g. `"ComErrorCodes"`, `"Window1"`, `"Avisos"`), rather than `"Window\\Panel"`.
pub fn panel_reports(streams: &BTreeMap<String, Vec<u8>>, target: &str) -> Vec<PanelReport> {
    let mut out: Vec<PanelReport> = Vec::new();
    for s in screens::screens(streams) {
        let mut actions: Vec<ActionInfo> = panel_actions_raw(streams, &s.dir)
            .unwrap_or_default()
            .iter()
            .map(|a| to_action_info(target, a))
            .collect();
        if s.group == screens::POPUP {
            if let Some((win, _)) = &s.window {
                let path = if s.folders.is_empty() {
                    win.clone()
                } else {
                    format!("{}\\{win}", s.folders.join("\\"))
                };
                if let Some(existing) = out.iter_mut().find(|r| r.group == screens::POPUP && r.path == path) {
                    existing.actions.append(&mut actions);
                } else {
                    out.push(PanelReport {
                        target: target.to_owned(),
                        group: s.group.to_owned(),
                        name: win.clone(),
                        path,
                        panel_ref: None,
                        actions,
                    });
                }
                continue;
            }
        }
        let path = s.path();
        let panel_ref = (s.group == screens::BASE).then(|| format!("BP:\\{path}"));
        out.push(PanelReport {
            target: target.to_owned(),
            group: s.group.to_owned(),
            name: s.name.clone(),
            path,
            panel_ref,
            actions,
        });
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// Extracting Switch actions (WhenTouch / WhileTouch / WhenRelease)
// ---------------------------------------------------------------------------------------------------------------

/// Extracts the 3 action lists (`on_touch`, `while_pressed`, `on_release`) from a `Switch`'s `class_data`.
/// Supports `CNativeAction` versions 1..=7 and stops right after the 3 lists (without parsing colors/labels).
pub fn parse_switch_actions(class_data: &[u8]) -> R<(Vec<Action>, Vec<Action>, Vec<Action>)> {
    parse_switch_events(class_data).map(|(_, lists)| lists)
}

type SwitchLists = (Vec<Action>, Vec<Action>, Vec<Action>);

pub(crate) fn parse_switch_events(class_data: &[u8]) -> R<(Option<u16>, SwitchLists)> {
    let mut r = Reader::new(class_data);
    let version = r.u32()?;
    if version != 6 {
        return Err(format!("unsupported Switch version {version}"));
    }
    let _save_flags = r.u32()?;
    let m = r.u16()?;
    if m & switch_mask::LAMP != 0 {
        let _ = Expr::parse(&mut r)?;
    }
    if m & switch_mask::MONITOR != 0 {
        let _ = Expr::parse(&mut r)?;
    }
    if m & switch_mask::INTERLOCK != 0 {
        let _ = Expr::parse(&mut r)?;
    }
    if m & switch_mask::VISIBILITY != 0 {
        let _ = Expr::parse(&mut r)?;
    }
    if m & switch_mask::BLINK != 0 {
        let _ = Expr::parse(&mut r)?;
        let _ = r.u16()?;
    }
    if m & switch_mask::RADIO != 0 {
        let _ = r.u16()?;
        let _ = r.u16()?;
        let _ = Expr::parse(&mut r)?;
    }
    let delay = r.u16()?;
    let hold = (m & switch_mask::HOLD_DELAY != 0).then_some(delay);
    let _security_group = r.bstr()?;
    let on_touch = parse_action_list_u32(&mut r)?;
    let while_pressed = parse_action_list_u32(&mut r)?;
    let on_release = parse_action_list_u32(&mut r)?;
    Ok((hold, (on_touch, while_pressed, on_release)))
}

pub(crate) fn walk_ops<'a>(ops: &'a [Action], f: &mut dyn FnMut(&'a Op)) {
    for a in ops {
        f(&a.op);
        if let Op::Decision { if_true, if_false, .. } = &a.op {
            walk_ops(if_true, f);
            walk_ops(if_false, f);
        }
    }
}

type SwitchActionVisitor<'a> = dyn FnMut(&str, &[Action], &[Action], &[Action]) + 'a;

fn walk_switch_nodes(node: &Node, prefix: &str, f: &mut SwitchActionVisitor<'_>) {
    let here = format!("{prefix} › {} «{}»", node.kind(), node.name());
    if node.kind() == "Switch" {
        if let Ok((touch, hold, release)) = parse_switch_actions(node.class_data()) {
            f(&here, &touch, &hold, &release);
        }
    }
    for (_, child) in node.children() {
        walk_switch_nodes(child, &here, f);
    }
}

/// Extracts all scripts in a target: global actions, panel actions, and `Switch` buttons.
pub fn extract_scripts(streams: &BTreeMap<String, Vec<u8>>) -> Vec<ExtractedScript> {
    let mut out = Vec::new();
    let mut push_ops = |loc: &str, ops: &[Action]| {
        walk_ops(ops, &mut |op| {
            if let Op::Script { source, compiled } = op {
                let clean = strip_tag_links(source);
                if !clean.trim().is_empty() {
                    out.push(ExtractedScript { location: loc.to_owned(), source: clean, compiled: compiled.clone() });
                }
            }
        });
    };

    if let Ok(globals) = global_actions_raw(streams) {
        for a in globals {
            let loc = format!("Global Action #{} ({})", a.index, a.trigger.display());
            push_ops(&loc, &a.operations);
        }
    }

    for s in screens::screens(streams) {
        let label = s.label();
        if let Ok(pactions) = panel_actions_raw(streams, &s.dir) {
            for a in pactions {
                let loc = format!("{label} › Action #{} ({})", a.index, a.trigger.display());
                push_ops(&loc, &a.operations);
            }
        }
        if let Some(go) = streams.get(&format!("{}/GraphicalObject", s.dir)) {
            if let Ok(po) = PanelObjects::parse_fast(go) {
                for (_, node) in &po.objects {
                    walk_switch_nodes(node, &label, &mut |here, touch, hold, release| {
                        if !touch.is_empty() {
                            push_ops(&format!("{here} › WhenTouch"), touch);
                        }
                        if !hold.is_empty() {
                            push_ops(&format!("{here} › WhileTouch"), hold);
                        }
                        if !release.is_empty() {
                            push_ops(&format!("{here} › WhenRelease"), release);
                        }
                    });
                }
            }
        }
    }

    out
}

pub(crate) fn parse_panel_id_str(s: &str) -> Option<u32> {
    let s = s.trim();
    if s == "-1" {
        return Some(u32::MAX);
    }
    let s = s.strip_prefix('P').or_else(|| s.strip_prefix('p')).unwrap_or(s);
    s.parse::<u32>().ok()
}

/// Walks all graphical nodes (including inside `Group`s) and invokes `f(location, touch_anim)`
/// for every node carrying a parseable `TouchAnimation` in its header extension.
fn walk_touch_nodes(
    node: &Node,
    prefix: &str,
    f: &mut impl FnMut(&str, &crate::widgets::action::touch::TouchAnimation),
) {
    let here = format!("{prefix} › {} «{}»", node.kind(), node.name());
    if let Some(Ok(touch)) = crate::widgets::action::touch::TouchAnimation::from_node(node) {
        f(&here, &touch);
    }
    for (_, child) in node.children() {
        walk_touch_nodes(child, &here, f);
    }
}

/// Extracts all `PanelID` / `PopupPanelID` references found in global actions, panel actions,
/// `Switch` buttons, and `TouchAnimation` on any graphical object (`Image`, `Rectangle`, `Text`, etc.).
pub fn collect_panel_refs(streams: &BTreeMap<String, Vec<u8>>) -> Vec<PanelIdRef> {
    let mut out = Vec::new();
    fn push_ops(out: &mut Vec<PanelIdRef>, loc: &str, from_popup: bool, ops: &[Action]) {
        walk_ops(ops, &mut |op| match op {
            Op::ChangePanel(p) => {
                if let Some(id) = parse_panel_id_str(p) {
                    out.push(PanelIdRef { location: loc.to_owned(), kind: "ChangePanel", panel_id: id, is_popup: false, from_popup });
                }
            }
            Op::PopupOpen { target, .. } => {
                if let Some(id) = parse_panel_id_str(target) {
                    out.push(PanelIdRef { location: loc.to_owned(), kind: "PopupOpen", panel_id: id, is_popup: true, from_popup });
                }
            }
            Op::PopupOpenCentered(target) => {
                if let Some(id) = parse_panel_id_str(target) {
                    out.push(PanelIdRef { location: loc.to_owned(), kind: "PopupOpenCentered", panel_id: id, is_popup: true, from_popup });
                }
            }
            Op::PopupClose(target) => {
                if let Some(id) = parse_panel_id_str(target) {
                    out.push(PanelIdRef { location: loc.to_owned(), kind: "PopupClose", panel_id: id, is_popup: true, from_popup });
                }
            }
            _ => {}
        });
    }

    if let Ok(globals) = global_actions_raw(streams) {
        for a in globals {
            let loc = format!("Global Action #{}", a.index);
            push_ops(&mut out, &loc, false, &a.operations);
        }
    }

    for s in screens::screens(streams) {
        let label = s.label();
        let from_popup = s.group == screens::POPUP;
        if let Ok(pactions) = panel_actions_raw(streams, &s.dir) {
            for a in pactions {
                let loc = format!("{label} › Action #{}", a.index);
                push_ops(&mut out, &loc, from_popup, &a.operations);
            }
        }
        if let Some(go) = streams.get(&format!("{}/GraphicalObject", s.dir)) {
            if let Ok(po) = PanelObjects::parse_fast(go) {
                for (_, node) in &po.objects {
                    walk_switch_nodes(node, &label, &mut |here, touch, hold, release| {
                        if !touch.is_empty() {
                            push_ops(&mut out, &format!("{here} › WhenTouch"), from_popup, touch);
                        }
                        if !hold.is_empty() {
                            push_ops(&mut out, &format!("{here} › WhileTouch"), from_popup, hold);
                        }
                        if !release.is_empty() {
                            push_ops(&mut out, &format!("{here} › WhenRelease"), from_popup, release);
                        }
                    });
                    walk_touch_nodes(node, &label, &mut |here, touch| {
                        let loc = format!("{here} › TouchAnimation");
                        for r in touch.panel_refs() {
                            out.push(PanelIdRef {
                                location: loc.clone(),
                                kind: r.kind,
                                panel_id: r.panel_id,
                                is_popup: r.is_popup,
                                from_popup,
                            });
                        }
                    });
                }
            }
        }
    }

    out
}

/// Reads `InitialPanelID` from a target's `PrimaryTarget/Document` stream.
///
/// In `PrimaryTarget/Document` (MFC `CArchive`), the `u32` immediately following the 3rd `CString`
/// (the model code, index 2) is the target's `InitialPanelID` (verified across 6 real Vijeo 6.3
/// projects: P1, P2, and P301).
pub fn initial_panel_id(doc: &[u8]) -> Option<u32> {
    let mut ends = Vec::new();
    let mut i = 0;
    while i + 4 <= doc.len() && ends.len() < 3 {
        if doc[i..i + 3] != [0xFF, 0xFE, 0xFF] {
            i += 1;
            continue;
        }
        let (len, start) = match doc[i + 3] {
            0xFF => match doc.get(i + 4..i + 6).map(|x| u16::from_le_bytes([x[0], x[1]])) {
                Some(0xFFFF) => match doc.get(i + 6..i + 10) {
                    Some(x) => (u32::from_le_bytes(x.try_into().unwrap()) as usize, i + 10),
                    None => break,
                },
                Some(n) => (n as usize, i + 6),
                None => break,
            },
            n => (n as usize, i + 4),
        };
        let end = start + 2 * len;
        if end <= doc.len() {
            ends.push(end);
            i = end;
        } else {
            i += 3;
        }
    }
    let at = *ends.get(2)?;
    let id = u32::from_le_bytes(doc.get(at..at + 4)?.try_into().ok()?);
    (id > 0 && id < 1_000_000).then_some(id)
}

/// Updates `InitialPanelID` in `PrimaryTarget/Document`, returning the previous value.
pub fn set_initial_panel_id(doc: &mut [u8], new_id: u32) -> Result<u32, String> {
    if new_id == 0 || new_id >= 1_000_000 {
        return Err(format!("InitialPanelID {new_id} out of range"));
    }
    let mut ends = Vec::new();
    let mut i = 0;
    while i + 4 <= doc.len() && ends.len() < 3 {
        if doc[i..i + 3] != [0xFF, 0xFE, 0xFF] {
            i += 1;
            continue;
        }
        let (len, start) = match doc[i + 3] {
            0xFF => match doc.get(i + 4..i + 6).map(|x| u16::from_le_bytes([x[0], x[1]])) {
                Some(0xFFFF) => match doc.get(i + 6..i + 10) {
                    Some(x) => (u32::from_le_bytes(x.try_into().unwrap()) as usize, i + 10),
                    None => break,
                },
                Some(n) => (n as usize, i + 6),
                None => break,
            },
            n => (n as usize, i + 4),
        };
        let end = start + 2 * len;
        if end <= doc.len() {
            ends.push(end);
            i = end;
        } else {
            i += 3;
        }
    }
    let at = *ends.get(2).ok_or("PrimaryTarget/Document missing 3-CString header")?;
    let slot = doc.get_mut(at..at + 4).ok_or("PrimaryTarget/Document truncated at InitialPanelID")?;
    let old = u32::from_le_bytes(slot.try_into().unwrap());
    slot.copy_from_slice(&new_id.to_le_bytes());
    Ok(old)
}

// ---------------------------------------------------------------------------------------------------------------
// Offline editing of global and panel actions (`ActionsManagerStream`)
// ---------------------------------------------------------------------------------------------------------------

/// Trigger specification for creating or updating an action offline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// Alias for panel `While Open` actions (serialized as `Periodic`).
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
        /// Day bitmask (bit 0 = Sunday … bit 6 = Saturday).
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
        /// Numeric group ID (if omitted, resolved by `group_name` in `TagDb`).
        #[serde(default)]
        group_id: Option<u32>,
        group_name: String,
        condition: String,
    },
}

/// Offline CRUD operation on global or panel actions (`ActionsManagerStream`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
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
    /// `None` fields retain their current values.
    UpdateGlobal {
        index: u32,
        #[serde(default)]
        trigger: Option<ActionTriggerSpec>,
        /// `Some(Some(var))` sets interlock, `Some(None)` clears it, `None` leaves it unchanged.
        #[serde(default)]
        interlock: Option<Option<String>>,
        /// `Some(Some(txt))` sets description, `Some(None)` clears it, `None` leaves it unchanged.
        #[serde(default)]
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
        #[serde(default)]
        interlock: Option<Option<String>>,
        #[serde(default)]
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

/// Result of [`edit_actions_offline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionEditOutcome {
    pub target: String,
    pub changes: Vec<String>,
    pub warnings: Vec<String>,
    pub global_count: usize,
}

/// Resolves a variable (simple, system, or structure member `Inst.Member`) to
/// `(var_id, canonical_name, oid_link)` using `TagDb`.
fn resolve_var_link(db: &TagDb, name: &str) -> Result<(u32, String, String), String> {
    let want = name.trim();
    if want.is_empty() {
        return Err("empty variable name".into());
    }
    let find_any = |q: &str| db.find_var(q).or_else(|| db.vars.iter().find(|v| v.name.eq_ignore_ascii_case(q)));
    if let Some(v) = find_any(want) {
        let parent = v.props.iter().find(|p| p.id == prop::PARENT).and_then(Prop::int).unwrap_or(0);
        let leaf = v.name.rsplit('.').next().unwrap_or(&v.name);
        let mut parts: Vec<String> = db.ancestors(parent).into_iter().map(|(fid, fnm)| format!("{{F,2:1.{fid},{fnm}}}")).collect();
        parts.push(format!("{{T,2:1.{},{leaf}}}", v.id));
        return Ok((v.id, v.name.clone(), parts.join(".")));
    }
    if let Some((inst, member)) = want.rsplit_once('.') {
        if let Some(v) = find_any(inst) {
            let parent = v.props.iter().find(|p| p.id == prop::PARENT).and_then(Prop::int).unwrap_or(0);
            let leaf = v.name.rsplit('.').next().unwrap_or(&v.name);
            let code = v.props.iter().find(|p| p.id == prop::TYPE).and_then(Prop::int);
            if let Some(ty) = code.and_then(|c| db.data_type(c)) {
                if let Some((m_idx, m_name, _)) = ty.members.iter().find(|m| m.1.eq_ignore_ascii_case(member)) {
                    let mut parts: Vec<String> = db.ancestors(parent).into_iter().map(|(fid, fnm)| format!("{{F,2:1.{fid},{fnm}}}")).collect();
                    parts.push(format!("{{T,2:1.{},{leaf}}}", v.id));
                    parts.push(format!("{{T,3:1.{}.{m_idx},{m_name}}}", v.id));
                    return Ok((v.id, format!("{}.{m_name}", v.name), parts.join(".")));
                }
            }
            for e in db.elements(v) {
                let ename = e
                    .props
                    .iter()
                    .find(|p| p.id == prop::NAME)
                    .and_then(Prop::int)
                    .and_then(|id| db.names.name(id));
                if let Some(en) = ename.filter(|en| en.eq_ignore_ascii_case(member)) {
                    let mut parts: Vec<String> = db.ancestors(parent).into_iter().map(|(fid, fnm)| format!("{{F,2:1.{fid},{fnm}}}")).collect();
                    parts.push(format!("{{T,2:1.{},{leaf}}}", v.id));
                    parts.push(format!("{{T,3:1.{}.{},{en}}}", v.id, e.index));
                    return Ok((v.id, format!("{}.{en}", v.name), parts.join(".")));
                }
            }
        }
    }
    Err(format!("variable «{want}» does not exist in the target's TagDatabase"))
}

/// Rewrites `{F,2:2.0,…}.{T,2:2.0,…}` (or `{F/T,2:1.…}`) markers in `raw` with real OIDs from `TagDb`.
fn rewrite_raw_links(raw: &str, db: &TagDb) -> Result<String, String> {
    if raw.is_empty() || (!raw.contains("{F,") && !raw.contains("{T,")) {
        return Ok(raw.to_owned());
    }
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' && i + 5 < bytes.len() && (bytes[i + 1] == b'F' || bytes[i + 1] == b'T') && bytes[i + 2] == b',' {
            let chain_start = i;
            let mut names = Vec::new();
            let mut has_placeholder_or_disk = false;
            let mut pos = i;
            let mut ok = true;
            loop {
                if pos >= bytes.len() || bytes[pos] != b'{' {
                    ok = false;
                    break;
                }
                let Some(rel_end) = raw[pos..].find('}') else {
                    ok = false;
                    break;
                };
                let token = &raw[pos + 1..pos + rel_end];
                if token.contains(":2.0,") || token.contains(":2.0.") || token.contains(":1.") {
                    has_placeholder_or_disk = true;
                }
                let Some((_, seg_name)) = token.rsplit_once(',') else {
                    ok = false;
                    break;
                };
                names.push(seg_name);
                pos += rel_end + 1;
                if pos < bytes.len() && bytes[pos] == b'.' && pos + 1 < bytes.len() && bytes[pos + 1] == b'{' {
                    pos += 1;
                } else {
                    break;
                }
            }
            if ok && has_placeholder_or_disk && !names.is_empty() {
                let full_path = names.join(".");
                let (_, _, resolved) = resolve_var_link(db, &full_path)?;
                out.push_str(&resolved);
                i = pos;
                continue;
            }
            out.push('{');
            i = chain_start + 1;
            continue;
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    Ok(out)
}

fn resolve_expr_oid(e: &mut Expr, db: &TagDb) -> Result<(), String> {
    if !e.raw.is_empty() {
        e.raw = rewrite_raw_links(&e.raw, db)?;
    }
    Ok(())
}

/// Crate-internal wrapper for [`resolve_script_source_oids`] (used by `script::recompile_target_scripts`).
pub(crate) fn resolve_script_source_oids_pub(source: &str, db: &TagDb) -> String {
    resolve_script_source_oids(source, db)
}

/// Rewrites variable identifiers in script source code into linked `{F,…}.{T,…}` format.
fn resolve_script_source_oids(source: &str, db: &TagDb) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len() + 32);
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' || b == b'\'' {
            let q = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == q {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < bytes.len() {
                i += 2;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        if b == b'{' && i + 5 < bytes.len() && (bytes[i + 1] == b'F' || bytes[i + 1] == b'T') && bytes[i + 2] == b',' {
            if let Some(end) = source[i..].find('}') {
                let mut j = i + end + 1;
                while j + 2 < bytes.len() && bytes[j] == b'.' && bytes[j + 1] == b'{' {
                    if let Some(e2) = source[j + 1..].find('}') {
                        j = j + 1 + e2 + 1;
                    } else {
                        break;
                    }
                }
                let chunk = &source[i..j];
                out.push_str(&rewrite_raw_links(chunk, db).unwrap_or_else(|_| chunk.to_owned()));
                i = j;
                continue;
            }
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.') {
                i += 1;
            }
            let ident = &source[start..i];
            let mut cut = ident.len();
            let mut replaced = false;
            loop {
                let cand = &ident[..cut];
                if let Ok((_, _, link)) = resolve_var_link(db, cand) {
                    out.push_str(&link);
                    out.push_str(&ident[cut..]);
                    replaced = true;
                    break;
                }
                match cand.rfind('.') {
                    Some(dot) => cut = dot,
                    None => break,
                }
            }
            if !replaced {
                out.push_str(ident);
            }
            continue;
        }
        let ch = source[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn resolve_actions_oids(list: &mut [Action], db: &TagDb) -> Result<(), String> {
    for a in list {
        match &mut a.op {
            Op::BitSet(e) | Op::BitReset(e) | Op::BitToggle(e) | Op::BitMomentaryOn(e) | Op::BitMomentaryOff(e) => resolve_expr_oid(e, db)?,
            Op::WordSet { dest, value } | Op::WordAdd { dest, value } | Op::WordSubtract { dest, value } => {
                resolve_expr_oid(dest, db)?;
                resolve_expr_oid(value, db)?;
            }
            Op::PopupOpen { x, y, .. } => {
                resolve_expr_oid(x, db)?;
                resolve_expr_oid(y, db)?;
            }
            Op::Script { source, .. } => {
                *source = resolve_script_source_oids(source, db);
            }
            Op::Decision { cond, if_true, if_false } => {
                resolve_expr_oid(cond, db)?;
                resolve_actions_oids(if_true, db)?;
                resolve_actions_oids(if_false, db)?;
            }
            Op::Other { exprs, .. } => {
                for e in exprs {
                    resolve_expr_oid(e, db)?;
                }
            }
            Op::ChangePanel(_) | Op::PreviousPanel | Op::PopupOpenCentered(_) | Op::PopupClose(_) => {}
        }
    }
    Ok(())
}

fn build_trigger(spec: &ActionTriggerSpec, db: &TagDb) -> Result<(Trigger, Option<Expr>), String> {
    match spec {
        ActionTriggerSpec::Periodic { frequency, scheduling } | ActionTriggerSpec::WhileOpen { frequency, scheduling } => {
            if !frequency.is_finite() || *frequency <= 0.0 {
                return Err(format!("invalid periodic frequency: {frequency} (must be > 0)"));
            }
            let sched_in = scheduling.as_deref().unwrap_or("Normal");
            let code = scheduling_code(sched_in)?;
            Ok((Trigger::Periodic { frequency: *frequency, scheduling: scheduling_name(code) }, None))
        }
        ActionTriggerSpec::Scheduled { schedule_kind, hour, minute, repeat_minutes, days_mask } => {
            if *hour > 23 || *minute > 59 {
                return Err(format!("invalid scheduled time: {hour:02}:{minute:02}"));
            }
            let kind_in = schedule_kind.as_deref().unwrap_or("Daily");
            let code = scheduled_kind_code(kind_in)?;
            Ok((
                Trigger::Scheduled {
                    kind: scheduled_kind_name(code),
                    hour: *hour,
                    minute: *minute,
                    repeat_minutes: *repeat_minutes,
                    days_mask: *days_mask,
                },
                None,
            ))
        }
        ActionTriggerSpec::Conditional { variable, condition } => {
            let code = condition_code(condition)?;
            let (_, canonical, _) = resolve_var_link(db, variable)?;
            // CgpDataChangeTrigger expects the tag itself, not the current boolean value.
            let mut expr = if code == 3 { Expr::word_dest(&canonical) } else { Expr::cond(&canonical) };
            resolve_expr_oid(&mut expr, db)?;
            Ok((Trigger::Conditional { variable: canonical, condition: condition_name(code) }, Some(expr)))
        }
        ActionTriggerSpec::Event { event } => {
            let code = event_code(event)?;
            Ok((Trigger::Event { event: event_name(code) }, None))
        }
        ActionTriggerSpec::VariableAlarm { variable, condition } => {
            let code = var_alarm_condition_code(condition)?;
            let (_, canonical, _) = resolve_var_link(db, variable)?;
            let mut expr = Expr::cond(&canonical);
            resolve_expr_oid(&mut expr, db)?;
            Ok((Trigger::VariableAlarm { variable: canonical, condition: var_alarm_condition_name(code) }, Some(expr)))
        }
        ActionTriggerSpec::AlarmGroup { group_id, group_name, condition } => {
            let code = alarm_group_condition_code(condition)?;
            let (id, canonical_name) = match group_id {
                Some(id) => (*id, group_name.trim().to_owned()),
                None => {
                    let want = group_name.trim();
                    let groups = db.groups.get("alarm");
                    let found = groups.and_then(|m| m.iter().find(|(_, n)| n.eq_ignore_ascii_case(want)));
                    match found {
                        Some((&id, name)) => (id, name.clone()),
                        None => {
                            let avail: Vec<&str> = groups.map(|m| m.values().map(String::as_str).collect()).unwrap_or_default();
                            return Err(format!("alarm group «{want}» not found in TagDatabase (available: {avail:?})"));
                        }
                    }
                }
            };
            Ok((
                Trigger::AlarmGroup { group_id: id, group_name: canonical_name, condition: alarm_group_condition_name(code) },
                None,
            ))
        }
    }
}

fn build_interlock(interlock: Option<&str>, db: &TagDb) -> Result<(Option<String>, Option<Expr>), String> {
    let Some(raw) = interlock.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((None, None));
    };
    let (_, canonical, _) = resolve_var_link(db, raw)?;
    let mut expr = Expr::cond(&canonical);
    resolve_expr_oid(&mut expr, db)?;
    Ok((Some(canonical), Some(expr)))
}

/// Offline CRUD operation on global or panel actions using the full [`NativeOperation`] catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum NativeActionEditOp {
    /// Adds a global action to the target.
    AddGlobal {
        trigger: ActionTriggerSpec,
        #[serde(default)]
        interlock: Option<String>,
        #[serde(default)]
        description: Option<String>,
        operations: Vec<NativeOperation>,
    },
    /// Updates an existing global action by 1-based index (`ActionInfo::index`).
    /// `None` fields retain their current values.
    UpdateGlobal {
        index: u32,
        #[serde(default)]
        trigger: Option<ActionTriggerSpec>,
        /// `Some(Some(var))` sets interlock, `Some(None)` clears it, `None` leaves it unchanged.
        #[serde(default)]
        interlock: Option<Option<String>>,
        /// `Some(Some(txt))` sets description, `Some(None)` clears it, `None` leaves it unchanged.
        #[serde(default)]
        description: Option<Option<String>>,
        #[serde(default)]
        operations: Option<Vec<NativeOperation>>,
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
        operations: Vec<NativeOperation>,
    },
    /// Updates an existing panel action by 1-based index.
    UpdatePanelAction {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        index: u32,
        #[serde(default)]
        trigger: Option<ActionTriggerSpec>,
        #[serde(default)]
        interlock: Option<Option<String>>,
        #[serde(default)]
        description: Option<Option<String>>,
        #[serde(default)]
        operations: Option<Vec<NativeOperation>>,
    },
    /// Deletes an existing panel action by 1-based index.
    DeletePanelAction {
        #[serde(default)]
        group: Option<String>,
        panel: String,
        index: u32,
    },
}

impl From<&ActionEditOp> for NativeActionEditOp {
    fn from(op: &ActionEditOp) -> Self {
        match op {
            ActionEditOp::AddGlobal { trigger, interlock, description, operations } => NativeActionEditOp::AddGlobal {
                trigger: trigger.clone(),
                interlock: interlock.clone(),
                description: description.clone(),
                operations: operations.iter().map(NativeOperation::from).collect(),
            },
            ActionEditOp::UpdateGlobal { index, trigger, interlock, description, operations } => NativeActionEditOp::UpdateGlobal {
                index: *index,
                trigger: trigger.clone(),
                interlock: interlock.clone(),
                description: description.clone(),
                operations: operations.as_ref().map(|v| v.iter().map(NativeOperation::from).collect()),
            },
            ActionEditOp::DeleteGlobal { index } => NativeActionEditOp::DeleteGlobal { index: *index },
            ActionEditOp::AddPanelAction { group, panel, trigger, interlock, description, operations } => {
                NativeActionEditOp::AddPanelAction {
                    group: group.clone(),
                    panel: panel.clone(),
                    trigger: trigger.clone(),
                    interlock: interlock.clone(),
                    description: description.clone(),
                    operations: operations.iter().map(NativeOperation::from).collect(),
                }
            }
            ActionEditOp::UpdatePanelAction { group, panel, index, trigger, interlock, description, operations } => {
                NativeActionEditOp::UpdatePanelAction {
                    group: group.clone(),
                    panel: panel.clone(),
                    index: *index,
                    trigger: trigger.clone(),
                    interlock: interlock.clone(),
                    description: description.clone(),
                    operations: operations.as_ref().map(|v| v.iter().map(NativeOperation::from).collect()),
                }
            }
            ActionEditOp::DeletePanelAction { group, panel, index } => NativeActionEditOp::DeletePanelAction {
                group: group.clone(),
                panel: panel.clone(),
                index: *index,
            },
        }
    }
}

/// Returns `(var_id, canonical_name, oid_link, data_type_name)` for a variable in `TagDb`.
fn resolve_var_with_type(db: &TagDb, name: &str) -> Result<(u32, String, String, String), String> {
    let (id, canonical, link) = resolve_var_link(db, name)?;
    let dtype = var_data_type(db, &canonical).unwrap_or_default();
    Ok((id, canonical, link, dtype))
}

fn var_data_type(db: &TagDb, name: &str) -> Option<String> {
    let find_any = |q: &str| db.find_var(q).or_else(|| db.vars.iter().find(|v| v.name.eq_ignore_ascii_case(q)));
    if let Some(v) = find_any(name) {
        let code = v.props.iter().find(|p| p.id == prop::TYPE).and_then(Prop::int);
        return Some(db.data_type_name(code));
    }
    if let Some((inst, member)) = name.rsplit_once('.') {
        if let Some(v) = find_any(inst) {
            let code = v.props.iter().find(|p| p.id == prop::TYPE).and_then(Prop::int);
            if let Some(ty) = code.and_then(|c| db.data_type(c)) {
                if let Some((_, _, mcode)) = ty.members.iter().find(|m| m.1.eq_ignore_ascii_case(member)) {
                    return Some(db.data_type_name(Some(*mcode)));
                }
            }
            for e in db.elements(v) {
                let ename = e
                    .props
                    .iter()
                    .find(|p| p.id == prop::NAME)
                    .and_then(Prop::int)
                    .and_then(|id| db.names.name(id));
                if ename.is_some_and(|en| en.eq_ignore_ascii_case(member)) {
                    let ecode = e.props.iter().find(|p| p.id == prop::TYPE).and_then(Prop::int);
                    return Some(db.data_type_name(ecode));
                }
            }
        }
    }
    None
}

fn is_float_var(db: &TagDb, name: &str) -> bool {
    var_data_type(db, name).is_some_and(|t| matches!(t.to_ascii_uppercase().as_str(), "REAL" | "FLOAT"))
}

fn parse_int_literal(s: &str) -> Option<i64> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<i64>().ok()
    }
}

fn float_constant(value: &str, context: &str) -> Expr {
    Expr {
        raw: value.to_owned(),
        compiled: value.to_owned(),
        compiled2: context.to_owned(),
        kind: 0,
        l24: 0x80,
        l28: 5,
        l2c: 1,
        lists: Default::default(),
        l30: 0x80,
        flags: 6,
        placeholders: Vec::new(),
    }
}

fn build_word_value_expr(value: &str, dest_compiled: &str, is_float_dest: bool, l28_expr: u32, db: &TagDb) -> Result<Expr, String> {
    let t = value.trim();
    if t.is_empty() {
        return Err("empty word operation value".into());
    }
    if parse_int_literal(t).is_some() {
        return Ok(if is_float_dest {
            float_constant(t, dest_compiled)
        } else {
            Expr::constant(t, dest_compiled)
        });
    }
    if t.parse::<f64>().is_ok() {
        return Ok(float_constant(t, dest_compiled));
    }
    if let Ok((_, canon, _, dtype)) = resolve_var_with_type(db, t) {
        let mut e = if matches!(dtype.to_ascii_uppercase().as_str(), "REAL" | "FLOAT") {
            Expr::float_value(&canon)
        } else {
            Expr::int_value(&canon)
        };
        resolve_expr_oid(&mut e, db)?;
        return Ok(e);
    }
    let kind = if is_float_dest { ValueKind::Float } else { ValueKind::Int };
    let mut e = Expr::parse_value_with(t, kind, l28_expr, |v| is_float_var(db, v))?;
    resolve_expr_oid(&mut e, db)?;
    Ok(e)
}

fn build_string_dest_expr(canonical: &str, link: String) -> Expr {
    let tag = format!("TagDB.{canonical}");
    Expr {
        raw: link,
        compiled: tag.clone(),
        compiled2: tag.clone(),
        kind: 0,
        l24: 0x410,
        l28: 2,
        l2c: 2,
        lists: [
            format!("{canonical}\n"),
            format!("{tag}\n"),
            String::new(),
            format!("{tag}\n"),
            String::new(),
            String::new(),
            String::new(),
        ],
        l30: 0x10,
        flags: 6,
        placeholders: Vec::new(),
    }
}

fn build_string_value_expr(value: &str, dest_compiled: &str, db: &TagDb) -> Expr {
    let t = value.trim();
    let is_quoted = t.len() >= 2 && t.starts_with('"') && t.ends_with('"');
    if !is_quoted {
        if let Ok((_, canon, link)) = resolve_var_link(db, t) {
            let tag = format!("TagDB.{canon}");
            let c = format!("({tag}.getStringValue(0))");
            return Expr {
                raw: link,
                compiled: c.clone(),
                compiled2: c,
                kind: 0,
                l24: 0x100,
                l28: 5,
                l2c: 2,
                lists: [
                    format!("{canon}\n"),
                    format!("{tag}\n"),
                    String::new(),
                    format!("{tag}\n"),
                    String::new(),
                    String::new(),
                    String::new(),
                ],
                l30: 0x100,
                flags: 6,
                placeholders: Vec::new(),
            };
        }
    }
    let quoted = if is_quoted {
        t.to_owned()
    } else {
        let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    };
    Expr {
        raw: quoted.clone(),
        compiled: quoted,
        compiled2: dest_compiled.to_owned(),
        kind: 0,
        l24: 0x100,
        l28: 5,
        l2c: 1,
        lists: Default::default(),
        l30: 0x100,
        flags: 6,
        placeholders: Vec::new(),
    }
}

fn resolve_user_language(query: &str, lang_info: Option<&crate::langdb::LanguageTableInfo>) -> Result<String, String> {
    let q = query.trim().trim_end_matches(':').trim();
    if q.is_empty() {
        return Err("empty user language".into());
    }
    let info = lang_info.ok_or("target has no LangManagerData stream to resolve user language")?;
    if let Some(l) = info.languages.iter().find(|l| l.name.eq_ignore_ascii_case(q)) {
        let num = l.number.unwrap_or((l.index + 1) as u32);
        return Ok(format!("{num}:"));
    }
    let num_str = q.strip_prefix('L').or_else(|| q.strip_prefix('l')).unwrap_or(q);
    if let Ok(n) = num_str.parse::<u32>() {
        if let Some(l) = info.languages.iter().find(|l| l.number.unwrap_or((l.index + 1) as u32) == n) {
            let num = l.number.unwrap_or((l.index + 1) as u32);
            return Ok(format!("{num}:"));
        }
    }
    let avail: Vec<String> = info
        .languages
        .iter()
        .map(|l| format!("{}: {}", l.number.unwrap_or((l.index + 1) as u32), l.name))
        .collect();
    Err(format!("user language «{q}» not found in target (available: {})", avail.join(", ")))
}

fn collect_native_scripts(ops: &[NativeOperation], frame_present: bool, out: &mut Vec<String>) {
    for op in ops {
        match op {
            NativeOperation::Script { script, compiled } => {
                if frame_present || compiled.as_deref().map(str::trim).unwrap_or("").is_empty() {
                    out.push(crate::script::normalize(script));
                }
            }
            NativeOperation::Decision { if_true, if_false, .. } => {
                collect_native_scripts(if_true, frame_present, out);
                collect_native_scripts(if_false, frame_present, out);
            }
            _ => {}
        }
    }
}

fn build_native_op(
    op: &NativeOperation,
    all_screens: &[ScreenFile],
    compiled: &BTreeMap<String, String>,
    db: &TagDb,
    lang_info: Option<&crate::langdb::LanguageTableInfo>,
    in_popup: bool,
) -> Result<Op, String> {
    use native_kind::*;
    match op {
        NativeOperation::BitSet { variable } => {
            let (_, canon, _) = resolve_var_link(db, variable)?;
            let mut e = Expr::bit_dest(&canon);
            resolve_expr_oid(&mut e, db)?;
            Ok(Op::BitSet(e))
        }
        NativeOperation::BitReset { variable } => {
            let (_, canon, _) = resolve_var_link(db, variable)?;
            let mut e = Expr::bit_dest(&canon);
            resolve_expr_oid(&mut e, db)?;
            Ok(Op::BitReset(e))
        }
        NativeOperation::BitToggle { variable } => {
            let (_, canon, _) = resolve_var_link(db, variable)?;
            let mut e = Expr::bit_dest(&canon);
            resolve_expr_oid(&mut e, db)?;
            Ok(Op::BitToggle(e))
        }
        NativeOperation::BitMomentaryOn { variable } => {
            let (_, canon, _) = resolve_var_link(db, variable)?;
            let mut e = Expr::bit_dest(&canon);
            resolve_expr_oid(&mut e, db)?;
            Ok(Op::BitMomentaryOn(e))
        }
        NativeOperation::BitMomentaryOff { variable } => {
            let (_, canon, _) = resolve_var_link(db, variable)?;
            let mut e = Expr::bit_dest(&canon);
            resolve_expr_oid(&mut e, db)?;
            Ok(Op::BitMomentaryOff(e))
        }
        NativeOperation::WordSet { variable, value }
        | NativeOperation::WordAdd { variable, value }
        | NativeOperation::WordSubtract { variable, value } => {
            let (_, canon, _, dtype) = resolve_var_with_type(db, variable)?;
            let is_float = matches!(dtype.to_ascii_uppercase().as_str(), "REAL" | "FLOAT");
            let mut dest = Expr::word_dest(&canon);
            if is_float {
                dest.l30 = 8;
            }
            resolve_expr_oid(&mut dest, db)?;
            let val = build_word_value_expr(value, &dest.compiled, is_float, 0x1005, db)?;
            Ok(match op {
                NativeOperation::WordSet { .. } => Op::WordSet { dest, value: val },
                NativeOperation::WordAdd { .. } => Op::WordAdd { dest, value: val },
                _ => Op::WordSubtract { dest, value: val },
            })
        }
        NativeOperation::WordAnd { variable, value }
        | NativeOperation::WordOr { variable, value }
        | NativeOperation::WordXor { variable, value } => {
            let (_, canon, _) = resolve_var_link(db, variable)?;
            let mut dest = Expr::word_dest(&canon);
            dest.l24 = 0x404;
            dest.l30 = 4;
            resolve_expr_oid(&mut dest, db)?;
            let val = build_word_value_expr(value, &dest.compiled, false, 5, db)?;
            let kind = match op {
                NativeOperation::WordAnd { .. } => WORD_AND,
                NativeOperation::WordOr { .. } => WORD_OR,
                _ => WORD_XOR,
            };
            Ok(Op::Other { kind, exprs: vec![dest, val], strings: Vec::new() })
        }
        NativeOperation::StringOverwrite { variable, value } | NativeOperation::StringAdd { variable, value } => {
            let (_, canon, link) = resolve_var_link(db, variable)?;
            let dest = build_string_dest_expr(&canon, link);
            let src = build_string_value_expr(value, &dest.compiled, db);
            let kind = match op {
                NativeOperation::StringOverwrite { .. } => STRING_OVERWRITE,
                _ => STRING_ADD,
            };
            Ok(Op::Other { kind, exprs: vec![dest, src], strings: Vec::new() })
        }
        NativeOperation::ChangePanel { panel } => {
            let s = screens::find_screen(all_screens, Some(screens::BASE), panel)?;
            Ok(Op::ChangePanel(s.id.to_string()))
        }
        NativeOperation::PreviousPanel => Ok(Op::PreviousPanel),
        NativeOperation::OpenPopup { popup, x, y } => {
            let s = screens::find_screen(all_screens, Some(screens::POPUP), popup)?;
            match (x, y) {
                (Some(xv), Some(yv)) => Ok(Op::PopupOpen {
                    x: Expr::constant(&xv.to_string(), ""),
                    y: Expr::constant(&yv.to_string(), ""),
                    target: s.id.to_string(),
                }),
                (None, None) => Ok(Op::PopupOpenCentered(s.id.to_string())),
                _ => Err("OpenPopup requires both `x` and `y` when specifying a position (omit both for centered)".into()),
            }
        }
        NativeOperation::ClosePopup { popup } => {
            if in_popup && (popup.trim() == "-1" || popup.trim().eq_ignore_ascii_case("self")) {
                return Ok(Op::PopupClose("-1".to_owned()));
            }
            let s = screens::find_screen(all_screens, Some(screens::POPUP), popup)?;
            Ok(Op::PopupClose(s.id.to_string()))
        }
        NativeOperation::PlaySound { file, repeat } => {
            let f = file.trim();
            if f.is_empty() {
                return Err("PlaySound requires a non-empty sound file name".into());
            }
            let kind = if *repeat { PLAY_SOUND_REPEAT } else { PLAY_SOUND };
            Ok(Op::Other { kind, exprs: Vec::new(), strings: vec![f.to_owned()] })
        }
        NativeOperation::StopSound => Ok(Op::Other { kind: STOP_SOUND, exprs: Vec::new(), strings: Vec::new() }),
        NativeOperation::Beep => Ok(Op::Script {
            source: crate::script::BEEP_SOURCE.to_owned(),
            compiled: crate::script::BEEP_COMPILED_JAVA.to_owned(),
        }),
        NativeOperation::Login => Ok(Op::Other { kind: LOGIN_SCREEN, exprs: Vec::new(), strings: Vec::new() }),
        NativeOperation::Logout => Ok(Op::Other { kind: LOGOUT, exprs: Vec::new(), strings: Vec::new() }),
        NativeOperation::LockInput => Ok(Op::Other { kind: LOCK_INPUT, exprs: Vec::new(), strings: Vec::new() }),
        NativeOperation::UnlockInput => Ok(Op::Other { kind: UNLOCK_INPUT, exprs: Vec::new(), strings: Vec::new() }),
        NativeOperation::RestartRuntime => Ok(Op::Other { kind: RESTART_RUNTIME, exprs: Vec::new(), strings: Vec::new() }),
        NativeOperation::ExitRuntime => Ok(Op::Other { kind: EXIT_RUNTIME, exprs: Vec::new(), strings: Vec::new() }),
        NativeOperation::Configuration => Ok(Op::Other { kind: CONFIGURATION, exprs: Vec::new(), strings: Vec::new() }),
        NativeOperation::EventLog => Ok(Op::Other { kind: EVENT_LOG, exprs: Vec::new(), strings: Vec::new() }),
        NativeOperation::OpenAlarmPanel => Ok(Op::Other { kind: OPEN_ALARM_PANEL, exprs: Vec::new(), strings: Vec::new() }),
        NativeOperation::ControllerStart => Ok(Op::Other { kind: CONTROLLER_START, exprs: Vec::new(), strings: Vec::new() }),
        NativeOperation::ControllerStop => Ok(Op::Other { kind: CONTROLLER_STOP, exprs: Vec::new(), strings: Vec::new() }),
        NativeOperation::BacklightColor { color } => Ok(Op::Other {
            kind: BACKLIGHT_COLOR,
            exprs: Vec::new(),
            strings: vec![color.to_string()],
        }),
        NativeOperation::SetLanguage { language } => {
            let encoded = resolve_user_language(language, lang_info)?;
            Ok(Op::Other { kind: SET_USER_LANGUAGE, exprs: Vec::new(), strings: vec![encoded] })
        }
        NativeOperation::SetSystemLanguage { language } => {
            let (code, name) = parse_system_language(language)?;
            Ok(Op::Other {
                kind: SET_SYSTEM_LANGUAGE,
                exprs: Vec::new(),
                strings: vec![format!("{code}: {name}")],
            })
        }
        NativeOperation::Delay { ms } => {
            let t = ms.trim();
            if t.is_empty() {
                return Err("Delay requires a duration in milliseconds (constant or variable)".into());
            }
            if let Some(n) = parse_int_literal(t) {
                if n < 0 {
                    return Err(format!("Delay duration must be non-negative (got {n})"));
                }
            }
            let expr = build_word_value_expr(t, "", false, 5, db)?;
            Ok(Op::Other { kind: DELAY, exprs: vec![expr], strings: Vec::new() })
        }
        NativeOperation::AlarmSummary { operation, alarm_summary, jump_value } => {
            let (code, canon) = parse_alarm_summary_op(operation)?;
            let summary = alarm_summary.trim();
            if summary.is_empty() {
                return Err(format!("AlarmSummary ({canon}) requires a non-empty `alarm_summary` object name"));
            }
            if code == ALARM_JUMP {
                let jv = jump_value
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("AlarmSummary Jump operation requires `jump_value`")?;
                let expr = build_word_value_expr(jv, "", false, 5, db)?;
                Ok(Op::Other { kind: code, exprs: vec![expr], strings: vec![summary.to_owned()] })
            } else {
                if jump_value.as_deref().map(str::trim).is_some_and(|s| !s.is_empty()) {
                    return Err(format!("AlarmSummary ({canon}) does not accept `jump_value` (only Jump does)"));
                }
                Ok(Op::Other { kind: code, exprs: Vec::new(), strings: vec![summary.to_owned()] })
            }
        }
        NativeOperation::Script { script, compiled: precompiled } => {
            let norm = crate::script::normalize(script);
            let java = if let Some(j) = compiled.get(&norm) {
                j.clone()
            } else if let Some(j) = precompiled.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                j.to_owned()
            } else {
                return Err("script could not be compiled offline (provide `frame_dir` with ScriptEngine.dll)".into());
            };
            Ok(Op::Script {
                source: resolve_script_source_oids(&norm, db),
                compiled: java,
            })
        }
        NativeOperation::Decision { condition, if_true, if_false } => {
            let mut cond = Expr::parse_cond_with(condition, |v| is_float_var(db, v))?;
            resolve_expr_oid(&mut cond, db)?;
            let built_true = build_native_operations(if_true, all_screens, compiled, db, lang_info, in_popup)?;
            let built_false = build_native_operations(if_false, all_screens, compiled, db, lang_info, in_popup)?;
            Ok(Op::Decision { cond, if_true: built_true, if_false: built_false })
        }
        NativeOperation::Other { kind, exprs, strings, .. } => {
            let (ne, ns) = action::layout(*kind)
                .ok_or_else(|| format!("unsupported CNativeAction kind {kind:#x}"))?;
            if exprs.len() != ne || strings.len() != ns {
                return Err(format!(
                    "operation kind {kind:#x} ({}) expects {ne} expression(s) and {ns} string(s), got {} and {}",
                    native_op_name(*kind),
                    exprs.len(),
                    strings.len()
                ));
            }
            let mut built_exprs = Vec::with_capacity(ne);
            for raw in exprs {
                built_exprs.push(build_word_value_expr(raw, "", false, 5, db)?);
            }
            Ok(Op::Other { kind: *kind, exprs: built_exprs, strings: strings.clone() })
        }
    }
}

fn build_native_operations(
    ops: &[NativeOperation],
    all_screens: &[ScreenFile],
    compiled: &BTreeMap<String, String>,
    db: &TagDb,
    lang_info: Option<&crate::langdb::LanguageTableInfo>,
    in_popup: bool,
) -> Result<Vec<Action>, String> {
    let mut out = Vec::with_capacity(ops.len());
    for (idx, op) in ops.iter().enumerate() {
        let built = build_native_op(op, all_screens, compiled, db, lang_info, in_popup)?;
        out.push(Action::new(built, (idx + 1) as u32));
    }
    resolve_actions_oids(&mut out, db)?;
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------
// Panel `StatusFlags` variable-OID synchronization
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct PanelStatusFlags {
    flags: u32,
    version: u16,
    deps: Vec<String>,
    tail: Vec<u8>,
}

impl PanelStatusFlags {
    fn empty() -> Self {
        Self { flags: 0, version: 2, deps: Vec::new(), tail: vec![0, 0, 0, 0, 0] }
    }

    fn parse(b: &[u8]) -> Result<Self, String> {
        if b.len() < 8 {
            return Err("StatusFlags is too short".into());
        }
        let flags = u32::from_le_bytes(b[0..4].try_into().unwrap());
        let version = u16::from_le_bytes(b[4..6].try_into().unwrap());
        let n = u16::from_le_bytes(b[6..8].try_into().unwrap()) as usize;
        let mut p = 8;
        let mut deps = Vec::with_capacity(n);
        for _ in 0..n {
            if p + 4 > b.len() {
                return Err("StatusFlags truncated while reading dependencies".into());
            }
            let len = u32::from_le_bytes(b[p..p + 4].try_into().unwrap()) as usize;
            p += 4;
            if len < 2 || !len.is_multiple_of(2) || p + len > b.len() {
                return Err("StatusFlags: invalid dependency string".into());
            }
            let body = &b[p..p + len];
            if body[len - 2..] != [0, 0] {
                return Err("StatusFlags: dependency missing NUL terminator".into());
            }
            let units: Vec<u16> = body[..len - 2]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            deps.push(String::from_utf16(&units).map_err(|_| "StatusFlags: invalid UTF-16".to_owned())?);
            p += len;
        }
        Ok(Self { flags, version, deps, tail: b[p..].to_vec() })
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + self.deps.len() * 16 + self.tail.len());
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&(self.deps.len() as u16).to_le_bytes());
        for s in &self.deps {
            let mut u: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
            u.extend_from_slice(&[0, 0]);
            out.extend_from_slice(&(u.len() as u32).to_le_bytes());
            out.extend_from_slice(&u);
        }
        out.extend_from_slice(&self.tail);
        out
    }

    fn update_var_deps(&mut self, var_ids: &[u32]) {
        let non_vars: Vec<String> = self.deps.iter().filter(|s| !s.starts_with("(1)")).cloned().collect();
        let mut next = Vec::with_capacity(var_ids.len() + non_vars.len());
        let mut seen = BTreeSet::new();
        for &id in var_ids {
            if seen.insert(id) {
                next.push(format!("(1){id}"));
            }
        }
        next.extend(non_vars);
        self.deps = next;
    }
}

fn scan_var_ids_in_str(s: &str, out: &mut Vec<u32>, seen: &mut BTreeSet<u32>) {
    let mut rest = s;
    while let Some(i) = rest.find("{T,") {
        rest = &rest[i + 3..];
        let Some(end) = rest.find('}') else { break };
        let body = &rest[..end];
        rest = &rest[end..];
        if let Some((_, tail)) = body.split_once(":1.") {
            if let Some((ids, _)) = tail.split_once(',') {
                if let Some(id) = ids.split('.').next().and_then(|x| x.parse::<u32>().ok()) {
                    if id != 0 && seen.insert(id) {
                        out.push(id);
                    }
                }
            }
        }
    }
}

fn collect_ops_var_ids(ops: &[Action], out: &mut Vec<u32>, seen: &mut BTreeSet<u32>) {
    for a in ops {
        match &a.op {
            Op::BitSet(e) | Op::BitReset(e) | Op::BitToggle(e) | Op::BitMomentaryOn(e) | Op::BitMomentaryOff(e) => {
                scan_var_ids_in_str(&e.raw, out, seen);
            }
            Op::WordSet { dest, value } | Op::WordAdd { dest, value } | Op::WordSubtract { dest, value } => {
                scan_var_ids_in_str(&dest.raw, out, seen);
                scan_var_ids_in_str(&value.raw, out, seen);
            }
            Op::PopupOpen { x, y, .. } => {
                scan_var_ids_in_str(&x.raw, out, seen);
                scan_var_ids_in_str(&y.raw, out, seen);
            }
            Op::Script { source, .. } => scan_var_ids_in_str(source, out, seen),
            Op::Decision { cond, if_true, if_false } => {
                scan_var_ids_in_str(&cond.raw, out, seen);
                collect_ops_var_ids(if_true, out, seen);
                collect_ops_var_ids(if_false, out, seen);
            }
            Op::Other { exprs, strings, .. } => {
                for e in exprs {
                    scan_var_ids_in_str(&e.raw, out, seen);
                }
                for s in strings {
                    scan_var_ids_in_str(s, out, seen);
                }
            }
            Op::ChangePanel(_) | Op::PreviousPanel | Op::PopupOpenCentered(_) | Op::PopupClose(_) => {}
        }
    }
}

fn collect_actions_var_ids(actions: &[StoredAction], out: &mut Vec<u32>, seen: &mut BTreeSet<u32>) {
    for a in actions {
        if let Some(e) = &a.interlock_expr {
            scan_var_ids_in_str(&e.raw, out, seen);
        }
        if let Some(e) = &a.trigger_expr {
            scan_var_ids_in_str(&e.raw, out, seen);
        }
        collect_ops_var_ids(&a.operations, out, seen);
    }
}

fn collect_node_var_ids(n: &Node, out: &mut Vec<u32>, seen: &mut BTreeSet<u32>) {
    for s in strings_in(&n.own_bytes(), 0) {
        scan_var_ids_in_str(&s, out, seen);
    }
    for (_, c) in n.children() {
        collect_node_var_ids(c, out, seen);
    }
}

/// Synchronizes `<panel_dir>/StatusFlags` variable dependencies (`(1)<oid>`) from both
/// `<panel_dir>/GraphicalObject` and the updated panel actions, preserving all non-`(1)` entries.
pub(crate) fn sync_panel_status_flags(
    cfb: &mut CompoundFile<Cursor<Vec<u8>>>,
    panel_dir: &str,
    panel_actions: &[StoredAction],
) -> Result<(), String> {
    let status_path = format!("{panel_dir}/StatusFlags");
    let existing = crate::swx::stream(cfb, &status_path);
    let mut var_ids = Vec::new();
    let mut seen = BTreeSet::new();

    if let Some(go) = crate::swx::stream(cfb, &format!("{panel_dir}/GraphicalObject")) {
        if let Ok(po) = PanelObjects::parse_fast(&go) {
            for (_, node) in &po.objects {
                collect_node_var_ids(node, &mut var_ids, &mut seen);
            }
        }
    }
    collect_actions_var_ids(panel_actions, &mut var_ids, &mut seen);

    if existing.is_none() && var_ids.is_empty() {
        return Ok(());
    }
    let mut sf = match existing {
        Some(b) if !b.is_empty() => PanelStatusFlags::parse(&b)?,
        _ => PanelStatusFlags::empty(),
    };
    sf.update_var_deps(&var_ids);
    let encoded = sf.encode();
    let _ = PanelStatusFlags::parse(&encoded).map_err(|e| format!("internal verification of {status_path}: {e}"))?;
    ensure_parent_storage(cfb, &status_path)?;
    crate::swx::write_stream(cfb, &status_path, &encoded).map_err(|e| e.to_string())?;
    Ok(())
}

fn compile_action_scripts(
    db: &TagDb,
    all_screens: &[ScreenFile],
    target_cfg: &vijeo_core::TargetConfig,
    sources: &[String],
    frame_dir: Option<&Path>,
) -> Result<BTreeMap<String, String>, String> {
    let mut unique = Vec::new();
    for s in sources {
        if !unique.contains(s) {
            unique.push(s.clone());
        }
    }
    if unique.is_empty() {
        return Ok(BTreeMap::new());
    }
    let dir = frame_dir.ok_or("Script actions require `frame_dir` with ScriptEngine.dll for offline compilation")?;
    if !crate::script::is_available(dir) {
        return Err(format!("ScriptEngine.dll not found in {}", dir.display()));
    }
    let symbols = crate::script::symbols_from_tagdb(db);
    let objects = crate::script::collect_target_objects(db, all_screens, target_cfg);
    let compiled = crate::script::compile_with_objects(dir, &symbols, &objects, &unique).map_err(|e| e.to_string())?;
    let mut out = BTreeMap::new();
    for (src, res) in unique.into_iter().zip(compiled) {
        if let Some(java) = res.compiled {
            out.insert(src, java);
        } else {
            return Err(format!("script failed to compile: {}", crate::script::describe(&res.errors)));
        }
    }
    Ok(out)
}

fn find_graphics_component_in_cfb(cfb: &CompoundFile<Cursor<Vec<u8>>>, target_storage: &str) -> String {
    let prefix = format!("/Targets/{target_storage}/");
    let paths: Vec<String> = cfb
        .walk()
        .filter(|e| e.is_stream())
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .filter(|p| p.starts_with(&prefix))
        .collect();
    paths
        .iter()
        .find_map(|p| p.split_once("/WindowList/BasePanelsList/").map(|(c, _)| c.to_owned()))
        .or_else(|| {
            paths.iter().find_map(|p| {
                let (c, _) = p.split_once("/ActionsManagerStorage/ActionsManagerStream")?;
                (!c.contains("/WindowList/") && !c.contains("/PopupWindowList/")).then(|| c.to_owned())
            })
        })
        .unwrap_or_else(|| format!("/Targets/{target_storage}/Component 1"))
}

fn load_action_stream(cfb: &mut CompoundFile<Cursor<Vec<u8>>>, path: &str) -> Result<(StreamHeader, Vec<StoredAction>), String> {
    match crate::swx::stream(cfb, path) {
        Some(bytes) if !bytes.is_empty() => parse_stream_with_header(&bytes),
        _ => Ok((StreamHeader::default(), Vec::new())),
    }
}

fn preflight_action(
    owner: &str,
    action: &StoredAction,
    db: &TagDb,
    caps: &crate::validator::rules::hmi::HmiCapabilities,
) -> Result<(), String> {
    crate::validator::rules::hmi::preflight_stored_action(owner, action, db, caps)
}

fn target_panel_security_enabled(cfb: &mut CompoundFile<Cursor<Vec<u8>>>, target_storage: &str) -> bool {
    let prefix = format!("/Targets/{target_storage}/");
    let path = cfb
        .walk()
        .filter(|e| e.is_stream())
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .find(|p| p.starts_with(&prefix) && p.ends_with("/SecurityManagerStorage/SecurityManagerStream"));
    let Some(p) = path else { return false };
    let Some(bytes) = crate::swx::stream(cfb, &p) else { return false };
    let mut r = Reader::new(&bytes);
    if r.u16().is_err() || r.bstr().is_err() {
        return false;
    }
    r.bytes(5).is_ok_and(|hf| hf[4] != 0)
}

fn ops_contain_login_or_logout(ops: &[NativeOperation]) -> bool {
    ops.iter().any(|op| match op {
        NativeOperation::Login | NativeOperation::Logout => true,
        NativeOperation::Decision { if_true, if_false, .. } => {
            ops_contain_login_or_logout(if_true) || ops_contain_login_or_logout(if_false)
        }
        _ => false,
    })
}

fn ensure_parent_storage(cfb: &mut CompoundFile<Cursor<Vec<u8>>>, stream_path: &str) -> Result<(), String> {
    if let Some((parent, _)) = stream_path.rsplit_once('/') {
        if !parent.is_empty() && !cfb.exists(parent) {
            cfb.create_storage_all(parent)
                .map_err(|e| format!("failed to create storage {parent}: {e}"))?;
        }
    }
    Ok(())
}

/// Edits global and panel actions (`ActionsManagerStream`) directly in an in-memory `.SwxCF`
/// using the full [`NativeOperation`] catalog (zero-script native actions and mixed native+script actions).
///
/// Automatically resolves variable OID links (`{F,…}.{T,…}`) against `TagDatabase`, resolves panel/popup
/// IDs and user/system languages, compiles any [`NativeOperation::Script`] via `ScriptEngine.dll` when
/// `frame_dir` is provided, and synchronizes `<panel_dir>/StatusFlags` variable dependencies for every
/// modified panel.
pub fn edit_native_actions_offline(
    cfb: &mut CompoundFile<Cursor<Vec<u8>>>,
    target_index: usize,
    ops: &[NativeActionEditOp],
    frame_dir: Option<&Path>,
    dry_run: bool,
) -> Result<ActionEditOutcome, String> {
    if ops.is_empty() {
        return Err("no action operations provided".into());
    }
    let targets = crate::swx::read_targets(cfb, None);
    let target_cfg = targets
        .get(target_index)
        .ok_or_else(|| format!("target_index {target_index} out of range (project has {} target(s))", targets.len()))?
        .clone();
    let target_name = target_cfg.name.clone();

    let t_bytes = crate::swx::stream(cfb, "/Services/TagDatabase").ok_or(".SwxCF is missing /Services/TagDatabase")?;
    let ns_bytes = crate::swx::stream(cfb, "/Services/NameServer").ok_or(".SwxCF is missing /Services/NameServer")?;
    let mut db = TagDb::parse(t_bytes, ns_bytes).map_err(|e| e.to_string())?;
    db.select(target_index).map_err(|e| e.to_string())?;

    let all_screens = screens::list_screens(cfb, target_index, false);
    let lang_info = crate::langdb::load(cfb, target_index)
        .and_then(|(_, r)| r.ok())
        .map(|tbl| tbl.list_languages());

    // Collect and compile all scripts before mutating anything.
    let mut script_sources = Vec::new();
    let frame_present = frame_dir.is_some();
    for op in ops {
        let list_opt = match op {
            NativeActionEditOp::AddGlobal { operations, .. } | NativeActionEditOp::AddPanelAction { operations, .. } => {
                Some(operations.as_slice())
            }
            NativeActionEditOp::UpdateGlobal { operations, .. } | NativeActionEditOp::UpdatePanelAction { operations, .. } => {
                operations.as_deref()
            }
            NativeActionEditOp::DeleteGlobal { .. } | NativeActionEditOp::DeletePanelAction { .. } => None,
        };
        if let Some(list) = list_opt {
            collect_native_scripts(list, frame_present, &mut script_sources);
        }
    }
    let compiled_scripts = compile_action_scripts(&db, &all_screens, &target_cfg, &script_sources, frame_dir)?;

    let comp_dir = find_graphics_component_in_cfb(cfb, &target_cfg.storage);
    let global_path = format!("{comp_dir}/ActionsManagerStorage/ActionsManagerStream");

    // Map stream_path -> (header, actions, panel_dir_opt, dirty)
    let mut streams_state: BTreeMap<String, (StreamHeader, Vec<StoredAction>, Option<String>, bool)> = BTreeMap::new();
    let (g_hdr, g_acts) = load_action_stream(cfb, &global_path)?;
    streams_state.insert(global_path.clone(), (g_hdr, g_acts, None, false));

    let mut changes = Vec::new();
    let mut warnings = Vec::new();
    let caps = crate::validator::rules::hmi::capabilities_for_model(target_cfg.model.as_deref());
    let panel_security_on = target_panel_security_enabled(cfb, &target_cfg.storage);

    for (op_idx, op) in ops.iter().enumerate() {
        let ctx_err = |e: String| format!("ops[{op_idx}]: {e}");
        if !panel_security_on {
            let has_sec_op = match op {
                NativeActionEditOp::AddGlobal { operations, .. } | NativeActionEditOp::AddPanelAction { operations, .. } => {
                    ops_contain_login_or_logout(operations)
                }
                NativeActionEditOp::UpdateGlobal { operations, .. } | NativeActionEditOp::UpdatePanelAction { operations, .. } => {
                    operations.as_deref().is_some_and(ops_contain_login_or_logout)
                }
                NativeActionEditOp::DeleteGlobal { .. } | NativeActionEditOp::DeletePanelAction { .. } => false,
            };
            if has_sec_op {
                warnings.push(format!(
                    "ops[{op_idx}]: Login/Logout operations require target security enabled (set_config target_security_enabled=true); otherwise Vijeo-Designer 6.3 Build All will report Error 2010"
                ));
            }
        }
        match op {
            NativeActionEditOp::AddGlobal { trigger, interlock, description, operations } => {
                if operations.is_empty() {
                    warnings.push(format!("ops[{op_idx}]: global action added with no operations"));
                }
                let (trig, trig_expr) = build_trigger(trigger, &db).map_err(ctx_err)?;
                let (il, il_expr) = build_interlock(interlock.as_deref(), &db).map_err(ctx_err)?;
                let built_ops =
                    build_native_operations(operations, &all_screens, &compiled_scripts, &db, lang_info.as_ref(), false)
                        .map_err(ctx_err)?;
                let desc = description.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);

                let (_, list, _, dirty) = streams_state.get_mut(&global_path).unwrap();
                let next_tid = list.iter().map(|a| a.trigger_id).max().unwrap_or(0).saturating_add(1);
                let new_idx = (list.len() + 1) as u32;
                let trig_disp = trig.display();
                let new_action = StoredAction {
                    index: new_idx,
                    trigger_id: next_tid,
                    publish_to: 1,
                    trigger: trig,
                    interlock: il,
                    description: desc.clone(),
                    operations: built_ops,
                    interlock_expr: il_expr,
                    trigger_expr: trig_expr,
                    description_null: false,
                    description_raw: desc,
                    group_name_null: false,
                };
                preflight_action("Actions", &new_action, &db, &caps)
                    .map_err(ctx_err)?;
                list.push(new_action);
                *dirty = true;
                changes.push(format!("Added global action #{new_idx} ({trig_disp})"));
            }
            NativeActionEditOp::UpdateGlobal { index, trigger, interlock, description, operations } => {
                let (_, list, _, dirty) = streams_state.get_mut(&global_path).unwrap();
                let pos = (*index as usize)
                    .checked_sub(1)
                    .filter(|&p| p < list.len())
                    .ok_or_else(|| ctx_err(format!("global action #{index} does not exist (total: {})", list.len())))?;
                if let Some(t) = trigger {
                    let (trig, trig_expr) = build_trigger(t, &db).map_err(ctx_err)?;
                    list[pos].trigger = trig;
                    list[pos].trigger_expr = trig_expr;
                    list[pos].group_name_null = false;
                }
                if let Some(il_opt) = interlock {
                    let (il, il_expr) = build_interlock(il_opt.as_deref(), &db).map_err(ctx_err)?;
                    list[pos].interlock = il;
                    list[pos].interlock_expr = il_expr;
                }
                if let Some(desc_opt) = description {
                    let desc = desc_opt.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
                    list[pos].description = desc.clone();
                    list[pos].description_raw = desc;
                    list[pos].description_null = false;
                }
                if let Some(n_ops) = operations {
                    list[pos].operations =
                        build_native_operations(n_ops, &all_screens, &compiled_scripts, &db, lang_info.as_ref(), false)
                            .map_err(ctx_err)?;
                }
                preflight_action("Actions", &list[pos], &db, &caps)
                    .map_err(ctx_err)?;
                *dirty = true;
                changes.push(format!("Updated global action #{index} ({})", list[pos].trigger.display()));
            }
            NativeActionEditOp::DeleteGlobal { index } => {
                let (_, list, _, dirty) = streams_state.get_mut(&global_path).unwrap();
                let pos = (*index as usize)
                    .checked_sub(1)
                    .filter(|&p| p < list.len())
                    .ok_or_else(|| ctx_err(format!("global action #{index} does not exist (total: {})", list.len())))?;
                let removed = list.remove(pos);
                for (i, a) in list.iter_mut().enumerate() {
                    a.index = (i + 1) as u32;
                }
                *dirty = true;
                changes.push(format!("Deleted global action #{index} ({})", removed.trigger.display()));
            }
            NativeActionEditOp::AddPanelAction { group, panel, trigger, interlock, description, operations } => {
                let screen = screens::find_screen(&all_screens, group.as_deref(), panel).map_err(ctx_err)?.clone();
                if operations.is_empty() {
                    warnings.push(format!("ops[{op_idx}]: action added to panel «{}» with no operations", screen.path()));
                }
                let (trig, trig_expr) = build_trigger(trigger, &db).map_err(ctx_err)?;
                let (il, il_expr) = build_interlock(interlock.as_deref(), &db).map_err(ctx_err)?;
                let in_popup = screen.group == screens::POPUP;
                let built_ops =
                    build_native_operations(operations, &all_screens, &compiled_scripts, &db, lang_info.as_ref(), in_popup)
                        .map_err(ctx_err)?;
                let desc = description.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);

                let stream_path = format!("{}/ActionsManagerStorage/ActionsManagerStream", screen.dir);
                if !streams_state.contains_key(&stream_path) {
                    let (hdr, acts) = load_action_stream(cfb, &stream_path).map_err(ctx_err)?;
                    streams_state.insert(stream_path.clone(), (hdr, acts, Some(screen.dir.clone()), false));
                }
                let (_, list, _, dirty) = streams_state.get_mut(&stream_path).unwrap();
                let next_tid = list.iter().map(|a| a.trigger_id).max().unwrap_or(0).saturating_add(1);
                let new_idx = (list.len() + 1) as u32;
                let trig_disp = trig.display();
                let new_action = StoredAction {
                    index: new_idx,
                    trigger_id: next_tid,
                    publish_to: 1,
                    trigger: trig,
                    interlock: il,
                    description: desc.clone(),
                    operations: built_ops,
                    interlock_expr: il_expr,
                    trigger_expr: trig_expr,
                    description_null: false,
                    description_raw: desc,
                    group_name_null: false,
                };
                preflight_action(&screen.name, &new_action, &db, &caps)
                    .map_err(ctx_err)?;
                list.push(new_action);
                *dirty = true;
                changes.push(format!("Added action #{new_idx} ({trig_disp}) to panel «{}»", screen.path()));
            }
            NativeActionEditOp::UpdatePanelAction { group, panel, index, trigger, interlock, description, operations } => {
                let screen = screens::find_screen(&all_screens, group.as_deref(), panel).map_err(ctx_err)?.clone();
                let in_popup = screen.group == screens::POPUP;
                let stream_path = format!("{}/ActionsManagerStorage/ActionsManagerStream", screen.dir);
                if !streams_state.contains_key(&stream_path) {
                    let (hdr, acts) = load_action_stream(cfb, &stream_path).map_err(ctx_err)?;
                    streams_state.insert(stream_path.clone(), (hdr, acts, Some(screen.dir.clone()), false));
                }
                let (_, list, _, dirty) = streams_state.get_mut(&stream_path).unwrap();
                let pos = (*index as usize)
                    .checked_sub(1)
                    .filter(|&p| p < list.len())
                    .ok_or_else(|| ctx_err(format!("action #{index} does not exist on panel «{}» (total: {})", screen.path(), list.len())))?;
                if let Some(t) = trigger {
                    let (trig, trig_expr) = build_trigger(t, &db).map_err(ctx_err)?;
                    list[pos].trigger = trig;
                    list[pos].trigger_expr = trig_expr;
                    list[pos].group_name_null = false;
                }
                if let Some(il_opt) = interlock {
                    let (il, il_expr) = build_interlock(il_opt.as_deref(), &db).map_err(ctx_err)?;
                    list[pos].interlock = il;
                    list[pos].interlock_expr = il_expr;
                }
                if let Some(desc_opt) = description {
                    let desc = desc_opt.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
                    list[pos].description = desc.clone();
                    list[pos].description_raw = desc;
                    list[pos].description_null = false;
                }
                if let Some(n_ops) = operations {
                    list[pos].operations =
                        build_native_operations(n_ops, &all_screens, &compiled_scripts, &db, lang_info.as_ref(), in_popup)
                            .map_err(ctx_err)?;
                }
                preflight_action(&screen.name, &list[pos], &db, &caps)
                    .map_err(ctx_err)?;
                *dirty = true;
                changes.push(format!("Updated action #{index} ({}) on panel «{}»", list[pos].trigger.display(), screen.path()));
            }
            NativeActionEditOp::DeletePanelAction { group, panel, index } => {
                let screen = screens::find_screen(&all_screens, group.as_deref(), panel).map_err(ctx_err)?.clone();
                let stream_path = format!("{}/ActionsManagerStorage/ActionsManagerStream", screen.dir);
                if !streams_state.contains_key(&stream_path) {
                    let (hdr, acts) = load_action_stream(cfb, &stream_path).map_err(ctx_err)?;
                    streams_state.insert(stream_path.clone(), (hdr, acts, Some(screen.dir.clone()), false));
                }
                let (_, list, _, dirty) = streams_state.get_mut(&stream_path).unwrap();
                let pos = (*index as usize)
                    .checked_sub(1)
                    .filter(|&p| p < list.len())
                    .ok_or_else(|| ctx_err(format!("action #{index} does not exist on panel «{}» (total: {})", screen.path(), list.len())))?;
                let removed = list.remove(pos);
                for (i, a) in list.iter_mut().enumerate() {
                    a.index = (i + 1) as u32;
                }
                *dirty = true;
                changes.push(format!("Deleted action #{index} ({}) from panel «{}»", removed.trigger.display(), screen.path()));
            }
        }
    }

    let global_count = streams_state.get(&global_path).map(|(_, l, _, _)| l.len()).unwrap_or(0);

    struct EncodedActionStream {
        path: String,
        panel_dir: Option<String>,
        bytes: Vec<u8>,
        actions: Vec<StoredAction>,
    }

    // Serialize and round-trip verify each modified stream before writing to CFB.
    let mut encoded: Vec<EncodedActionStream> = Vec::new();
    for (path, (header, list, panel_dir, dirty)) in &mut streams_state {
        if !*dirty {
            continue;
        }
        for (i, a) in list.iter_mut().enumerate() {
            a.index = (i + 1) as u32;
        }
        let bytes = write_stream_with_header(list, header)?;
        let check = parse_stream(&bytes).map_err(|e| format!("internal verification of {path}: {e}"))?;
        if check.len() != list.len() {
            return Err(format!("internal verification of {path}: expected {} actions, read {}", list.len(), check.len()));
        }
        encoded.push(EncodedActionStream {
            path: path.clone(),
            panel_dir: panel_dir.clone(),
            bytes,
            actions: list.clone(),
        });
    }

    if !dry_run {
        for item in encoded {
            ensure_parent_storage(cfb, &item.path)?;
            crate::swx::write_stream(cfb, &item.path, &item.bytes).map_err(|e| e.to_string())?;
            if let Some(pdir) = item.panel_dir {
                sync_panel_status_flags(cfb, &pdir, &item.actions)?;
            }
        }
    }

    Ok(ActionEditOutcome { target: target_name, changes, warnings, global_count })
}

/// Edits global and panel actions (`ActionsManagerStream`) directly in an in-memory `.SwxCF`,
/// without opening Vijeo-Designer.
///
/// Automatically resolves variable OID links (`{F,…}.{T,…}`) against `TagDatabase`, compiles any
/// `SwitchAction::Script` operation via `ScriptEngine.dll` (`vijeo-script-x86.exe`) when `frame_dir`
/// is provided, and synchronizes panel `StatusFlags` variable dependencies.
pub fn edit_actions_offline(
    cfb: &mut CompoundFile<Cursor<Vec<u8>>>,
    target_index: usize,
    ops: &[ActionEditOp],
    frame_dir: Option<&Path>,
    dry_run: bool,
) -> Result<ActionEditOutcome, String> {
    let native_ops: Vec<NativeActionEditOp> = ops.iter().map(NativeActionEditOp::from).collect();
    edit_native_actions_offline(cfb, target_index, &native_ops, frame_dir, dry_run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::bin::Writer;

    const EXAMPLES: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples";
    const CORPUS_XML: &str = concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\xml");

    fn streams_of(p: &std::path::Path) -> BTreeMap<String, Vec<u8>> {
        let mut c = crate::swx::open_vdz(p).unwrap();
        crate::swx::all_streams(&mut c).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect()
    }

    #[test]
    fn strip_links_keeps_java_braces() {
        let src = "if ({F,2:1.1,MyController}.{T,2:1.10,bStart}.getIntValue() == 1) {\n    {T,2:1.11,iCount}.write(5);\n}";
        assert_eq!(strip_tag_links(src), "if (MyController.bStart.getIntValue() == 1) {\n    iCount.write(5);\n}");
        assert_eq!(strip_tag_links("{T,3:1.42.0,Member}.write(1);"), "Member.write(1);");
    }

    /// Builds a synthetic `ActionsManagerStream` with all 6 trigger kinds, interlock, and
    /// v6/v7 operations (Script, Bit, ChangePanel, Decision), and verifies full parsing.
    #[test]
    fn synthetic_all_trigger_kinds_and_v6_v7() {
        let mut w = Writer::new();
        w.u8(2); // version
        w.u32(0); // reserved
        w.u8(6); // 6 triggers

        // 1: Periodic + interlock
        w.u16(1);
        w.u16(10);
        w.u16(1);
        w.u16(1); // has_interlock
        Expr::constant("MyInterlock", "").write(&mut w);
        w.u32(2.5f32.to_bits());
        w.u16(1); // Monitored

        // 2: Scheduled (Weekly Mon+Fri 08:30)
        w.u16(2);
        w.u16(11);
        w.u16(1);
        w.u16(0);
        w.u16(2); // Weekly
        w.u16(8);
        w.u16(30);
        w.u16(0);
        w.u8(0b0010_0010);

        // 3: Conditional (OnDataChange)
        w.u16(3);
        w.u16(12);
        w.u16(1);
        w.u16(0);
        Expr::constant("Folder.Flag", "").write(&mut w);
        w.u16(3); // OnDataChange

        // 4: Event (OnOpen)
        w.u16(4);
        w.u16(13);
        w.u16(1);
        w.u16(0);
        w.u16(5); // OnOpen

        // 5: VariableAlarm (Active)
        w.u16(5);
        w.u16(14);
        w.u16(1);
        w.u16(0);
        Expr::constant("AlarmTag", "").write(&mut w);
        w.u16(1); // Active

        // 6: AlarmGroupCategory (OverZero)
        w.u16(6);
        w.u16(15);
        w.u16(1);
        w.u16(0);
        w.u32(7);
        w.bstr("AlarmGroup1");
        w.u16(1); // OverZero

        // 6 action lists
        w.u8(6);

        // Action 1 (v6 Script + v7 BitSet)
        w.bstr("Periodic script");
        w.u8(2);
        let mut a1 = Action::new(Op::Script { source: "{T,2:1.1,X}.write(1);".into(), compiled: "end:{}".into() }, 1);
        a1.version = 6;
        a1.write(&mut w);
        Action::new(Op::BitSet(Expr::constant("Flag", "")), 2).write(&mut w);

        // Action 2 (Decision)
        w.bstr("");
        w.u8(1);
        Action::new(
            Op::Decision {
                cond: Expr::constant("Cond", ""),
                if_true: vec![Action::new(Op::ChangePanel("2".into()), 2)],
                if_false: vec![Action::new(Op::PopupOpenCentered("10001".into()), 3)],
            },
            1,
        )
        .write(&mut w);

        // Actions 3..6 (empty or simple)
        for _ in 0..4 {
            w.u32(0); // null BSTR
            w.u8(0);
        }

        w.u32(END_MARK);
        w.u8(0); // trailing byte tolerated

        let parsed = parse_stream(&w.o).unwrap();
        assert_eq!(parsed.len(), 6);
        assert_eq!(parsed[0].trigger, Trigger::Periodic { frequency: 2.5, scheduling: "Monitored".into() });
        assert_eq!(parsed[0].interlock.as_deref(), Some("MyInterlock"));
        assert_eq!(parsed[0].description.as_deref(), Some("Periodic script"));
        assert_eq!(parsed[0].operations.len(), 2);

        let info0 = to_action_info("Target1", &parsed[0]);
        assert_eq!(info0.kind.as_deref(), Some("Script, Bit"));
        assert!(info0.body.as_deref().unwrap().contains("X.write(1);"));

        assert_eq!(parsed[1].trigger.display(), "Scheduled - Weekly 08:30 (Mon,Fri)");
        assert_eq!(parsed[2].trigger.display(), "Conditional - OnDataChange, Folder.Flag");
        assert_eq!(parsed[3].trigger.display(), "Event - OnOpen");
        assert_eq!(parsed[4].trigger.display(), "VariableAlarm - Active, AlarmTag");
        assert_eq!(parsed[5].trigger.display(), "AlarmGroupCategory - OverZero, AlarmGroup1");
    }

    /// Verified against the Vijeo-exported `.vxml` across all four real example projects.
    #[test]
    fn matches_exported_vxml_global_actions_and_initial_panel() {
        for (vdz_name, xml_name, expected_init) in [
            ("Compact_Modbus SL_M221_Book", "Compact_Modbus SL_M221 Book", 1u32),
            ("Compact_Hardwired_M221", "Compact_Hardwired_M221", 1u32),
            ("MaterialWork_Drill_HW_M221", "Material Working_Drill machine_H", 1u32),
            ("Packaging_TempCtrl_HW_M221", "Packaging_TempCtrl_HW_M221", 2u32),
        ] {
            let vdz = std::path::Path::new(EXAMPLES).join(format!("{vdz_name}.vdz"));
            let xml_path = std::path::Path::new(CORPUS_XML).join(format!("{xml_name}.vxml"));
            if !vdz.is_file() || !xml_path.is_file() {
                return;
            }
            let streams = streams_of(&vdz);
            let doc_bytes = streams.iter().find(|(k, _)| k.ends_with("/PrimaryTarget/Document")).map(|(_, v)| v).unwrap();
            assert_eq!(initial_panel_id(doc_bytes), Some(expected_init), "{vdz_name}");

            let text = crate::reports::decode_text(&std::fs::read(&xml_path).unwrap());
            let doc = crate::vxml::parse(&text).unwrap();
            let t = crate::vxml::targets(&doc).into_iter().next().unwrap();
            let tname = crate::vxml::target_name(t);

            let expected = crate::vxml::global_actions(t);
            let got = global_actions(&streams, &tname).unwrap();
            assert_eq!(got.len(), expected.len(), "{vdz_name} action count");
            for (g, e) in got.iter().zip(&expected) {
                assert_eq!(g.trigger, e.trigger, "{vdz_name} trigger");
                assert_eq!(g.interlock, e.interlock, "{vdz_name} interlock");
                assert_eq!(g.description, e.description, "{vdz_name} description");
                assert_eq!(g.kind, e.kind, "{vdz_name} kind");
            }

            let scripts = extract_scripts(&streams);
            if vdz_name == "Compact_Modbus SL_M221_Book" || vdz_name == "Compact_Hardwired_M221" {
                assert!(!scripts.is_empty(), "{vdz_name} should extract scripts");
                for s in &scripts {
                    assert!(!s.source.contains("{T,"), "unstripped link in {}: {}", s.location, s.source);
                    assert!(!s.source.contains("{F,"), "unstripped link in {}: {}", s.location, s.source);
                }
            }
            let refs = collect_panel_refs(&streams);
            assert!(!refs.is_empty(), "{vdz_name} should have panel refs");

            let got_panels = panel_reports(&streams, &tname);
            let exp_panels = crate::vxml::panels(t);
            let got_pops: Vec<(&str, &str)> = got_panels.iter().filter(|r| r.group == screens::POPUP).map(|r| (r.name.as_str(), r.path.as_str())).collect();
            let exp_pops: Vec<(&str, &str)> = exp_panels.iter().filter(|r| r.group == screens::POPUP).map(|r| (r.name.as_str(), r.path.as_str())).collect();
            assert_eq!(got_pops, exp_pops, "{vdz_name} popup panel_reports vs vxml::panels");
        }
    }

    /// If the real LAB03 project is present, verifies panel actions (`OnOpen`) and `InitialPanelID = 301`.
    #[test]
    fn reads_panel_actions_in_lab03_if_present() {
        let p = std::path::Path::new(r"tests/fixtures/SAMPLE_LAB3.vdz");
        if !p.is_file() {
            return;
        }
        let streams = streams_of(p);
        let doc_bytes = streams.get("/Targets/Target 1/PrimaryTarget/Document").unwrap();
        assert_eq!(initial_panel_id(doc_bytes), Some(301));

        let reports = panel_reports(&streams, "LAB03");
        let with_actions: Vec<&PanelReport> = reports.iter().filter(|r| !r.actions.is_empty()).collect();
        assert!(with_actions.len() >= 2, "expected panel actions in LAB03, found {}", with_actions.len());
        assert!(with_actions.iter().any(|r| r.actions.iter().any(|a| a.trigger.contains("OnOpen"))));
    }

    /// Verifies byte-for-byte round-trip of `write_stream(&parse_stream(b)?, version) == b` across ALL
    /// `ActionsManagerStream` streams (global and panel) in the real corpus.
    #[test]
    fn roundtrip_all_corpus_actions_streams() {
        let corpus_paths = [
            std::path::PathBuf::from(EXAMPLES).join("Compact_Modbus SL_M221_Book.vdz"),
            std::path::PathBuf::from(EXAMPLES).join("Compact_Hardwired_M221.vdz"),
            std::path::PathBuf::from(EXAMPLES).join("MaterialWork_Drill_HW_M221.vdz"),
            std::path::PathBuf::from(EXAMPLES).join("Packaging_TempCtrl_HW_M221.vdz"),
            std::path::PathBuf::from(r"tests/fixtures/SAMPLE_LAB3.vdz"),
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(r"..\..\docs\reference\vd-6.3\corpus\McpAlarmas.vdz"),
        ];
        let mut files_checked = 0usize;
        let mut streams_checked = 0usize;
        let mut actions_checked = 0usize;
        let mut mismatches = Vec::new();
        for p in &corpus_paths {
            if !p.is_file() {
                continue;
            }
            files_checked += 1;
            let streams = streams_of(p);
            for (path, bytes) in &streams {
                if !path.ends_with("/ActionsManagerStorage/ActionsManagerStream") {
                    continue;
                }
                if bytes.is_empty() {
                    continue;
                }
                let (header, parsed) = parse_stream_with_header(bytes).unwrap_or_else(|e| panic!("{} -> {}: {e}", p.display(), path));
                let written_exact = write_stream_with_header(&parsed, &header).unwrap_or_else(|e| panic!("{} -> {}: {e}", p.display(), path));
                if written_exact != *bytes {
                    let first_diff = written_exact
                        .iter()
                        .zip(bytes.iter())
                        .position(|(a, b)| a != b)
                        .unwrap_or(written_exact.len().min(bytes.len()));
                    mismatches.push(format!(
                        "{} -> {}: actions={}, written {} B vs orig {} B, first diff at {:#x}",
                        p.file_name().unwrap().to_string_lossy(),
                        path,
                        parsed.len(),
                        written_exact.len(),
                        bytes.len(),
                        first_diff,
                    ));
                }
                // Also verify that `write_stream(&parsed, version)` always re-parses identically
                // and matches byte-for-byte when `reserved == 0` and trailing is the standard `0x00`.
                let written_canon = write_stream(&parsed, header.version as u32).unwrap_or_else(|e| panic!("{} -> {}: {e}", p.display(), path));
                let reparsed = parse_stream(&written_canon).unwrap_or_else(|e| panic!("{} -> {}: {e}", p.display(), path));
                assert_eq!(reparsed, parsed, "canonical roundtrip mismatch in {} -> {}", p.display(), path);
                if header.reserved == 0 && header.trailing == [0] {
                    assert_eq!(written_canon, *bytes, "canonical byte mismatch in {} -> {}", p.display(), path);
                }
                streams_checked += 1;
                actions_checked += parsed.len();
            }
        }
        if files_checked == 0 {
            return;
        }
        assert!(streams_checked > 0, "expected at least one ActionsManagerStream");
        assert!(mismatches.is_empty(), "mismatches ({}/{streams_checked}):\n{}", mismatches.len(), mismatches.join("\n"));
        eprintln!("roundtrip_all_corpus_actions_streams: {files_checked} files, {streams_checked} streams, {actions_checked} actions OK");
    }

    /// Verifies full offline CRUD on a real `.vdz`:
    /// - dry_run does not mutate the CFB
    /// - adding a global action with a compiled Java script (`vijeo-script-x86.exe`), interlock, and description
    /// - adding panel actions (`OnOpen`, `OnClose`, `WhileOpen`)
    /// - updating and deleting global and panel actions
    /// - re-reading via `global_actions`, `panel_reports`, `extract_scripts`
    /// - validating with `vdz_validate::validate_cfb` without introducing errors
    #[test]
    fn offline_crud_global_and_panel_actions_with_compiled_script() {
        let vdz = std::path::PathBuf::from(EXAMPLES).join("Compact_Hardwired_M221.vdz");
        if !vdz.is_file() {
            return;
        }
        let frame = Path::new(r"C:\Program Files (x86)\Schneider Electric\Vijeo-Designer 6.3\Vijeo-Frame");
        let frame_opt = crate::script::is_available(frame).then_some(frame);

        let mut cfb = crate::swx::open_vdz(&vdz).unwrap();
        let baseline_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

        // Pick a real BOOL variable, a real integer variable from TagDb, and a real base panel.
        let t_bytes = crate::swx::stream(&mut cfb, "/Services/TagDatabase").unwrap();
        let ns_bytes = crate::swx::stream(&mut cfb, "/Services/NameServer").unwrap();
        let mut db = TagDb::parse(t_bytes, ns_bytes).unwrap();
        db.select(0).unwrap();
        let syms = crate::script::symbols_from_tagdb(&db);
        let bool_var = syms.iter().find(|(n, t)| t == "BOOL" && !n.starts_with('_')).unwrap().0.clone();
        let int_var = syms.iter().find(|(n, t)| t == "INTEGER" && !n.starts_with('_')).unwrap().0.clone();

        let all_screens = screens::list_screens(&mut cfb, 0, false);
        let base_panel = all_screens.iter().find(|s| s.group == screens::BASE).unwrap().clone();

        let streams_before: BTreeMap<String, Vec<u8>> =
            crate::swx::all_streams(&mut cfb).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        let initial_globals = global_actions(&streams_before, "Target1").unwrap();
        let initial_global_count = initial_globals.len();
        let initial_panel_count = panel_actions_raw(&streams_before, &base_panel.dir).unwrap().len();

        // 1) dry_run = true: must not modify anything in the CFB.
        let dry = edit_actions_offline(
            &mut cfb,
            0,
            &[ActionEditOp::AddGlobal {
                trigger: ActionTriggerSpec::Periodic { frequency: 1.0, scheduling: Some("Normal".into()) },
                interlock: Some(bool_var.clone()),
                description: Some("Dry run action".into()),
                operations: vec![SwitchAction::Toggle { variable: bool_var.clone() }],
            }],
            frame_opt,
            true,
        )
        .unwrap();
        assert_eq!(dry.global_count, initial_global_count + 1);
        let streams_after_dry: BTreeMap<String, Vec<u8>> =
            crate::swx::all_streams(&mut cfb).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        assert_eq!(global_actions(&streams_after_dry, "Target1").unwrap().len(), initial_global_count);

        // 2) Add global actions (including compiled Script if Vijeo 6.3 is installed) + panel OnOpen/OnClose/WhileOpen.
        let mut add_ops = vec![
            ActionEditOp::AddGlobal {
                trigger: ActionTriggerSpec::Conditional { variable: bool_var.clone(), condition: "OnDataChange".into() },
                interlock: Some(bool_var.clone()),
                description: Some("Offline conditional bit+word".into()),
                operations: vec![
                    SwitchAction::Set { variable: bool_var.clone() },
                    SwitchAction::WordSet { variable: int_var.clone(), value: "42".into() },
                ],
            },
            ActionEditOp::AddPanelAction {
                group: Some(screens::BASE.into()),
                panel: base_panel.name.clone(),
                trigger: ActionTriggerSpec::Event { event: "OnOpen".into() },
                interlock: None,
                description: Some("Panel open init".into()),
                operations: vec![SwitchAction::Set { variable: bool_var.clone() }],
            },
            ActionEditOp::AddPanelAction {
                group: Some(screens::BASE.into()),
                panel: base_panel.name.clone(),
                trigger: ActionTriggerSpec::Event { event: "OnClose".into() },
                interlock: None,
                description: Some("Panel close cleanup".into()),
                operations: vec![SwitchAction::Reset { variable: bool_var.clone() }],
            },
            ActionEditOp::AddPanelAction {
                group: Some(screens::BASE.into()),
                panel: base_panel.name.clone(),
                trigger: ActionTriggerSpec::WhileOpen { frequency: 0.5, scheduling: Some("Monitored".into()) },
                interlock: None,
                description: Some("Panel while open tick".into()),
                operations: vec![SwitchAction::WordAdd { variable: int_var.clone(), value: "1".into() }],
            },
        ];
        let script_src = format!("{int_var}.write({int_var}.getIntValue() + 1);");
        if frame_opt.is_some() {
            add_ops.push(ActionEditOp::AddGlobal {
                trigger: ActionTriggerSpec::Periodic { frequency: 2.0, scheduling: Some("Normal".into()) },
                interlock: Some(bool_var.clone()),
                description: Some("Offline compiled Java script".into()),
                operations: vec![SwitchAction::Script { script: script_src.clone() }],
            });
        }

        let outcome = edit_actions_offline(&mut cfb, 0, &add_ops, frame_opt, false).unwrap();
        let expected_added_globals = if frame_opt.is_some() { 2 } else { 1 };
        assert_eq!(outcome.global_count, initial_global_count + expected_added_globals);
        assert!(outcome.warnings.is_empty(), "unexpected warnings: {:?}", outcome.warnings);

        // 3) Re-read via global_actions, panel_reports, and extract_scripts.
        let streams_mid: BTreeMap<String, Vec<u8>> =
            crate::swx::all_streams(&mut cfb).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        let globals_mid = global_actions(&streams_mid, &outcome.target).unwrap();
        assert_eq!(globals_mid.len(), initial_global_count + expected_added_globals);
        let added_cond = &globals_mid[initial_global_count];
        assert!(added_cond.trigger.contains("Conditional - OnDataChange"), "{}", added_cond.trigger);
        assert_eq!(added_cond.interlock.as_deref(), Some(bool_var.as_str()));
        assert_eq!(added_cond.description.as_deref(), Some("Offline conditional bit+word"));
        assert_eq!(added_cond.kind.as_deref(), Some("Bit, Word"));

        // Verify that real `{T,2:1.` OIDs were written into the raw stream.
        let raw_globals = global_actions_raw(&streams_mid).unwrap();
        let raw_cond = &raw_globals[initial_global_count];
        assert_eq!(raw_cond.trigger_expr.as_ref().unwrap().compiled, format!("TagDB.{bool_var}"));
        assert!(raw_cond.trigger_expr.as_ref().unwrap().raw.contains("{T,2:1."));
        assert!(raw_cond.interlock_expr.as_ref().unwrap().raw.contains("{T,2:1."));

        if frame_opt.is_some() {
            let scripts = extract_scripts(&streams_mid);
            let found_script = scripts
                .iter()
                .find(|s| s.source.contains(&format!("{int_var}.write(")))
                .expect("compiled global script must be extracted");
            assert!(found_script.compiled.starts_with("end:{"), "compiled Java: {}", found_script.compiled);
            assert!(found_script.compiled.contains(&format!("TagDB.{int_var}.write(")), "compiled Java: {}", found_script.compiled);
        }

        let reports = panel_reports(&streams_mid, &outcome.target);
        let rep = reports.iter().find(|r| r.group == screens::BASE && r.name == base_panel.name).unwrap();
        assert_eq!(rep.actions.len(), initial_panel_count + 3);
        assert!(rep.actions.iter().any(|a| a.trigger == "Event - OnOpen" && a.description.as_deref() == Some("Panel open init")));
        assert!(rep.actions.iter().any(|a| a.trigger == "Event - OnClose" && a.description.as_deref() == Some("Panel close cleanup")));
        assert!(rep.actions.iter().any(|a| a.trigger == "Periodic - Monitored, 0.5s" && a.description.as_deref() == Some("Panel while open tick")));

        // 4) Validate with vdz_validate::validate_cfb: zero new errors.
        let after_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert_eq!(
            after_val.errors, baseline_val.errors,
            "vdz_validate introduced errors: {:?}",
            after_val.diagnostics.iter().filter(|d| d.severity == crate::vdz_validate::DiagnosticSeverity::Error).collect::<Vec<_>>()
        );

        // 5) Update and delete the newly added actions.
        let added_global_idx = (initial_global_count + 1) as u32;
        let upd = edit_actions_offline(
            &mut cfb,
            0,
            &[
                ActionEditOp::UpdateGlobal {
                    index: added_global_idx,
                    trigger: Some(ActionTriggerSpec::Scheduled {
                        schedule_kind: Some("Daily".into()),
                        hour: 9,
                        minute: 15,
                        repeat_minutes: 0,
                        days_mask: 0,
                    }),
                    interlock: Some(None),
                    description: Some(Some("Updated daily schedule".into())),
                    operations: None,
                },
                ActionEditOp::UpdatePanelAction {
                    group: Some(screens::BASE.into()),
                    panel: base_panel.name.clone(),
                    index: (initial_panel_count + 1) as u32,
                    trigger: None,
                    interlock: None,
                    description: Some(Some("Panel open updated".into())),
                    operations: None,
                },
            ],
            frame_opt,
            false,
        )
        .unwrap();
        assert_eq!(upd.changes.len(), 2);

        let streams_upd: BTreeMap<String, Vec<u8>> =
            crate::swx::all_streams(&mut cfb).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        let g_upd = &global_actions(&streams_upd, &outcome.target).unwrap()[initial_global_count];
        assert_eq!(g_upd.trigger, "Scheduled - Daily 09:15");
        assert_eq!(g_upd.interlock, None);
        assert_eq!(g_upd.description.as_deref(), Some("Updated daily schedule"));

        // Delete everything that was added (in reverse order).
        let mut del_ops = Vec::new();
        if frame_opt.is_some() {
            del_ops.push(ActionEditOp::DeleteGlobal { index: (initial_global_count + 2) as u32 });
        }
        del_ops.push(ActionEditOp::DeleteGlobal { index: (initial_global_count + 1) as u32 });
        del_ops.push(ActionEditOp::DeletePanelAction {
            group: Some(screens::BASE.into()),
            panel: base_panel.name.clone(),
            index: (initial_panel_count + 3) as u32,
        });
        del_ops.push(ActionEditOp::DeletePanelAction {
            group: Some(screens::BASE.into()),
            panel: base_panel.name.clone(),
            index: (initial_panel_count + 2) as u32,
        });
        del_ops.push(ActionEditOp::DeletePanelAction {
            group: Some(screens::BASE.into()),
            panel: base_panel.name.clone(),
            index: (initial_panel_count + 1) as u32,
        });
        let del_out = edit_actions_offline(&mut cfb, 0, &del_ops, frame_opt, false).unwrap();
        assert_eq!(del_out.global_count, initial_global_count);

        let streams_final: BTreeMap<String, Vec<u8>> =
            crate::swx::all_streams(&mut cfb).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        assert_eq!(global_actions(&streams_final, &outcome.target).unwrap().len(), initial_global_count);
        assert_eq!(panel_actions_raw(&streams_final, &base_panel.dir).unwrap().len(), initial_panel_count);

        // 6) Error cases: nonexistent variable, frequency <= 0, index out of range, script without frame_dir.
        assert!(edit_actions_offline(
            &mut cfb,
            0,
            &[ActionEditOp::AddGlobal {
                trigger: ActionTriggerSpec::Conditional { variable: "NoExisteEstaVar".into(), condition: "WhenTrue".into() },
                interlock: None,
                description: None,
                operations: vec![],
            }],
            None,
            true,
        )
        .is_err());
        assert!(edit_actions_offline(
            &mut cfb,
            0,
            &[ActionEditOp::AddGlobal {
                trigger: ActionTriggerSpec::Periodic { frequency: 0.0, scheduling: None },
                interlock: None,
                description: None,
                operations: vec![],
            }],
            None,
            true,
        )
        .is_err());
        assert!(edit_actions_offline(&mut cfb, 0, &[ActionEditOp::DeleteGlobal { index: 999 }], None, true).is_err());
        assert!(edit_actions_offline(
            &mut cfb,
            0,
            &[ActionEditOp::AddGlobal {
                trigger: ActionTriggerSpec::Event { event: "OnStartup".into() },
                interlock: None,
                description: None,
                operations: vec![SwitchAction::Script { script: script_src }],
            }],
            None,
            true,
        )
        .is_err());
    }

    #[test]
    fn collect_panel_refs_includes_image_touch_animations() {
        let p = std::path::Path::new(EXAMPLES).join("Compact_Hardwired_M221.vdz");
        if !p.is_file() {
            return;
        }
        let mut streams = streams_of(&p);
        let first_base = screens::screens(&streams)
            .into_iter()
            .find(|s| s.group == screens::BASE)
            .unwrap();
        let go_key = format!("{}/GraphicalObject", first_base.dir);
        let mut po = PanelObjects::parse(streams.get(&go_key).unwrap()).unwrap();

        use crate::objects::{guid_bytes, EMPTY_EXTENSION};
        use crate::widgets::action::touch::{
            popup_action, popup_position, TouchAnimation, TouchOp, TouchPopupPosition, TouchPopupTarget, TouchRow,
            TouchSpecial, VERSION as TOUCH_VERSION,
        };
        use crate::widgets::anim::Extent;
        use crate::widgets::image::{Image, ImagePayload, GUID_IMAGE};
        use crate::widgets::shapes::Color;

        let img = Image {
            version: 15,
            original_path: "icon.bmp".into(),
            trans_flags: 0,
            mode_flags: 0x18,
            format_flags: 0x84,
            extra_flags: 0x0C,
            reserved: 0,
            color_depth: 8,
            transparent_color: Color(0),
            save_flags: 0,
            payload: ImagePayload::None,
            tail_flags: 0,
            tail_byte: 0,
            emf_transparent_color: Color(0),
        };
        let mut img_node =
            Node::new_leaf(guid_bytes(GUID_IMAGE).unwrap(), "ImgPopupRef", [0, 0, 32, 32], &EMPTY_EXTENSION, &img.write())
                .unwrap();
        let ta = TouchAnimation {
            version: TOUCH_VERSION,
            extent: Extent::DEFAULT,
            reverse: false,
            touch_buzzer: true,
            output_buzzer: true,
            enable_touch: true,
            f_select_version: 2,
            rows: vec![
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::PopupPanel {
                        action: popup_action::OPEN,
                        target: TouchPopupTarget::ByPanelId(10035),
                        position: Some(TouchPopupPosition::Mode(popup_position::CENTERED)),
                    },
                    internal_id: 1,
                },
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::Special(TouchSpecial::ChangePanel(44)),
                    internal_id: 2,
                },
            ],
        };
        ta.set_on_node(&mut img_node).unwrap();
        po.objects.push(([0xBB; 16], img_node));
        streams.insert(go_key, po.stream());

        let refs = collect_panel_refs(&streams);
        assert!(
            refs.iter().any(|r| r.location.ends_with("Image «ImgPopupRef» › TouchAnimation")
                && r.kind == "PopupOpenCentered"
                && r.panel_id == 10035
                && r.is_popup),
            "expected TouchAnimation PopupOpenCentered(10035) ref"
        );
        assert!(
            refs.iter().any(|r| r.location.ends_with("Image «ImgPopupRef» › TouchAnimation")
                && r.kind == "ChangePanel"
                && r.panel_id == 44
                && !r.is_popup),
            "expected TouchAnimation ChangePanel(44) ref"
        );
    }

    #[test]
    fn decode_and_format_all_native_operations() {
        use native_kind::*;

        assert_eq!(parse_system_language("0").unwrap(), (0, "English"));
        assert_eq!(parse_system_language("5: Spanish").unwrap(), (5, "Spanish"));
        assert_eq!(parse_system_language("es").unwrap(), (5, "Spanish"));
        assert_eq!(parse_system_language("Simplified Chinese").unwrap(), (6, "Simplified Chinese"));
        assert!(parse_system_language("99").is_err());
        assert!(parse_system_language("Klingon").is_err());

        assert_eq!(parse_alarm_summary_op("ACKAll").unwrap(), (ALARM_ACK_ALL, "ACKAll"));
        assert_eq!(parse_alarm_summary_op("ack_all").unwrap(), (ALARM_ACK_ALL, "ACKAll"));
        assert_eq!(parse_alarm_summary_op("jump").unwrap(), (ALARM_JUMP, "Jump"));
        assert!(parse_alarm_summary_op("NoSuchAlarmOp").is_err());

        let cases: Vec<(Op, NativeOperation, &str, &str)> = vec![
            (
                Op::BitSet(Expr::bit_dest("Flag")),
                NativeOperation::BitSet { variable: "Flag".into() },
                "Bit",
                "Bit(Operation=Set, Destination=Flag)",
            ),
            (
                Op::BitReset(Expr::bit_dest("Flag")),
                NativeOperation::BitReset { variable: "Flag".into() },
                "Bit",
                "Bit(Operation=Reset, Destination=Flag)",
            ),
            (
                Op::BitToggle(Expr::bit_dest("Flag")),
                NativeOperation::BitToggle { variable: "Flag".into() },
                "Bit",
                "Bit(Operation=Toggle, Destination=Flag)",
            ),
            (
                Op::BitMomentaryOn(Expr::bit_dest("Flag")),
                NativeOperation::BitMomentaryOn { variable: "Flag".into() },
                "Bit",
                "Bit(Operation=MomentaryON, Destination=Flag)",
            ),
            (
                Op::BitMomentaryOff(Expr::bit_dest("Flag")),
                NativeOperation::BitMomentaryOff { variable: "Flag".into() },
                "Bit",
                "Bit(Operation=MomentaryOFF, Destination=Flag)",
            ),
            (
                Op::WordSet { dest: Expr::word_dest("W"), value: Expr::constant("10", "TagDB.W") },
                NativeOperation::WordSet { variable: "W".into(), value: "10".into() },
                "Word",
                "Word(Operation=Set, Destination=W, Source=10)",
            ),
            (
                Op::Other {
                    kind: WORD_AND,
                    exprs: vec![Expr::word_dest("W"), Expr::constant("15", "TagDB.W")],
                    strings: vec![],
                },
                NativeOperation::WordAnd { variable: "W".into(), value: "15".into() },
                "Word",
                "Word(Operation=AND, Destination=W, Source=15)",
            ),
            (
                Op::Other {
                    kind: WORD_OR,
                    exprs: vec![Expr::word_dest("W"), Expr::constant("4", "TagDB.W")],
                    strings: vec![],
                },
                NativeOperation::WordOr { variable: "W".into(), value: "4".into() },
                "Word",
                "Word(Operation=OR, Destination=W, Source=4)",
            ),
            (
                Op::Other {
                    kind: WORD_XOR,
                    exprs: vec![Expr::word_dest("W"), Expr::constant("1", "TagDB.W")],
                    strings: vec![],
                },
                NativeOperation::WordXor { variable: "W".into(), value: "1".into() },
                "Word",
                "Word(Operation=XOR, Destination=W, Source=1)",
            ),
            (
                Op::Other {
                    kind: STRING_OVERWRITE,
                    exprs: vec![Expr::constant("Str1", ""), Expr::constant("\"OK\"", "TagDB.Str1")],
                    strings: vec![],
                },
                NativeOperation::StringOverwrite { variable: "Str1".into(), value: "\"OK\"".into() },
                "String",
                "String(Operation=Overwrite, Destination=Str1, Source=\"OK\")",
            ),
            (
                Op::Other {
                    kind: STRING_ADD,
                    exprs: vec![Expr::constant("Str1", ""), Expr::constant("\" !\"", "TagDB.Str1")],
                    strings: vec![],
                },
                NativeOperation::StringAdd { variable: "Str1".into(), value: "\" !\"".into() },
                "String",
                "String(Operation=Add, Destination=Str1, Source=\" !\")",
            ),
            (
                Op::ChangePanel("2".into()),
                NativeOperation::ChangePanel { panel: "P2".into() },
                "Panel",
                "Panel(Operation=ChangePanel, PanelID=P2)",
            ),
            (
                Op::PreviousPanel,
                NativeOperation::PreviousPanel,
                "Panel",
                "Panel(Operation=PreviousPanel)",
            ),
            (
                Op::PopupOpenCentered("10001".into()),
                NativeOperation::OpenPopup { popup: "P10001".into(), x: None, y: None },
                "PopupPanel",
                "PopupPanel(Operation=Open, PanelID=P10001, Position=Centered)",
            ),
            (
                Op::PopupOpen { x: Expr::constant("50", ""), y: Expr::constant("80", ""), target: "10001".into() },
                NativeOperation::OpenPopup { popup: "P10001".into(), x: Some(50), y: Some(80) },
                "PopupPanel",
                "PopupPanel(Operation=Open, PanelID=P10001, X=50, Y=80)",
            ),
            (
                Op::PopupClose("-1".into()),
                NativeOperation::ClosePopup { popup: "-1".into() },
                "PopupPanel",
                "PopupPanel(Operation=Close, PanelID=P-1)",
            ),
            (
                Op::Other { kind: PLAY_SOUND, exprs: vec![], strings: vec!["chime.wav".into()] },
                NativeOperation::PlaySound { file: "chime.wav".into(), repeat: false },
                "Special",
                "Special(SpecialFunction=PlaySound, File=chime.wav, Repeat=false)",
            ),
            (
                Op::Other { kind: PLAY_SOUND_REPEAT, exprs: vec![], strings: vec!["alarm.wav".into()] },
                NativeOperation::PlaySound { file: "alarm.wav".into(), repeat: true },
                "Special",
                "Special(SpecialFunction=PlaySound, File=alarm.wav, Repeat=true)",
            ),
            (
                Op::Other { kind: STOP_SOUND, exprs: vec![], strings: vec![] },
                NativeOperation::StopSound,
                "Special",
                "Special(SpecialFunction=StopSound)",
            ),
            (
                Op::Script {
                    source: crate::script::BEEP_SOURCE.into(),
                    compiled: crate::script::BEEP_COMPILED_JAVA.into(),
                },
                NativeOperation::Beep,
                "Script",
                "Sys.beep(false);",
            ),
            (
                Op::Other { kind: LOGIN_SCREEN, exprs: vec![], strings: vec![] },
                NativeOperation::Login,
                "Special",
                "Special(SpecialFunction=LoginScreen)",
            ),
            (
                Op::Other { kind: LOGOUT, exprs: vec![], strings: vec![] },
                NativeOperation::Logout,
                "Special",
                "Special(SpecialFunction=LogOut)",
            ),
            (
                Op::Other { kind: LOCK_INPUT, exprs: vec![], strings: vec![] },
                NativeOperation::LockInput,
                "Special",
                "Special(SpecialFunction=LockInput)",
            ),
            (
                Op::Other { kind: UNLOCK_INPUT, exprs: vec![], strings: vec![] },
                NativeOperation::UnlockInput,
                "Special",
                "Special(SpecialFunction=UnlockInput)",
            ),
            (
                Op::Other { kind: RESTART_RUNTIME, exprs: vec![], strings: vec![] },
                NativeOperation::RestartRuntime,
                "Special",
                "Special(SpecialFunction=RestartRuntime)",
            ),
            (
                Op::Other { kind: EXIT_RUNTIME, exprs: vec![], strings: vec![] },
                NativeOperation::ExitRuntime,
                "Special",
                "Special(SpecialFunction=ExitRuntime)",
            ),
            (
                Op::Other { kind: CONFIGURATION, exprs: vec![], strings: vec![] },
                NativeOperation::Configuration,
                "Special",
                "Special(SpecialFunction=Configuration)",
            ),
            (
                Op::Other { kind: EVENT_LOG, exprs: vec![], strings: vec![] },
                NativeOperation::EventLog,
                "Special",
                "Special(SpecialFunction=EventLog)",
            ),
            (
                Op::Other { kind: OPEN_ALARM_PANEL, exprs: vec![], strings: vec![] },
                NativeOperation::OpenAlarmPanel,
                "Special",
                "Special(SpecialFunction=OpenAlarmPanel)",
            ),
            (
                Op::Other { kind: CONTROLLER_START, exprs: vec![], strings: vec![] },
                NativeOperation::ControllerStart,
                "Controller",
                "Controller(Operation=Start)",
            ),
            (
                Op::Other { kind: CONTROLLER_STOP, exprs: vec![], strings: vec![] },
                NativeOperation::ControllerStop,
                "Controller",
                "Controller(Operation=Stop)",
            ),
            (
                Op::Other { kind: BACKLIGHT_COLOR, exprs: vec![], strings: vec!["2".into()] },
                NativeOperation::BacklightColor { color: 2 },
                "BacklightColor",
                "BacklightColor(Color=2)",
            ),
            (
                Op::Other { kind: SET_USER_LANGUAGE, exprs: vec![], strings: vec!["1:".into()] },
                NativeOperation::SetLanguage { language: "1".into() },
                "Special",
                "Special(SpecialFunction=ChangeUserApplicationLanguage, Language=1)",
            ),
            (
                Op::Other { kind: SET_SYSTEM_LANGUAGE, exprs: vec![], strings: vec!["5: Spanish".into()] },
                NativeOperation::SetSystemLanguage { language: "5: Spanish".into() },
                "Special",
                "Special(SpecialFunction=ChangeSystemLanguage, Language=5: Spanish)",
            ),
            (
                Op::Other { kind: DELAY, exprs: vec![Expr::constant("500", "")], strings: vec![] },
                NativeOperation::Delay { ms: "500".into() },
                "Delay",
                "Delay(Time=500)",
            ),
            (
                Op::Other { kind: ALARM_ACK_ALL, exprs: vec![], strings: vec!["AlarmSummary1".into()] },
                NativeOperation::AlarmSummary {
                    operation: "ACKAll".into(),
                    alarm_summary: "AlarmSummary1".into(),
                    jump_value: None,
                },
                "Alarm",
                "Alarm(Operation=ACKAll, AlarmSummary=AlarmSummary1)",
            ),
            (
                Op::Other {
                    kind: ALARM_JUMP,
                    exprs: vec![Expr::constant("3", "")],
                    strings: vec!["AlarmSummary1".into()],
                },
                NativeOperation::AlarmSummary {
                    operation: "Jump".into(),
                    alarm_summary: "AlarmSummary1".into(),
                    jump_value: Some("3".into()),
                },
                "Alarm",
                "Alarm(Operation=Jump, AlarmSummary=AlarmSummary1, Value=3)",
            ),
        ];

        for (op, expected_decoded, expected_kind, expected_fmt) in cases {
            assert_eq!(decode_op(&op), expected_decoded, "decode_op mismatch for {op:?}");
            assert_eq!(op_kind_name(&op), expected_kind, "op_kind_name mismatch for {op:?}");
            assert_eq!(format_op(&op), expected_fmt, "format_op mismatch for {op:?}");
        }
    }

    #[test]
    fn offline_native_actions_pure_and_mixed_with_status_flags() {
        let vdz = std::path::PathBuf::from(EXAMPLES).join("Compact_Hardwired_M221.vdz");
        if !vdz.is_file() {
            return;
        }
        let frame = Path::new(r"C:\Program Files (x86)\Schneider Electric\Vijeo-Designer 6.3\Vijeo-Frame");
        let frame_opt = crate::script::is_available(frame).then_some(frame);

        let mut cfb = crate::swx::open_vdz(&vdz).unwrap();
        let baseline_val =
            crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

        let t_bytes = crate::swx::stream(&mut cfb, "/Services/TagDatabase").unwrap();
        let ns_bytes = crate::swx::stream(&mut cfb, "/Services/NameServer").unwrap();
        let mut db = TagDb::parse(t_bytes, ns_bytes).unwrap();
        db.select(0).unwrap();
        let syms = crate::script::symbols_from_tagdb(&db);
        let bool_var = syms.iter().find(|(n, t)| t == "BOOL" && !n.starts_with('_')).unwrap().0.clone();
        let int_var = syms.iter().find(|(n, t)| t == "INTEGER" && !n.starts_with('_')).unwrap().0.clone();
        let str_var = syms.iter().find(|(n, t)| t == "STRING" && !n.starts_with('_')).map(|(n, _)| n.clone());

        let all_screens = screens::list_screens(&mut cfb, 0, false);
        let base_panel = all_screens.iter().find(|s| s.group == screens::BASE).unwrap().clone();
        let popup_panel = all_screens.iter().find(|s| s.group == screens::POPUP).cloned();
        let lang_info = crate::langdb::load(&mut cfb, 0).unwrap().1.unwrap().list_languages();
        let first_lang_name = lang_info.languages[0].name.clone();
        let first_lang_num = lang_info.languages[0].number.unwrap_or(1);

        // Pick a variable NOT currently listed in base_panel's StatusFlags so we can verify StatusFlags sync.
        let sf_path = format!("{}/StatusFlags", base_panel.dir);
        let sf_before = PanelStatusFlags::parse(&crate::swx::stream(&mut cfb, &sf_path).unwrap()).unwrap();
        let non_var_deps_before: Vec<String> = sf_before.deps.iter().filter(|d| !d.starts_with("(1)")).cloned().collect();
        let unreferenced_var = db
            .vars
            .iter()
            .find(|v| {
                !v.name.starts_with('_')
                    && v.id != 0
                    && !sf_before.deps.iter().any(|d| d == &format!("(1){}", v.id))
                    && matches!(
                        db.data_type_name(v.props.iter().find(|p| p.id == prop::TYPE).and_then(Prop::int)).as_str(),
                        "BOOL" | "INT" | "UINT" | "DINT" | "UDINT"
                    )
            })
            .cloned();

        // 1) Pure native global action (ZERO scripts -> must succeed with frame_dir = None!).
        let mut native_ops = vec![
            NativeOperation::ChangePanel { panel: base_panel.name.clone() },
            NativeOperation::PreviousPanel,
            NativeOperation::BitSet { variable: bool_var.clone() },
            NativeOperation::BitReset { variable: bool_var.clone() },
            NativeOperation::BitToggle { variable: bool_var.clone() },
            NativeOperation::WordSet { variable: int_var.clone(), value: "100".into() },
            NativeOperation::WordAdd { variable: int_var.clone(), value: "5".into() },
            NativeOperation::WordSubtract { variable: int_var.clone(), value: "2".into() },
            NativeOperation::WordAnd { variable: int_var.clone(), value: "255".into() },
            NativeOperation::WordOr { variable: int_var.clone(), value: "1".into() },
            NativeOperation::WordXor { variable: int_var.clone(), value: "3".into() },
            NativeOperation::StopSound,
            NativeOperation::Beep,
            NativeOperation::Login,
            NativeOperation::Logout,
            NativeOperation::LockInput,
            NativeOperation::UnlockInput,
            NativeOperation::SetLanguage { language: first_lang_name.clone() },
            NativeOperation::SetSystemLanguage { language: "Spanish".into() },
            NativeOperation::Delay { ms: "250".into() },
            NativeOperation::Decision {
                condition: format!("{int_var} == 100"),
                if_true: vec![NativeOperation::Beep],
                if_false: vec![NativeOperation::BitReset { variable: bool_var.clone() }],
            },
        ];
        if let Some(ref sv) = str_var {
            native_ops.push(NativeOperation::StringOverwrite { variable: sv.clone(), value: "READY".into() });
            native_ops.push(NativeOperation::StringAdd { variable: sv.clone(), value: "!".into() });
        }
        if let Some(ref pop) = popup_panel {
            native_ops.push(NativeOperation::OpenPopup { popup: pop.name.clone(), x: None, y: None });
            native_ops.push(NativeOperation::OpenPopup { popup: pop.name.clone(), x: Some(10), y: Some(20) });
            native_ops.push(NativeOperation::ClosePopup { popup: pop.name.clone() });
        }

        let edit_pure = vec![NativeActionEditOp::AddGlobal {
            trigger: ActionTriggerSpec::Event { event: "OnStartup".into() },
            interlock: None,
            description: Some("Pure native action (zero JS)".into()),
            operations: native_ops.clone(),
        }];
        let out_pure = edit_native_actions_offline(&mut cfb, 0, &edit_pure, None, false).unwrap();
        assert_eq!(out_pure.changes.len(), 1);

        let streams_mid: BTreeMap<String, Vec<u8>> =
            crate::swx::all_streams(&mut cfb).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        let decoded_globals = global_actions_decoded(&streams_mid, &out_pure.target).unwrap();
        let added = decoded_globals.last().unwrap();
        assert_eq!(added.description.as_deref(), Some("Pure native action (zero JS)"));
        assert_eq!(added.operations.len(), native_ops.len());
        assert!(added.operations.contains(&NativeOperation::Beep));
        assert!(added.operations.contains(&NativeOperation::Login));
        assert!(added.operations.contains(&NativeOperation::Logout));
        assert!(added.operations.contains(&NativeOperation::SetLanguage { language: first_lang_num.to_string() }));
        assert!(added.operations.contains(&NativeOperation::SetSystemLanguage { language: "5: Spanish".into() }));
        assert!(added.operations.contains(&NativeOperation::Delay { ms: "250".into() }));

        // Verify raw OIDs were written for WordAnd / Decision expressions.
        let raw_added = global_actions_raw(&streams_mid).unwrap().pop().unwrap();
        let has_word_and_oid = raw_added.operations.iter().any(|a| match &a.op {
            Op::Other { kind, exprs, .. } if *kind == native_kind::WORD_AND => {
                exprs[0].l24 == 0x404 && exprs[0].raw.contains("{T,2:1.")
            }
            _ => false,
        });
        assert!(has_word_and_oid, "WordAnd must have l24=0x404 and real TagDb OID");

        // 2) Add a Panel Action referencing an unreferenced variable -> StatusFlags must gain `(1)<oid>`.
        if let Some(ref uv) = unreferenced_var {
            let panel_op = if db.data_type_name(uv.props.iter().find(|p| p.id == prop::TYPE).and_then(Prop::int)) == "BOOL" {
                NativeOperation::BitToggle { variable: uv.name.clone() }
            } else {
                NativeOperation::WordSet { variable: uv.name.clone(), value: "1".into() }
            };
            let initial_panel_len = panel_actions_raw(&streams_mid, &base_panel.dir).unwrap().len();
            edit_native_actions_offline(
                &mut cfb,
                0,
                &[NativeActionEditOp::AddPanelAction {
                    group: Some(screens::BASE.into()),
                    panel: base_panel.name.clone(),
                    trigger: ActionTriggerSpec::Event { event: "OnOpen".into() },
                    interlock: None,
                    description: Some("Panel native op for StatusFlags test".into()),
                    operations: vec![panel_op, NativeOperation::Beep],
                }],
                None,
                false,
            )
            .unwrap();

            let sf_after_add = PanelStatusFlags::parse(&crate::swx::stream(&mut cfb, &sf_path).unwrap()).unwrap();
            let want_dep = format!("(1){}", uv.id);
            assert!(
                sf_after_add.deps.contains(&want_dep),
                "StatusFlags must include panel action variable OID {want_dep}; got {:?}",
                sf_after_add.deps
            );
            let non_var_after: Vec<String> = sf_after_add.deps.iter().filter(|d| !d.starts_with("(1)")).cloned().collect();
            assert_eq!(non_var_after, non_var_deps_before, "non-(1) StatusFlags entries must be preserved");

            // Delete the added panel action -> `(1)<oid>` must be removed cleanly.
            edit_native_actions_offline(
                &mut cfb,
                0,
                &[NativeActionEditOp::DeletePanelAction {
                    group: Some(screens::BASE.into()),
                    panel: base_panel.name.clone(),
                    index: (initial_panel_len + 1) as u32,
                }],
                None,
                false,
            )
            .unwrap();
            let sf_after_del = PanelStatusFlags::parse(&crate::swx::stream(&mut cfb, &sf_path).unwrap()).unwrap();
            assert!(!sf_after_del.deps.contains(&want_dep), "StatusFlags must drop deleted action variable OID");
        }

        // 3) Mixed native + compiled Script action when Vijeo 6.3 is installed.
        if frame_opt.is_some() {
            let mixed = vec![NativeActionEditOp::AddGlobal {
                trigger: ActionTriggerSpec::Periodic { frequency: 1.0, scheduling: Some("Normal".into()) },
                interlock: None,
                description: Some("Mixed native + script".into()),
                operations: vec![
                    NativeOperation::BitSet { variable: bool_var.clone() },
                    NativeOperation::Script {
                        script: format!("{int_var}.write({int_var}.getIntValue() + 1);"),
                        compiled: None,
                    },
                    NativeOperation::Beep,
                ],
            }];
            edit_native_actions_offline(&mut cfb, 0, &mixed, frame_opt, false).unwrap();
        }

        // 4) Validation must not introduce any new errors compared to baseline.
        let after_val =
            crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert_eq!(
            after_val.errors, baseline_val.errors,
            "native actions must not introduce validation errors: {:?}",
            after_val
        );

        // 4b) Verify PlaySound (0x3C once / 0x3D repeat) round-trip and decode cleanly.
        let sound_out = edit_native_actions_offline(
            &mut cfb,
            0,
            &[NativeActionEditOp::AddGlobal {
                trigger: ActionTriggerSpec::Event { event: "OnStartup".into() },
                interlock: None,
                description: Some("Sound ops".into()),
                operations: vec![
                    NativeOperation::PlaySound { file: "alert.wav".into(), repeat: false },
                    NativeOperation::PlaySound { file: "siren.wav".into(), repeat: true },
                    NativeOperation::StopSound,
                ],
            }],
            None,
            false,
        )
        .unwrap();
        let streams_sound: BTreeMap<String, Vec<u8>> =
            crate::swx::all_streams(&mut cfb).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        let sound_decoded = global_actions_decoded(&streams_sound, &sound_out.target).unwrap();
        assert_eq!(
            sound_decoded.last().unwrap().operations,
            vec![
                NativeOperation::PlaySound { file: "alert.wav".into(), repeat: false },
                NativeOperation::PlaySound { file: "siren.wav".into(), repeat: true },
                NativeOperation::StopSound,
            ]
        );

        // 5) Error checks: unknown user language, unknown system language, Jump without value, negative delay.
        assert!(edit_native_actions_offline(
            &mut cfb,
            0,
            &[NativeActionEditOp::AddGlobal {
                trigger: ActionTriggerSpec::Event { event: "OnStartup".into() },
                interlock: None,
                description: None,
                operations: vec![NativeOperation::SetLanguage { language: "NoSuchLanguage".into() }],
            }],
            None,
            true,
        )
        .is_err());
        assert!(edit_native_actions_offline(
            &mut cfb,
            0,
            &[NativeActionEditOp::AddGlobal {
                trigger: ActionTriggerSpec::Event { event: "OnStartup".into() },
                interlock: None,
                description: None,
                operations: vec![NativeOperation::SetSystemLanguage { language: "Klingon".into() }],
            }],
            None,
            true,
        )
        .is_err());
        assert!(edit_native_actions_offline(
            &mut cfb,
            0,
            &[NativeActionEditOp::AddGlobal {
                trigger: ActionTriggerSpec::Event { event: "OnStartup".into() },
                interlock: None,
                description: None,
                operations: vec![NativeOperation::AlarmSummary {
                    operation: "Jump".into(),
                    alarm_summary: "AlarmSummary1".into(),
                    jump_value: None,
                }],
            }],
            None,
            true,
        )
        .is_err());
        assert!(edit_native_actions_offline(
            &mut cfb,
            0,
            &[NativeActionEditOp::AddGlobal {
                trigger: ActionTriggerSpec::Event { event: "OnStartup".into() },
                interlock: None,
                description: None,
                operations: vec![NativeOperation::Delay { ms: "-10".into() }],
            }],
            None,
            true,
        )
        .is_err());
    }
}
