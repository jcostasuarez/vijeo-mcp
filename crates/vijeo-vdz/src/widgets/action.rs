//! CNativeAction (HMIManagers.dll, `CNativeAction::Save/Load`): an action on a switch
//! (Switch: "on touch", "on release", and "while pressed" lists).
//!
//! Grammar:
//! ```text
//! u32  version        7 (Load accepts 1..7; 6+ includes InternalID at the end)
//! u32  reserved       Save writes a local variable (0 across the corpus); Load reads and ignores it
//! u32  kind           eNP_ACTION_TYPE
//! ...  body by kind   (`layout` table): k × CExpression, s × BSTR
//! u32  internal_id    XML InternalID (1-based action order within the object)
//! ```
//! The body layout is determined by `CNativeAction::Load` based on kind (Save writes whichever expressions
//! exist, which for a well-formed object is identical):
//! - 1 expression (dest): bit 0..4, 100, 0x70..0x7C, 0x81..0x86, 0x88, 0x8A..0x8C, 0xEC
//! - 2 expressions (dest, src): word 10..15, 0x6E, 0x6F
//! - none: 0x14, 0x3E, 0x50..0x57, 0xE6, 0xE7, 0xED, 0xEE, 0xFA, 0xFB
//! - 1 BSTR: 0x15, 0x1E, 0x22, 0x23, 0x28..0x2D, 0x2F..0x37, 0x3C, 0x3D, 0x46, 0x47, 0xC8..0xD1,
//!   0xDC..0xE3 (0xE0 also has 1 leading expression), 0xEB, 0xF2, 0xF3, 0xF4, 0xF6
//! - 1 expression + BSTR: 0x1F, 0x2E, 0xF5, 0xF9
//! - 2 expressions + BSTR: 0x20 (open popup: X, Y), 0xEF, 0xF0, 0xF1
//! - 3 expressions + BSTR: 0x21, 0xF8, 0xFC
//! - 2 BSTR: 0x5A (script: source text and second string)
//! - 0xF7 (decision): 1 expression (condition) + 2 CActionList (u8 n + n CNativeAction): true / false branches.

use super::bin::{Reader, Writer, R};
use super::expr::Expr;

pub const ACTION_VERSION: u32 = 7;

/// Named action types (`eNP_ACTION_TYPE`; XML names).
pub mod kind {
    pub const BIT_SET: u32 = 0;
    pub const BIT_RESET: u32 = 1;
    pub const BIT_MOMENTARY_ON: u32 = 2;
    pub const BIT_MOMENTARY_OFF: u32 = 3;
    pub const BIT_TOGGLE: u32 = 4;
    pub const WORD_SET: u32 = 10;
    pub const WORD_ADD: u32 = 11;
    pub const WORD_SUBTRACT: u32 = 12;
    pub const WORD_AND: u32 = 13;
    pub const WORD_OR: u32 = 14;
    pub const WORD_XOR: u32 = 15;
    pub const PREVIOUS_PANEL: u32 = 0x14;
    pub const CHANGE_PANEL: u32 = 0x15;
    pub const POPUP_OPEN_CENTERED: u32 = 0x1E;
    pub const POPUP_OPEN: u32 = 0x20;
    pub const POPUP_CLOSE: u32 = 0x22;
    pub const CONFIGURATION: u32 = 0x52;
    pub const SCRIPT: u32 = 0x5A;
    pub const STRING_OVERWRITE: u32 = 0x6E;
    pub const STRING_ADD: u32 = 0x6F;
    pub const DECISION: u32 = 0xF7;
}

/// Number of expressions and BSTRs in the body for each action kind (version 7).
pub fn layout(k: u32) -> Option<(usize, usize)> {
    Some(match k {
        0..=4 | 100 | 0x70..=0x7C | 0x81..=0x86 | 0x88 | 0x8A..=0x8C | 0xEC => (1, 0),
        10..=15 | 0x6E | 0x6F => (2, 0),
        0x14 | 0x3E | 0x50..=0x57 | 0xE6 | 0xE7 | 0xED | 0xEE | 0xFA | 0xFB => (0, 0),
        0xE0 => (1, 1),
        0x15 | 0x1E | 0x22 | 0x23 | 0x28..=0x2D | 0x2F..=0x37 | 0x3C | 0x3D | 0x46 | 0x47 | 0xC8..=0xD1 | 0xDC..=0xE3
        | 0xEB | 0xF2 | 0xF3 | 0xF4 | 0xF6 => (0, 1),
        0x1F | 0x2E | 0xF5 | 0xF9 => (1, 1),
        0x20 | 0xEF | 0xF0 | 0xF1 => (2, 1),
        0x21 | 0xF8 | 0xFC => (3, 1),
        0x5A => (0, 2),
        _ => return None,
    })
}

/// Action operation.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    BitSet(Expr),
    BitReset(Expr),
    BitToggle(Expr),
    BitMomentaryOn(Expr),
    BitMomentaryOff(Expr),
    /// `dest := value` (value: constant via `Expr::constant` or variable via `Expr::int_value`).
    WordSet { dest: Expr, value: Expr },
    WordAdd { dest: Expr, value: Expr },
    WordSubtract { dest: Expr, value: Expr },
    /// Change panel: base panel number as text ("2" for P2).
    ChangePanel(String),
    PreviousPanel,
    /// Open popup at a position (`PopupPanelPosition="AtPosition"`): X and Y expressions and the popup PanelID
    /// as text ("10001" for P10001).
    PopupOpen { x: Expr, y: Expr, target: String },
    /// Open centered popup (`Centered`, kind 0x1E): popup PanelID as text.
    PopupOpenCentered(String),
    /// Close popup: PanelID as text; "-1" (`P4294967295` in XML) closes the popup containing the switch.
    PopupClose(String),
    /// Action script (0x5A): source text (variables as `{F,2:2.<id>,Folder}.{T,2:2.<id>,Var}`) and compiled Java
    /// (`end:{...}`).
    Script { source: String, compiled: String },
    /// Decision: condition and two nested lists (`<Decision>`, `<DecisionTrueList>`, `<DecisionFalseList>`).
    Decision { cond: Expr, if_true: Vec<Action>, if_false: Vec<Action> },
    /// Any other kind: expressions and strings in stream order.
    Other { kind: u32, exprs: Vec<Expr>, strings: Vec<String> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    pub version: u32,
    pub reserved: u32,
    pub op: Op,
    pub internal_id: u32,
}

impl Op {
    pub fn kind(&self) -> u32 {
        use kind::*;
        match self {
            Op::BitSet(_) => BIT_SET,
            Op::BitReset(_) => BIT_RESET,
            Op::BitToggle(_) => BIT_TOGGLE,
            Op::BitMomentaryOn(_) => BIT_MOMENTARY_ON,
            Op::BitMomentaryOff(_) => BIT_MOMENTARY_OFF,
            Op::WordSet { .. } => WORD_SET,
            Op::WordAdd { .. } => WORD_ADD,
            Op::WordSubtract { .. } => WORD_SUBTRACT,
            Op::ChangePanel(_) => CHANGE_PANEL,
            Op::PreviousPanel => PREVIOUS_PANEL,
            Op::PopupOpen { .. } => POPUP_OPEN,
            Op::PopupOpenCentered(_) => POPUP_OPEN_CENTERED,
            Op::PopupClose(_) => POPUP_CLOSE,
            Op::Script { .. } => SCRIPT,
            Op::Decision { .. } => DECISION,
            Op::Other { kind, .. } => *kind,
        }
    }

    /// Body expressions and strings, in stream order.
    pub(crate) fn parts(&self) -> (Vec<&Expr>, Vec<&str>) {
        match self {
            Op::BitSet(e) | Op::BitReset(e) | Op::BitToggle(e) | Op::BitMomentaryOn(e) | Op::BitMomentaryOff(e) => {
                (vec![e], vec![])
            }
            Op::WordSet { dest, value } | Op::WordAdd { dest, value } | Op::WordSubtract { dest, value } => {
                (vec![dest, value], vec![])
            }
            Op::ChangePanel(s) | Op::PopupClose(s) | Op::PopupOpenCentered(s) => (vec![], vec![s.as_str()]),
            Op::Script { source, compiled } => (vec![], vec![source.as_str(), compiled.as_str()]),
            Op::PreviousPanel => (vec![], vec![]),
            Op::PopupOpen { x, y, target } => (vec![x, y], vec![target.as_str()]),
            Op::Other { exprs, strings, .. } => (exprs.iter().collect(), strings.iter().map(|s| s.as_str()).collect()),
            Op::Decision { cond, .. } => (vec![cond], vec![]),
        }
    }

    fn from_parts(k: u32, mut exprs: Vec<Expr>, mut strings: Vec<String>) -> Op {
        use kind::*;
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
}

impl Action {
    pub fn new(op: Op, internal_id: u32) -> Action {
        Action { version: ACTION_VERSION, reserved: 0, op, internal_id }
    }

    pub fn parse(r: &mut Reader) -> R<Action> {
        let at = r.p;
        let version = r.u32()?;
        if !(1..=ACTION_VERSION).contains(&version) {
            return Err(format!("CNativeAction version {version} at {at:#x} (only 1..={ACTION_VERSION} supported)"));
        }
        let reserved = r.u32()?;
        let k = r.u32()?;
        if k == kind::DECISION {
            let cond = Expr::parse(r)?;
            let if_true = parse_nested(r)?;
            let if_false = parse_nested(r)?;
            let internal_id = if version >= 6 { r.u32()? } else { 0 };
            return Ok(Action { version, reserved, op: Op::Decision { cond, if_true, if_false }, internal_id });
        }
        let (ne, ns) = layout(k).ok_or_else(|| format!("unsupported CNativeAction kind {k:#x} at {at:#x}"))?;
        let mut exprs = Vec::with_capacity(ne);
        for _ in 0..ne {
            exprs.push(Expr::parse(r)?);
        }
        let mut strings = Vec::with_capacity(ns);
        for _ in 0..ns {
            strings.push(r.bstr()?);
        }
        let internal_id = if version >= 6 { r.u32()? } else { 0 };
        Ok(Action { version, reserved, op: Op::from_parts(k, exprs, strings), internal_id })
    }

    pub fn write(&self, w: &mut Writer) {
        w.u32(self.version);
        w.u32(self.reserved);
        w.u32(self.op.kind());
        let (es, ss) = self.op.parts();
        for e in es {
            e.write(w);
        }
        for s in ss {
            w.bstr(s);
        }
        if let Op::Decision { if_true, if_false, .. } = &self.op {
            write_nested(w, if_true);
            write_nested(w, if_false);
        }
        if self.version >= 6 {
            w.u32(self.internal_id);
        }
    }
}

/// CActionList::Save (decision branch lists): u8 n + n actions.
fn parse_nested(r: &mut Reader) -> R<Vec<Action>> {
    let n = r.u8()?;
    (0..n).map(|_| Action::parse(r)).collect()
}

fn write_nested(w: &mut Writer, l: &[Action]) {
    w.u8(l.len() as u8);
    for a in l {
        a.write(w);
    }
}

/// Action list (`CArray<CNativeAction>`): u32 n + n actions.
pub fn parse_list(r: &mut Reader) -> R<Vec<Action>> {
    let at = r.p;
    let n = r.u32()?;
    if n > 256 {
        return Err(format!("action list with {n} items at {at:#x}"));
    }
    (0..n).map(|_| Action::parse(r)).collect()
}

pub fn write_list(w: &mut Writer, l: &[Action]) {
    w.u32(l.len() as u32);
    for a in l {
        a.write(w);
    }
}

/// Remaps a string panel ID (`"12"`, `"P12"`, `"10031"`, `"P10031"`) according to `mapping`.
/// Returns `true` if `target` was modified.
pub fn remap_panel_id_str(target: &mut String, mapping: &std::collections::BTreeMap<u32, u32>) -> bool {
    let trimmed = target.trim();
    let (has_p, digits) = if let Some(rest) = trimmed.strip_prefix('P').or_else(|| trimmed.strip_prefix('p')) {
        (true, rest)
    } else {
        (false, trimmed)
    };
    let Ok(id) = digits.parse::<u32>() else { return false };
    let Some(&new_id) = mapping.get(&id) else { return false };
    if new_id == id {
        return false;
    }
    *target = if has_p { format!("P{new_id}") } else { new_id.to_string() };
    true
}

/// Remaps `ChangePanel`, `PopupOpen`, `PopupOpenCentered`, and `PopupClose` target IDs in a slice
/// of `Action`s (recursing into `Op::Decision` branches). Returns the number of remapped actions.
pub fn remap_actions_panel_ids(actions: &mut [Action], mapping: &std::collections::BTreeMap<u32, u32>) -> usize {
    let mut count = 0;
    for a in actions {
        match &mut a.op {
            Op::ChangePanel(t) | Op::PopupOpen { target: t, .. } | Op::PopupOpenCentered(t) | Op::PopupClose(t) => {
                if remap_panel_id_str(t, mapping) {
                    count += 1;
                }
            }
            Op::Decision { if_true, if_false, .. } => {
                count += remap_actions_panel_ids(if_true, mapping);
                count += remap_actions_panel_ids(if_false, mapping);
            }
            _ => {}
        }
    }
    count
}

fn format_panel_target(raw: &str) -> String {
    let t = raw.trim();
    if t == "-1" {
        return "self".to_owned();
    }
    let digits = t.strip_prefix('P').or_else(|| t.strip_prefix('p')).unwrap_or(t);
    if digits.parse::<u32>().is_ok() {
        format!("P{digits}")
    } else {
        t.to_owned()
    }
}

/// Compact, searchable summaries of panel/popup navigation actions (including nested `Op::Decision`
/// branches), e.g. `"action=ChangePanel(P12)"`, `"action=PopupOpen(P10031)"`, `"action=PopupClose(self)"`.
pub fn panel_action_summary_strings(actions: &[Action]) -> Vec<String> {
    fn go(actions: &[Action], out: &mut Vec<String>) {
        for a in actions {
            match &a.op {
                Op::ChangePanel(t) => {
                    let s = format!("action=ChangePanel({})", format_panel_target(t));
                    if !out.contains(&s) {
                        out.push(s);
                    }
                }
                Op::PopupOpen { target, .. } => {
                    let s = format!("action=PopupOpen({})", format_panel_target(target));
                    if !out.contains(&s) {
                        out.push(s);
                    }
                }
                Op::PopupOpenCentered(target) => {
                    let s = format!("action=PopupOpenCentered({})", format_panel_target(target));
                    if !out.contains(&s) {
                        out.push(s);
                    }
                }
                Op::PopupClose(target) => {
                    let s = format!("action=PopupClose({})", format_panel_target(target));
                    if !out.contains(&s) {
                        out.push(s);
                    }
                }
                Op::Decision { if_true, if_false, .. } => {
                    go(if_true, out);
                    go(if_false, out);
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    go(actions, &mut out);
    out
}

/// `TouchAnimation` (`Touch.ocx`, GUID `{765B4F06-4A94-400A-85A7-20BC624D09BB}`, animation manager slot 6).
///
/// Attached to `Image` (`Bitmap.dll`), `Rectangle`, `Text`, `Group`, etc. via the common header extension.
/// Unlike `Switch` (`CNativeAction`, which stores panel IDs as BSTR text), `Touch.ocx` stores both
/// `ChangePanel` (`SpeServerID`) and `PopupPanel` (`PopupPanelName`, when `PopupPanelNameOrID == 2`)
/// as 16-bit integers (`PX_Short`) inside `CTouchCtrl::DoPropExchange` (version 12 in Vijeo-Designer 6.3).
pub mod touch {
    use std::collections::BTreeMap;

    use crate::objects::Node;
    use crate::widgets::anim::{self, Animation, Extent, Kind};
    use crate::widgets::bin::{Reader, Writer, R};

    /// `Touch.ocx` `ExchangeVersion` written by Vijeo-Designer 6.3 (`FUN_61e88ac0`).
    pub const VERSION: u32 = 12;

    /// Popup action codes (`DAT_61ec3580` in `Touch.ocx`).
    pub mod popup_action {
        pub const CLOSE: i16 = 0;
        pub const OPEN: i16 = 1;
    }

    /// Popup target mode (`PopupPanelNameOrID` in `Touch.ocx`).
    pub mod popup_target {
        pub const BY_PANEL_ID: i16 = 2;
        pub const BY_WINDOW_NAME: i16 = 3;
    }

    /// Popup open position (`DAT_61ec35bc` in `Touch.ocx`).
    pub mod popup_position {
        pub const CENTERED: i16 = 4;
        pub const AT_POSITION: i16 = 5;
    }

    /// Special function codes (`DAT_61ec35f8` in `Touch.ocx`).
    pub mod special_fn {
        pub const PREVIOUS_PANEL: i16 = 0;
        pub const RESTART_RUNTIME: i16 = 1;
        pub const CONFIGURATION: i16 = 2;
        pub const CHANGE_PANEL: i16 = 3;
        pub const CHANGE_SYSTEM_LANG: i16 = 6;
        pub const CHANGE_USER_LANG: i16 = 7;
        pub const EXIT_RUNTIME: i16 = 8;
        pub const PLAY_SOUND: i16 = 9;
        pub const STOP_SOUND: i16 = 10;
    }

    /// Word operation source (`SrcType` in `Touch.ocx`).
    #[allow(clippy::large_enum_variant)]
    #[derive(Debug, Clone, PartialEq)]
    pub enum TouchWordSource {
        Constant(String),
        Expr(anim::Expr),
        None,
    }

    /// Special function row (`PpgFunctionSelection == 3`).
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum TouchSpecial {
        /// `SpeSpecial == 3`: change base panel to `P<id>` (`SpeServerID`, 16-bit PanelID).
        ChangePanel(u16),
        /// `SpeSpecial == 6`: change system language (`SpeSysLangID`).
        ChangeSystemLang(i16),
        /// `SpeSpecial == 7`: change user application language (`SpeUserLangID`).
        ChangeUserLang(i16),
        /// `SpeSpecial == 9`: play sound (`SpePlayMode` + `SpeSoundFileName`).
        PlaySound { play_mode: i16, file: String },
        /// Parameterless special functions (`0` PreviousPanel, `1` RestartRuntime, `2` Configuration,
        /// `8` ExitRuntime, `10` StopSound, or any unknown code).
        Simple(i16),
    }

    /// Popup target (`PopupPanelNameOrID`).
    #[allow(clippy::large_enum_variant)]
    #[derive(Debug, Clone, PartialEq)]
    pub enum TouchPopupTarget {
        /// `PopupPanelNameOrID == 2`, `version >= 9`: 16-bit PanelID (`0xFFFF` = `-1` closes current popup).
        ByPanelId(u16),
        /// `PopupPanelNameOrID == 2`, `version < 9`: legacy CString panel ID/name.
        ByPanelNameLegacy(String),
        /// `PopupPanelNameOrID == 3` (or any value `!= 2`): window name + panel ID expression.
        ByWindowName { name_or_id: i16, window_name: String, panel_id_expr: anim::Expr },
    }

    /// Popup open position (`PopupPanelCentered`, present when `action == popup_action::OPEN`).
    #[allow(clippy::large_enum_variant)]
    #[derive(Debug, Clone, PartialEq)]
    pub enum TouchPopupPosition {
        /// `PopupPanelCentered == 5`, `version >= 7`: X and Y coordinate expressions.
        AtPosition { x: anim::Expr, y: anim::Expr },
        /// `PopupPanelCentered == 5`, `version < 7`: legacy X and Y CStrings.
        AtPositionLegacy { x: String, y: String },
        /// `PopupPanelCentered == 4` (`Centered`) or other non-5 code.
        Mode(i16),
    }

    /// Single operation inside a `TouchAnimation` row (`PpgFunctionSelection`).
    #[allow(clippy::large_enum_variant)]
    #[derive(Debug, Clone, PartialEq)]
    pub enum TouchOp {
        /// `0`: Bit operation (`0` Set, `1` Reset, `2` Toggle, `3` MomentaryOn, `4` MomentaryOff).
        Bit { op: i16, dest: anim::Expr },
        /// `1`: Word operation (`src_type`: `0` Constant, `1` Expression).
        Word { src_type: i16, dest: anim::Expr, source: TouchWordSource },
        /// `2`: Script (`script_type`: `0` WhenTouch, `1` WhileTouch, `2` WhenRelease).
        Script { script_type: i16, source: String },
        /// `3`: Special function (including `ChangePanel(u16)`).
        Special(TouchSpecial),
        /// `4`: Popup panel open/close.
        PopupPanel { action: i16, target: TouchPopupTarget, position: Option<TouchPopupPosition> },
        /// Unknown `PpgFunctionSelection` code (no payload).
        Unknown(i16),
    }

    /// A single configured touch action row (`0..PpgRows`).
    #[derive(Debug, Clone, PartialEq)]
    pub struct TouchRow {
        /// `0` = always execute; `1` = conditional (`condition` is `Some`).
        pub always_condition: i16,
        pub condition: Option<anim::Expr>,
        pub op: TouchOp,
        /// `InternalID` (`PX_Short`, present when `version >= 12`).
        pub internal_id: i16,
    }

    /// A panel or popup PanelID referenced by a `TouchAnimation` row.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct TouchPanelRef {
        /// `"ChangePanel"`, `"PopupOpen"`, `"PopupOpenCentered"`, or `"PopupClose"`.
        pub kind: &'static str,
        /// Numeric PanelID (`u32::MAX` represents `-1` / `0xFFFF`, closing the current popup).
        pub panel_id: u32,
        /// `true` for popup targets, `false` for base panel `ChangePanel`.
        pub is_popup: bool,
    }

    /// Parsed `TouchAnimation` payload (the `n` bytes stored under `Kind::Touch` in the animation extension).
    #[derive(Debug, Clone, PartialEq)]
    pub struct TouchAnimation {
        pub version: u32,
        pub extent: Extent,
        pub reverse: bool,
        pub touch_buzzer: bool,
        pub output_buzzer: bool,
        pub enable_touch: bool,
        pub f_select_version: u32,
        pub rows: Vec<TouchRow>,
    }

    fn rbool(r: &mut Reader) -> R<bool> {
        let at = r.p;
        match r.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            v => Err(format!("TouchAnimation: PX_Bool unexpected value {v} at {at:#x}")),
        }
    }

    fn read_extent(r: &mut Reader) -> R<Extent> {
        let cx = r.i32()?;
        let cy = r.i32()?;
        let at = r.p;
        let stock = r.u32()?;
        if stock != 0 {
            return Err(format!("TouchAnimation: non-zero stock properties {stock:#x} at {at:#x}"));
        }
        Ok(Extent { cx, cy })
    }

    fn write_extent(w: &mut Writer, e: Extent) {
        w.i32(e.cx);
        w.i32(e.cy);
        w.u32(0);
    }

    fn parse_legacy_panel_id(s: &str) -> Option<u32> {
        let t = s.trim();
        if t == "-1" {
            return Some(u32::MAX);
        }
        let digits = t.strip_prefix('P').or_else(|| t.strip_prefix('p')).unwrap_or(t);
        digits.parse::<u32>().ok()
    }

    impl TouchAnimation {
        /// Parses the raw `Touch.ocx` `DoPropExchange` payload (versions 4..=12).
        pub fn parse(data: &[u8]) -> R<TouchAnimation> {
            let mut r = Reader::new(data);
            let version = r.u32()?;
            if !(4..=VERSION).contains(&version) {
                return Err(format!("TouchAnimation: unsupported version {version} (expected 4..={VERSION})"));
            }
            let extent = read_extent(&mut r)?;
            let at_rows = r.p;
            let row_count = r.i16()?;
            if !(0..=256).contains(&row_count) {
                return Err(format!("TouchAnimation: invalid PpgRows {row_count} at {at_rows:#x}"));
            }
            let reverse = rbool(&mut r)?;
            let touch_buzzer = rbool(&mut r)?;
            let output_buzzer = rbool(&mut r)?;
            let enable_touch = rbool(&mut r)?;
            let f_select_version = r.u32()?;

            let mut rows = Vec::with_capacity(row_count as usize);
            for i in 0..row_count as usize {
                let always_condition = r.i16()?;
                let condition = if always_condition == 1 { Some(anim::Expr::read(&mut r)?) } else { None };
                let func_sel = r.i16()?;
                let op = match func_sel {
                    0 => {
                        let bit_op = r.i16()?;
                        let dest = anim::Expr::read(&mut r)?;
                        TouchOp::Bit { op: bit_op, dest }
                    }
                    1 => {
                        let src_type = r.i16()?;
                        let dest = anim::Expr::read(&mut r)?;
                        let source = match src_type {
                            0 => TouchWordSource::Constant(r.cstring()?),
                            1 => TouchWordSource::Expr(anim::Expr::read(&mut r)?),
                            _ => TouchWordSource::None,
                        };
                        TouchOp::Word { src_type, dest, source }
                    }
                    2 => {
                        let script_type = r.i16()?;
                        let source = r.cstring()?;
                        TouchOp::Script { script_type, source }
                    }
                    3 => {
                        let special_code = r.i16()?;
                        let special = match special_code {
                            special_fn::CHANGE_PANEL => TouchSpecial::ChangePanel(r.u16()?),
                            special_fn::CHANGE_SYSTEM_LANG => TouchSpecial::ChangeSystemLang(r.i16()?),
                            special_fn::CHANGE_USER_LANG => TouchSpecial::ChangeUserLang(r.i16()?),
                            special_fn::PLAY_SOUND => {
                                let play_mode = r.i16()?;
                                let file = r.cstring()?;
                                TouchSpecial::PlaySound { play_mode, file }
                            }
                            other => TouchSpecial::Simple(other),
                        };
                        TouchOp::Special(special)
                    }
                    4 => {
                        let action = r.i16()?;
                        let name_or_id = r.i16()?;
                        let target = if name_or_id == popup_target::BY_PANEL_ID {
                            if version < 9 {
                                TouchPopupTarget::ByPanelNameLegacy(r.cstring()?)
                            } else {
                                TouchPopupTarget::ByPanelId(r.u16()?)
                            }
                        } else {
                            let window_name = r.cstring()?;
                            let panel_id_expr = anim::Expr::read(&mut r)?;
                            TouchPopupTarget::ByWindowName { name_or_id, window_name, panel_id_expr }
                        };
                        let position = if action == popup_action::OPEN {
                            let mode = r.i16()?;
                            Some(if mode == popup_position::AT_POSITION {
                                if version < 7 {
                                    TouchPopupPosition::AtPositionLegacy { x: r.cstring()?, y: r.cstring()? }
                                } else {
                                    TouchPopupPosition::AtPosition {
                                        x: anim::Expr::read(&mut r)?,
                                        y: anim::Expr::read(&mut r)?,
                                    }
                                }
                            } else {
                                TouchPopupPosition::Mode(mode)
                            })
                        } else {
                            None
                        };
                        TouchOp::PopupPanel { action, target, position }
                    }
                    other => TouchOp::Unknown(other),
                };
                let internal_id = if version >= 12 { r.i16()? } else { i as i16 };
                rows.push(TouchRow { always_condition, condition, op, internal_id });
            }

            if r.left() != 0 {
                return Err(format!("TouchAnimation: {} trailing bytes at {:#x}", r.left(), r.p));
            }
            Ok(TouchAnimation {
                version,
                extent,
                reverse,
                touch_buzzer,
                output_buzzer,
                enable_touch,
                f_select_version,
                rows,
            })
        }

        /// Serializes this `TouchAnimation` back to its exact `DoPropExchange` payload bytes.
        pub fn write(&self) -> Vec<u8> {
            let mut w = Writer::new();
            w.u32(self.version);
            write_extent(&mut w, self.extent);
            w.i16(self.rows.len() as i16);
            w.u8(self.reverse as u8);
            w.u8(self.touch_buzzer as u8);
            w.u8(self.output_buzzer as u8);
            w.u8(self.enable_touch as u8);
            w.u32(self.f_select_version);

            for row in &self.rows {
                w.i16(row.always_condition);
                if row.always_condition == 1 {
                    if let Some(cond) = &row.condition {
                        cond.write(&mut w);
                    }
                }
                match &row.op {
                    TouchOp::Bit { op, dest } => {
                        w.i16(0);
                        w.i16(*op);
                        dest.write(&mut w);
                    }
                    TouchOp::Word { src_type, dest, source } => {
                        w.i16(1);
                        w.i16(*src_type);
                        dest.write(&mut w);
                        match source {
                            TouchWordSource::Constant(c) if *src_type == 0 => w.cstring(c),
                            TouchWordSource::Expr(e) if *src_type == 1 => e.write(&mut w),
                            _ => {}
                        }
                    }
                    TouchOp::Script { script_type, source } => {
                        w.i16(2);
                        w.i16(*script_type);
                        w.cstring(source);
                    }
                    TouchOp::Special(sp) => {
                        w.i16(3);
                        match sp {
                            TouchSpecial::ChangePanel(id) => {
                                w.i16(special_fn::CHANGE_PANEL);
                                w.u16(*id);
                            }
                            TouchSpecial::ChangeSystemLang(id) => {
                                w.i16(special_fn::CHANGE_SYSTEM_LANG);
                                w.i16(*id);
                            }
                            TouchSpecial::ChangeUserLang(id) => {
                                w.i16(special_fn::CHANGE_USER_LANG);
                                w.i16(*id);
                            }
                            TouchSpecial::PlaySound { play_mode, file } => {
                                w.i16(special_fn::PLAY_SOUND);
                                w.i16(*play_mode);
                                w.cstring(file);
                            }
                            TouchSpecial::Simple(code) => {
                                w.i16(*code);
                            }
                        }
                    }
                    TouchOp::PopupPanel { action, target, position } => {
                        w.i16(4);
                        w.i16(*action);
                        match target {
                            TouchPopupTarget::ByPanelId(id) => {
                                w.i16(popup_target::BY_PANEL_ID);
                                if self.version < 9 {
                                    w.cstring(&id.to_string());
                                } else {
                                    w.u16(*id);
                                }
                            }
                            TouchPopupTarget::ByPanelNameLegacy(s) => {
                                w.i16(popup_target::BY_PANEL_ID);
                                w.cstring(s);
                            }
                            TouchPopupTarget::ByWindowName { name_or_id, window_name, panel_id_expr } => {
                                w.i16(*name_or_id);
                                w.cstring(window_name);
                                panel_id_expr.write(&mut w);
                            }
                        }
                        if *action == popup_action::OPEN {
                            match position {
                                Some(TouchPopupPosition::AtPosition { x, y }) => {
                                    w.i16(popup_position::AT_POSITION);
                                    x.write(&mut w);
                                    y.write(&mut w);
                                }
                                Some(TouchPopupPosition::AtPositionLegacy { x, y }) => {
                                    w.i16(popup_position::AT_POSITION);
                                    w.cstring(x);
                                    w.cstring(y);
                                }
                                Some(TouchPopupPosition::Mode(m)) => w.i16(*m),
                                None => w.i16(popup_position::CENTERED),
                            }
                        }
                    }
                    TouchOp::Unknown(code) => w.i16(*code),
                }
                if self.version >= 12 {
                    w.i16(row.internal_id);
                }
            }
            w.o
        }

        /// Extracts and parses the `TouchAnimation` from a `Node`'s extension, if present.
        pub fn from_node(node: &Node) -> Option<R<TouchAnimation>> {
            let ext = node.extension()?;
            let anims = match anim::parse_ext(ext) {
                Ok(a) => a,
                Err(e) => return Some(Err(e)),
            };
            let touch_guid = Kind::Touch.guid()?;
            anims.into_iter().find_map(|a| match a {
                Animation::Raw { guid, data } if guid == touch_guid => Some(TouchAnimation::parse(&data)),
                _ => None,
            })
        }

        /// Replaces or inserts this `TouchAnimation` into a `Node`'s extension.
        pub fn set_on_node(&self, node: &mut Node) -> R<()> {
            let touch_guid = Kind::Touch.guid().ok_or("TouchAnimation GUID unavailable")?;
            let mut anims = match node.extension() {
                Some(ext) => anim::parse_ext(ext)?,
                None => Vec::new(),
            };
            anim::set(&mut anims, Animation::Raw { guid: touch_guid, data: self.write() });
            node.set_extension(&anim::write_ext(&anims)?)
        }

        /// Returns all panel / popup `PanelID` references configured in this `TouchAnimation`.
        pub fn panel_refs(&self) -> Vec<TouchPanelRef> {
            let mut out = Vec::new();
            for row in &self.rows {
                match &row.op {
                    TouchOp::Special(TouchSpecial::ChangePanel(id)) => {
                        out.push(TouchPanelRef { kind: "ChangePanel", panel_id: u32::from(*id), is_popup: false });
                    }
                    TouchOp::PopupPanel { action, target, position } => {
                        let id_opt = match target {
                            TouchPopupTarget::ByPanelId(id) => {
                                Some(if *id == u16::MAX { u32::MAX } else { u32::from(*id) })
                            }
                            TouchPopupTarget::ByPanelNameLegacy(s) => parse_legacy_panel_id(s),
                            TouchPopupTarget::ByWindowName { .. } => None,
                        };
                        if let Some(panel_id) = id_opt {
                            let kind = if *action == popup_action::OPEN {
                                if matches!(position, Some(TouchPopupPosition::Mode(popup_position::CENTERED))) {
                                    "PopupOpenCentered"
                                } else {
                                    "PopupOpen"
                                }
                            } else {
                                "PopupClose"
                            };
                            out.push(TouchPanelRef { kind, panel_id, is_popup: true });
                        }
                    }
                    _ => {}
                }
            }
            out
        }

        /// Compact, searchable summaries of touch navigation/popup actions for `Node::strings()` / `vdz_panel_objects`.
        pub fn summary_strings(&self) -> Vec<String> {
            let mut out = Vec::new();
            let mut push = |s: String| {
                if !out.contains(&s) {
                    out.push(s);
                }
            };
            for row in &self.rows {
                match &row.op {
                    TouchOp::Special(TouchSpecial::ChangePanel(id)) => {
                        push(format!("touch=ChangePanel(P{id})"));
                    }
                    TouchOp::Special(TouchSpecial::Simple(special_fn::PREVIOUS_PANEL)) => {
                        push("touch=PreviousPanel".to_owned());
                    }
                    TouchOp::PopupPanel { action, target, position } => {
                        let verb = if *action == popup_action::OPEN { "PopupOpen" } else { "PopupClose" };
                        let pos_suffix = if *action == popup_action::OPEN {
                            match position {
                                Some(TouchPopupPosition::Mode(popup_position::CENTERED)) => ", Centered",
                                Some(TouchPopupPosition::AtPosition { .. })
                                | Some(TouchPopupPosition::AtPositionLegacy { .. }) => ", AtPosition",
                                _ => "",
                            }
                        } else {
                            ""
                        };
                        match target {
                            TouchPopupTarget::ByPanelId(u16::MAX) => {
                                push(format!("touch={verb}(self{pos_suffix})"));
                            }
                            TouchPopupTarget::ByPanelId(id) => {
                                push(format!("touch={verb}(P{id}{pos_suffix})"));
                            }
                            TouchPopupTarget::ByPanelNameLegacy(s) => {
                                push(format!("touch={verb}({}{pos_suffix})", super::format_panel_target(s)));
                            }
                            TouchPopupTarget::ByWindowName { window_name, .. } => {
                                push(format!("touch={verb}(window={window_name}{pos_suffix})"));
                            }
                        }
                    }
                    _ => {}
                }
            }
            out
        }

        /// Remaps `ChangePanel` and `PopupPanel` target PanelIDs according to `mapping`.
        /// Returns the number of rows modified, or an error if a mapped ID exceeds `u16::MAX`.
        pub fn remap_panel_ids(&mut self, mapping: &BTreeMap<u32, u32>) -> R<usize> {
            let mut count = 0;
            for row in &mut self.rows {
                match &mut row.op {
                    TouchOp::Special(TouchSpecial::ChangePanel(id)) => {
                        if let Some(&new_id) = mapping.get(&u32::from(*id)) {
                            let new_u16 = u16::try_from(new_id).map_err(|_| {
                                format!("TouchAnimation ChangePanel target PanelID {new_id} exceeds u16::MAX")
                            })?;
                            if new_u16 != *id {
                                *id = new_u16;
                                count += 1;
                            }
                        }
                    }
                    TouchOp::PopupPanel { target: TouchPopupTarget::ByPanelId(id), .. } => {
                        if *id != u16::MAX {
                            if let Some(&new_id) = mapping.get(&u32::from(*id)) {
                                let new_u16 = u16::try_from(new_id).map_err(|_| {
                                    format!("TouchAnimation PopupPanel target PanelID {new_id} exceeds u16::MAX")
                                })?;
                                if new_u16 != *id {
                                    *id = new_u16;
                                    count += 1;
                                }
                            }
                        }
                    }
                    TouchOp::PopupPanel { target: TouchPopupTarget::ByPanelNameLegacy(s), .. } => {
                        if super::remap_panel_id_str(s, mapping) {
                            count += 1;
                        }
                    }
                    _ => {}
                }
            }
            Ok(count)
        }

        /// Visits every mutable `anim::Expr` in this `TouchAnimation` (conditions, Bit/Word operands, Popup exprs).
        pub fn for_each_expr_mut(&mut self, mut f: impl FnMut(&mut anim::Expr) -> R<()>) -> R<()> {
            for row in &mut self.rows {
                if let Some(cond) = &mut row.condition {
                    f(cond)?;
                }
                match &mut row.op {
                    TouchOp::Bit { dest, .. } => f(dest)?,
                    TouchOp::Word { dest, source, .. } => {
                        f(dest)?;
                        if let TouchWordSource::Expr(e) = source {
                            f(e)?;
                        }
                    }
                    TouchOp::PopupPanel { target, position, .. } => {
                        if let TouchPopupTarget::ByWindowName { panel_id_expr, .. } = target {
                            f(panel_id_expr)?;
                        }
                        if let Some(TouchPopupPosition::AtPosition { x, y }) = position {
                            f(x)?;
                            f(y)?;
                        }
                    }
                    TouchOp::Script { .. } | TouchOp::Special(_) | TouchOp::Unknown(_) => {}
                }
            }
            Ok(())
        }

        /// Visits every mutable script source string (`TouchOp::Script`) in this `TouchAnimation`.
        pub fn for_each_script_mut(&mut self, mut f: impl FnMut(&mut String)) {
            for row in &mut self.rows {
                if let TouchOp::Script { source, .. } = &mut row.op {
                    f(source);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::touch::*;
    use super::{panel_action_summary_strings, remap_actions_panel_ids, Action, Op};
    use crate::widgets::anim::{self, Extent};
    use crate::widgets::expr::Expr;

    #[test]
    fn switch_panel_action_summaries_and_remap_cover_decision_branches() {
        let mut actions = vec![
            Action::new(Op::ChangePanel("12".into()), 1),
            Action::new(Op::PopupOpenCentered("10031".into()), 2),
            Action::new(
                Op::Decision {
                    cond: Expr::cond("LAB3.Ready"),
                    if_true: vec![Action::new(
                        Op::PopupOpen {
                            x: Expr::constant("10", ""),
                            y: Expr::constant("20", ""),
                            target: "10032".into(),
                        },
                        3,
                    )],
                    if_false: vec![Action::new(Op::PopupClose("-1".into()), 4)],
                },
                5,
            ),
        ];
        let strs = panel_action_summary_strings(&actions);
        assert_eq!(
            strs,
            vec![
                "action=ChangePanel(P12)",
                "action=PopupOpenCentered(P10031)",
                "action=PopupOpen(P10032)",
                "action=PopupClose(self)",
            ]
        );
        let map = std::collections::BTreeMap::from([(12u32, 52u32), (10031, 10051), (10032, 10052)]);
        assert_eq!(remap_actions_panel_ids(&mut actions, &map), 3);
        let strs_after = panel_action_summary_strings(&actions);
        assert_eq!(
            strs_after,
            vec![
                "action=ChangePanel(P52)",
                "action=PopupOpenCentered(P10051)",
                "action=PopupOpen(P10052)",
                "action=PopupClose(self)",
            ]
        );
    }

    #[test]
    fn touch_animation_roundtrip_all_row_kinds() {
        let cond = anim::Expr::var("LAB3.EnableTouch", anim::Use::Cond);
        let bit_dest = anim::Expr::var("LAB3.CmdBit", anim::Use::Cond);
        let word_dest = anim::Expr::var("LAB3.Setpoint", anim::Use::Int);
        let word_src = anim::Expr::var("LAB3.SourceVal", anim::Use::Int);
        let win_expr = anim::Expr::var("LAB3.PopupNum", anim::Use::Int);
        let pos_x = anim::Expr::number(120.0);
        let pos_y = anim::Expr::number(80.0);

        let ta = TouchAnimation {
            version: VERSION,
            extent: Extent::DEFAULT,
            reverse: false,
            touch_buzzer: true,
            output_buzzer: true,
            enable_touch: true,
            f_select_version: 2,
            rows: vec![
                TouchRow {
                    always_condition: 1,
                    condition: Some(cond),
                    op: TouchOp::Bit { op: 2, dest: bit_dest },
                    internal_id: 1,
                },
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::Word {
                        src_type: 0,
                        dest: word_dest.clone(),
                        source: TouchWordSource::Constant("42".into()),
                    },
                    internal_id: 2,
                },
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::Word { src_type: 1, dest: word_dest, source: TouchWordSource::Expr(word_src) },
                    internal_id: 3,
                },
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::Script { script_type: 0, source: "LAB3.Flag.write(1);".into() },
                    internal_id: 4,
                },
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::Special(TouchSpecial::ChangePanel(15)),
                    internal_id: 5,
                },
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::Special(TouchSpecial::PlaySound { play_mode: 1, file: "beep.wav".into() }),
                    internal_id: 6,
                },
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::PopupPanel {
                        action: popup_action::OPEN,
                        target: TouchPopupTarget::ByPanelId(10031),
                        position: Some(TouchPopupPosition::Mode(popup_position::CENTERED)),
                    },
                    internal_id: 7,
                },
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::PopupPanel {
                        action: popup_action::OPEN,
                        target: TouchPopupTarget::ByPanelId(10032),
                        position: Some(TouchPopupPosition::AtPosition { x: pos_x, y: pos_y }),
                    },
                    internal_id: 8,
                },
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::PopupPanel {
                        action: popup_action::CLOSE,
                        target: TouchPopupTarget::ByPanelId(u16::MAX),
                        position: None,
                    },
                    internal_id: 9,
                },
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::PopupPanel {
                        action: popup_action::OPEN,
                        target: TouchPopupTarget::ByWindowName {
                            name_or_id: popup_target::BY_WINDOW_NAME,
                            window_name: "ConfirmWin".into(),
                            panel_id_expr: win_expr,
                        },
                        position: Some(TouchPopupPosition::Mode(popup_position::CENTERED)),
                    },
                    internal_id: 10,
                },
            ],
        };

        let bytes = ta.write();
        let parsed = TouchAnimation::parse(&bytes).unwrap();
        assert_eq!(parsed, ta);

        let refs = parsed.panel_refs();
        assert_eq!(
            refs,
            vec![
                TouchPanelRef { kind: "ChangePanel", panel_id: 15, is_popup: false },
                TouchPanelRef { kind: "PopupOpenCentered", panel_id: 10031, is_popup: true },
                TouchPanelRef { kind: "PopupOpen", panel_id: 10032, is_popup: true },
                TouchPanelRef { kind: "PopupClose", panel_id: u32::MAX, is_popup: true },
            ]
        );

        let summaries = parsed.summary_strings();
        assert!(summaries.contains(&"touch=ChangePanel(P15)".to_owned()));
        assert!(summaries.contains(&"touch=PopupOpen(P10031, Centered)".to_owned()));
        assert!(summaries.contains(&"touch=PopupOpen(P10032, AtPosition)".to_owned()));
        assert!(summaries.contains(&"touch=PopupClose(self)".to_owned()));
        assert!(summaries.contains(&"touch=PopupOpen(window=ConfirmWin, Centered)".to_owned()));

        // Remap panel IDs (ChangePanel 15 -> 25, Popup 10031 -> 10051, 10032 -> 10052; self-close untouched).
        let mut remapped = parsed;
        let map = std::collections::BTreeMap::from([(15u32, 25u32), (10031, 10051), (10032, 10052)]);
        assert_eq!(remapped.remap_panel_ids(&map).unwrap(), 3);
        let reparsed = TouchAnimation::parse(&remapped.write()).unwrap();
        assert_eq!(
            reparsed.panel_refs(),
            vec![
                TouchPanelRef { kind: "ChangePanel", panel_id: 25, is_popup: false },
                TouchPanelRef { kind: "PopupOpenCentered", panel_id: 10051, is_popup: true },
                TouchPanelRef { kind: "PopupOpen", panel_id: 10052, is_popup: true },
                TouchPanelRef { kind: "PopupClose", panel_id: u32::MAX, is_popup: true },
            ]
        );
    }

    #[test]
    fn touch_animation_rejects_u16_overflow_on_remap() {
        let mut ta = TouchAnimation {
            version: VERSION,
            extent: Extent::DEFAULT,
            reverse: false,
            touch_buzzer: true,
            output_buzzer: true,
            enable_touch: true,
            f_select_version: 2,
            rows: vec![TouchRow {
                always_condition: 0,
                condition: None,
                op: TouchOp::PopupPanel {
                    action: popup_action::OPEN,
                    target: TouchPopupTarget::ByPanelId(10031),
                    position: Some(TouchPopupPosition::Mode(popup_position::CENTERED)),
                },
                internal_id: 1,
            }],
        };
        let map = std::collections::BTreeMap::from([(10031u32, 70_000u32)]);
        assert!(ta.remap_panel_ids(&map).is_err());
    }
}
