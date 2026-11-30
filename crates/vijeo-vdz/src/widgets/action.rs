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
    fn parts(&self) -> (Vec<&Expr>, Vec<&str>) {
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
