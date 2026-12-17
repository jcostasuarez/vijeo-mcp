//! Vijeo-Designer 6.3 Target Function Keys (`DDTTagDatabase.dll` + `MainDocument.dll`) and
//! Illuminated Switches (`HMIManagers.dll`) decoders and editors.
//!
//! # Verified Binary Layouts
//!
//! ## 1. Target Function Keys (`FunctionKeyManagerStorage/FunctionKeyManagerStream`)
//! Verified against `DDTTagDatabase.dll` (`CFunctionKeyManagerBase::Save/Load/SaveCommon/LoadCommon`,
//! `CFunctionKey::Save/Load/SaveCommon/LoadCommon`) and `MainDocument.dll`
//! (`CFunctionKeyTargetManager::Save` @ `0x61278ee1`, `Load` @ `0x61279184`, `CFunctionKeyTarget::Save/Load`):
//! ```text
//! u16  version            // 2 in Vijeo 6.3
//! u32  flags              // default 4
//! [if version > 1]:
//!   i16  secondary_count
//!   secondary_count × CFunctionKeyTarget
//! i16  primary_count
//! primary_count × CFunctionKeyTarget
//! u32  0x1CED50DA         // END_MARK
//! u8   0x00               // SetSize(pos + 1) trailing zero
//! ```
//! Each `CFunctionKeyTarget`:
//! ```text
//! u16  key_def            // low byte = FunctionKeyNumber, high byte = bit0 Shift | bit1 Ctrl | bit2 Alt
//! i16  state_count        // 0..=3
//! state_count × {
//!   u16  condition        // 0 = WhenTouch, 1 = WhileTouch, 2 = WhenRelease
//!   i16  action_count
//!   action_count × CNativeAction
//! }
//! u32  0x1CED50DA         // END_MARK
//! u8   interlock_enabled
//! [if interlock_enabled != 0]: CExpression
//! BSTR security_group_id  // "" when SecurityEnabled == false
//! u8   hold_delay_enabled
//! [if hold_delay_enabled != 0]: i16 hold_delay
//! ```
//!
//! ## 2. Illuminated Switches (`IlluminatedSwitchStorage/IlluminatedSwitchStream`)
//! Verified against `HMIManagers.dll` (`CIlluminatedSwitch::Save/Load`, `CAlarmSwitch::Save/Load`)
//! and 941/941-byte exact match on corpus targets (`Reimport.vdz`, `Manual_GXU.SwxCF`):
//! ```text
//! u16  version            // 1
//! u32  flags
//! 5 × CAlarmSwitch:
//!   i16  switch_no        // 1..=5
//!   i16  switch_type      // 1 = target/panel switch, 2 = alarm switch
//!   i16  lamp_enabled
//!   i16  lamp_mode        // 1=AlarmGroup, 2=Static, 3=Variable
//!   u32  alarm_group_id
//!   BSTR alarm_group_name
//!   5 × LampState         // (enable: i16, color: u16, blink: u16, dim: i16) — 4 alarm states + 1 static
//!   [if switch_type == 1]: CExpression (lamp variable expression)
//!   2 × LampState         // variable ON state, variable OFF state
//!   i16  switch_enabled
//!   i16  link_to_function_key
//!   u16  fk_and_mods      // low byte = FunctionKeyNumber, high byte = bit0 Shift | bit1 Ctrl | bit2 Alt
//!   u32  change_panel_id
//!   BSTR change_panel_name
//!   u32  alarm_operation  // 40..=55 (HMIManagers.dll enum)
//!   [if switch_type == 2]: CExpression (alarm summary jump expression)
//!   BSTR alarm_summary_name
//! ```

use serde::{Deserialize, Serialize};
use vijeo_core::{VijeoError, VijeoResult};

use crate::swx;
use crate::tagdb::{prop, Prop, TagDb};
use crate::widgets::action::{kind as action_kind, Action, Op};
use crate::widgets::bin::{Reader, Writer};
use crate::widgets::expr::Expr;

use super::{ensure_storage, target_main_component, target_storage_name, Cfb, END_MARK};

pub const FUNCTION_KEY_STREAM_VERSION: u16 = 2;
pub const FUNCTION_KEY_DEFAULT_FLAGS: u32 = 4;
pub const ILLUMINATED_SWITCH_STREAM_VERSION: u16 = 1;
pub const ILLUMINATED_SWITCH_COUNT: usize = 5;

// ============================================================================
// FunctionKey enums & types
// ============================================================================

/// Hardware / keyboard function key identifier (`HMIManagers.dll` / `DDTTagDatabase.dll` `FunctionKeyNumber`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FunctionKeyId {
    Undefined,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    F13,
    F14,
    F15,
    F16,
    F17,
    F19,
    F20,
    F21,
    F22,
    F23,
    F24,
    F25,
    F26,
    System,
    Print,
    Other(u8),
}

impl FunctionKeyId {
    pub fn from_raw(v: u8) -> Self {
        match v {
            0 => Self::Undefined,
            1 => Self::F1,
            2 => Self::F2,
            3 => Self::F3,
            4 => Self::F4,
            5 => Self::F5,
            6 => Self::F6,
            7 => Self::F7,
            8 => Self::F8,
            9 => Self::F9,
            10 => Self::F10,
            11 => Self::F11,
            12 => Self::F12,
            13 => Self::F13,
            14 => Self::F14,
            15 => Self::F15,
            16 => Self::F16,
            17 => Self::F17,
            19 => Self::F19,
            20 => Self::F20,
            21 => Self::F21,
            22 => Self::F22,
            23 => Self::F23,
            24 => Self::F24,
            25 => Self::F25,
            26 => Self::F26,
            201 => Self::System,
            202 => Self::Print,
            other => Self::Other(other),
        }
    }

    pub fn to_raw(self) -> u8 {
        match self {
            Self::Undefined => 0,
            Self::F1 => 1,
            Self::F2 => 2,
            Self::F3 => 3,
            Self::F4 => 4,
            Self::F5 => 5,
            Self::F6 => 6,
            Self::F7 => 7,
            Self::F8 => 8,
            Self::F9 => 9,
            Self::F10 => 10,
            Self::F11 => 11,
            Self::F12 => 12,
            Self::F13 => 13,
            Self::F14 => 14,
            Self::F15 => 15,
            Self::F16 => 16,
            Self::F17 => 17,
            Self::F19 => 19,
            Self::F20 => 20,
            Self::F21 => 21,
            Self::F22 => 22,
            Self::F23 => 23,
            Self::F24 => 24,
            Self::F25 => 25,
            Self::F26 => 26,
            Self::System => 201,
            Self::Print => 202,
            Self::Other(v) => v,
        }
    }

    /// Parses human-readable key names like `"F1"`, `"F12"`, `"System"`, `"Print"`, `"Undefined"`.
    pub fn parse(s: &str) -> Option<Self> {
        let t = s.trim();
        if t.eq_ignore_ascii_case("undefined") || t.eq_ignore_ascii_case("none") {
            return Some(Self::Undefined);
        }
        if t.eq_ignore_ascii_case("system") {
            return Some(Self::System);
        }
        if t.eq_ignore_ascii_case("print") {
            return Some(Self::Print);
        }
        if let Some(rest) = t.strip_prefix('F').or_else(|| t.strip_prefix('f')) {
            if let Ok(n) = rest.parse::<u8>() {
                if (1..=17).contains(&n) || (19..=26).contains(&n) {
                    return Some(Self::from_raw(n));
                }
            }
        }
        if let Ok(n) = t.parse::<u8>() {
            return Some(Self::from_raw(n));
        }
        None
    }
}

/// Combination modifier keys packed into the high byte of `key_def` (`CFunctionKey`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FunctionKeyModifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

impl FunctionKeyModifiers {
    pub fn from_high_byte(b: u8) -> Self {
        Self {
            shift: (b & 0x01) != 0,
            ctrl: (b & 0x02) != 0,
            alt: (b & 0x04) != 0,
        }
    }

    pub fn to_high_byte(self) -> u8 {
        (u8::from(self.shift)) | (u8::from(self.ctrl) << 1) | (u8::from(self.alt) << 2)
    }
}

fn pack_key_def(key: FunctionKeyId, mods: FunctionKeyModifiers) -> u16 {
    u16::from(key.to_raw()) | (u16::from(mods.to_high_byte()) << 8)
}

fn unpack_key_def(key_def: u16) -> (FunctionKeyId, FunctionKeyModifiers) {
    (
        FunctionKeyId::from_raw((key_def & 0xFF) as u8),
        FunctionKeyModifiers::from_high_byte(((key_def >> 8) & 0xFF) as u8),
    )
}

/// Trigger condition for a function key action list (`DDTTagDatabase.dll` `g_operationConditionMap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FunctionKeyOperationCondition {
    WhenTouch = 0,
    WhileTouch = 1,
    WhenRelease = 2,
}

impl FunctionKeyOperationCondition {
    pub fn from_raw(v: u16) -> Option<Self> {
        match v {
            0 => Some(Self::WhenTouch),
            1 => Some(Self::WhileTouch),
            2 => Some(Self::WhenRelease),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u16 {
        self as u16
    }
}

/// Lossless raw representation of one condition's action list inside a `CFunctionKey`.
#[derive(Debug, Clone, PartialEq)]
pub struct FunctionKeyStateRaw {
    pub condition_raw: u16,
    pub actions: Vec<Action>,
}

/// Lossless raw representation of one `CFunctionKeyTarget` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct FunctionKeyRaw {
    pub key_def: u16,
    pub states: Vec<FunctionKeyStateRaw>,
    pub interlock_enabled: bool,
    pub interlock_expr: Option<Expr>,
    pub security_group_id: String,
    pub hold_delay_enabled: bool,
    pub hold_delay: Option<i16>,
}

/// Lossless raw representation of `FunctionKeyManagerStorage/FunctionKeyManagerStream`.
#[derive(Debug, Clone, PartialEq)]
pub struct FunctionKeyStreamRaw {
    pub version: u16,
    pub flags: u32,
    pub secondary_keys: Vec<FunctionKeyRaw>,
    pub primary_keys: Vec<FunctionKeyRaw>,
}

impl Default for FunctionKeyStreamRaw {
    fn default() -> Self {
        Self {
            version: FUNCTION_KEY_STREAM_VERSION,
            flags: FUNCTION_KEY_DEFAULT_FLAGS,
            secondary_keys: Vec::new(),
            primary_keys: Vec::new(),
        }
    }
}

/// Serializable summary of one `CNativeAction` attached to a function key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FunctionKeyActionSpec {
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
    Script { source: String, compiled: Option<String> },
    Other { kind: u32, exprs: Vec<String>, strings: Vec<String> },
}

fn summarize_expr(e: &Expr) -> String {
    if !e.lists[0].trim().is_empty() {
        e.lists[0].trim().to_owned()
    } else if !e.raw.is_empty() {
        e.raw.clone()
    } else {
        e.compiled.clone()
    }
}

fn summarize_action(a: &Action) -> FunctionKeyActionSpec {
    match &a.op {
        Op::BitSet(e) => FunctionKeyActionSpec::BitSet { variable: summarize_expr(e) },
        Op::BitReset(e) => FunctionKeyActionSpec::BitReset { variable: summarize_expr(e) },
        Op::BitToggle(e) => FunctionKeyActionSpec::BitToggle { variable: summarize_expr(e) },
        Op::BitMomentaryOn(e) => FunctionKeyActionSpec::BitMomentaryOn { variable: summarize_expr(e) },
        Op::BitMomentaryOff(e) => FunctionKeyActionSpec::BitMomentaryOff { variable: summarize_expr(e) },
        Op::WordSet { dest, value } => FunctionKeyActionSpec::WordSet {
            variable: summarize_expr(dest),
            value: summarize_expr(value),
        },
        Op::WordAdd { dest, value } => FunctionKeyActionSpec::WordAdd {
            variable: summarize_expr(dest),
            value: summarize_expr(value),
        },
        Op::WordSubtract { dest, value } => FunctionKeyActionSpec::WordSubtract {
            variable: summarize_expr(dest),
            value: summarize_expr(value),
        },
        Op::ChangePanel(p) => FunctionKeyActionSpec::ChangePanel { panel_id: p.clone() },
        Op::PreviousPanel => FunctionKeyActionSpec::PreviousPanel,
        Op::PopupOpenCentered(p) => FunctionKeyActionSpec::PopupOpenCentered { panel_id: p.clone() },
        Op::PopupClose(p) => FunctionKeyActionSpec::PopupClose { panel_id: p.clone() },
        Op::Script { source, compiled } => FunctionKeyActionSpec::Script {
            source: source.clone(),
            compiled: if compiled.is_empty() { None } else { Some(compiled.clone()) },
        },
        Op::Other { kind, exprs, strings } if *kind == action_kind::CONFIGURATION && exprs.is_empty() && strings.is_empty() => {
            FunctionKeyActionSpec::Configuration
        }
        Op::Other { kind, exprs, strings } => FunctionKeyActionSpec::Other {
            kind: *kind,
            exprs: exprs.iter().map(summarize_expr).collect(),
            strings: strings.clone(),
        },
        Op::PopupOpen { x, y, target } => FunctionKeyActionSpec::Other {
            kind: action_kind::POPUP_OPEN,
            exprs: vec![summarize_expr(x), summarize_expr(y)],
            strings: vec![target.clone()],
        },
        Op::Decision { cond, .. } => FunctionKeyActionSpec::Other {
            kind: action_kind::DECISION,
            exprs: vec![summarize_expr(cond)],
            strings: Vec::new(),
        },
    }
}

/// Canonical operation conditions required in every `CFunctionKey` (`DDTTagDatabase.dll`
/// `CFunctionKey::LoadXML` always populates all 3, and `BuildJava.dll` `FUN_609267f0` looks up
/// states 0, 1, and 2 unconditionally without checking `CMap::Lookup`'s return value).
const CANONICAL_FK_CONDITIONS: [u16; 3] = [0, 1, 2];

fn load_target_tag_db(cfb: &mut Cfb, target_index: usize) -> Option<TagDb> {
    let t_bytes = swx::stream(cfb, "/Services/TagDatabase")?;
    let ns_bytes = swx::stream(cfb, "/Services/NameServer")?;
    let mut db = TagDb::parse(t_bytes, ns_bytes).ok()?;
    db.select(target_index).ok()?;
    Some(db)
}

/// Resolves a variable path (`Folder.Var`, simple variable, or struct member `Inst.Member`)
/// against `TagDb` into `(canonical_name, oid_link, is_float)`.
fn resolve_var_in_db(db: &TagDb, name: &str) -> Option<(String, String, bool)> {
    let want = name.trim();
    if want.is_empty() {
        return None;
    }
    let find_any = |q: &str| db.find_var(q).or_else(|| db.vars.iter().find(|v| v.name.eq_ignore_ascii_case(q)));
    if let Some(v) = find_any(want) {
        let parent = v.props.iter().find(|p| p.id == prop::PARENT).and_then(Prop::int).unwrap_or(0);
        let leaf = v.name.rsplit('.').next().unwrap_or(&v.name);
        let mut parts: Vec<String> =
            db.ancestors(parent).into_iter().map(|(fid, fnm)| format!("{{F,2:1.{fid},{fnm}}}")).collect();
        parts.push(format!("{{T,2:1.{},{leaf}}}", v.id));
        let dtype = db.data_type_name(v.props.iter().find(|p| p.id == prop::TYPE).and_then(Prop::int));
        let is_float = matches!(dtype.to_ascii_uppercase().as_str(), "REAL" | "FLOAT");
        return Some((v.name.clone(), parts.join("."), is_float));
    }
    if let Some((inst, member)) = want.rsplit_once('.') {
        if let Some(v) = find_any(inst) {
            let parent = v.props.iter().find(|p| p.id == prop::PARENT).and_then(Prop::int).unwrap_or(0);
            let leaf = v.name.rsplit('.').next().unwrap_or(&v.name);
            let code = v.props.iter().find(|p| p.id == prop::TYPE).and_then(Prop::int);
            if let Some(ty) = code.and_then(|c| db.data_type(c)) {
                if let Some((m_idx, m_name, m_type)) = ty.members.iter().find(|m| m.1.eq_ignore_ascii_case(member)) {
                    let mut parts: Vec<String> =
                        db.ancestors(parent).into_iter().map(|(fid, fnm)| format!("{{F,2:1.{fid},{fnm}}}")).collect();
                    parts.push(format!("{{T,2:1.{},{leaf}}}", v.id));
                    parts.push(format!("{{T,3:1.{}.{m_idx},{m_name}}}", v.id));
                    let is_float =
                        matches!(db.data_type_name(Some(*m_type)).to_ascii_uppercase().as_str(), "REAL" | "FLOAT");
                    return Some((format!("{}.{m_name}", v.name), parts.join("."), is_float));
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
                    let mut parts: Vec<String> =
                        db.ancestors(parent).into_iter().map(|(fid, fnm)| format!("{{F,2:1.{fid},{fnm}}}")).collect();
                    parts.push(format!("{{T,2:1.{},{leaf}}}", v.id));
                    parts.push(format!("{{T,3:1.{}.{},{en}}}", v.id, e.index));
                    let dtype = db.data_type_name(e.props.iter().find(|p| p.id == prop::TYPE).and_then(Prop::int));
                    let is_float = matches!(dtype.to_ascii_uppercase().as_str(), "REAL" | "FLOAT");
                    return Some((format!("{}.{en}", v.name), parts.join("."), is_float));
                }
            }
        }
    }
    None
}

/// Best-effort rewrite of `{F,2:2.0,…}.{T,2:2.0,…}` placeholders in `e.raw` with real `TagDb` OIDs.
/// Variables not present in `TagDb` are left untouched so offline authoring before tag creation still works.
fn resolve_expr_oids_best_effort(e: &mut Expr, db: &TagDb) {
    let raw = &e.raw;
    if raw.is_empty() || (!raw.contains("{F,") && !raw.contains("{T,")) {
        return;
    }
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{'
            && i + 5 < bytes.len()
            && (bytes[i + 1] == b'F' || bytes[i + 1] == b'T')
            && bytes[i + 2] == b','
        {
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
                if let Some((_, resolved, _)) = resolve_var_in_db(db, &full_path) {
                    out.push_str(&resolved);
                } else {
                    out.push_str(&raw[chain_start..pos]);
                }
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
    e.raw = out;
}

/// Ensures `states` contains all 3 canonical Vijeo conditions (`0=WhenTouch`, `1=WhileTouch`, `2=WhenRelease`).
fn normalize_function_key_states(states: &mut Vec<FunctionKeyStateRaw>) {
    let mut extras = Vec::new();
    let mut canonical = [
        FunctionKeyStateRaw { condition_raw: CANONICAL_FK_CONDITIONS[0], actions: Vec::new() },
        FunctionKeyStateRaw { condition_raw: CANONICAL_FK_CONDITIONS[1], actions: Vec::new() },
        FunctionKeyStateRaw { condition_raw: CANONICAL_FK_CONDITIONS[2], actions: Vec::new() },
    ];
    for st in states.drain(..) {
        match st.condition_raw {
            0 => canonical[0].actions.extend(st.actions),
            1 => canonical[1].actions.extend(st.actions),
            2 => canonical[2].actions.extend(st.actions),
            _ => extras.push(st),
        }
    }
    states.extend(canonical);
    states.extend(extras);
}

fn build_bit_dest_expr(variable: &str, tag_db: Option<&TagDb>) -> Expr {
    let trimmed = variable.trim();
    if let Some(db) = tag_db {
        if let Some((canon, link, _)) = resolve_var_in_db(db, trimmed) {
            let mut e = Expr::bit_dest(&canon);
            e.raw = link;
            return e;
        }
    }
    Expr::bit_dest(trimmed)
}

fn build_word_dest_expr(variable: &str, tag_db: Option<&TagDb>) -> (Expr, bool) {
    let trimmed = variable.trim();
    if let Some(db) = tag_db {
        if let Some((canon, link, is_float)) = resolve_var_in_db(db, trimmed) {
            let mut e = Expr::word_dest(&canon);
            if is_float {
                e.l30 = 8;
            }
            e.raw = link;
            return (e, is_float);
        }
    }
    (Expr::word_dest(trimmed), false)
}

fn build_word_value_expr(value: &str, dest_compiled: &str, is_float: bool, tag_db: Option<&TagDb>) -> Expr {
    let trimmed = value.trim();
    if trimmed.parse::<i64>().is_ok() || trimmed.parse::<f64>().is_ok() {
        let mut e = Expr::constant(trimmed, dest_compiled);
        if is_float {
            e.l24 = 0x80;
            e.l30 = 0x80;
        }
        e
    } else if let Some(db) = tag_db {
        if let Some((canon, link, val_is_float)) = resolve_var_in_db(db, trimmed) {
            let mut e = if val_is_float || is_float {
                Expr::float_value(&canon)
            } else {
                Expr::int_value(&canon)
            };
            e.raw = link;
            e
        } else {
            Expr::int_value(trimmed)
        }
    } else {
        Expr::int_value(trimmed)
    }
}

fn compile_action_spec(
    spec: &FunctionKeyActionSpec,
    internal_id: u32,
    tag_db: Option<&TagDb>,
) -> VijeoResult<Action> {
    let op = match spec {
        FunctionKeyActionSpec::BitSet { variable } => Op::BitSet(build_bit_dest_expr(variable, tag_db)),
        FunctionKeyActionSpec::BitReset { variable } => Op::BitReset(build_bit_dest_expr(variable, tag_db)),
        FunctionKeyActionSpec::BitToggle { variable } => Op::BitToggle(build_bit_dest_expr(variable, tag_db)),
        FunctionKeyActionSpec::BitMomentaryOn { variable } => {
            Op::BitMomentaryOn(build_bit_dest_expr(variable, tag_db))
        }
        FunctionKeyActionSpec::BitMomentaryOff { variable } => {
            Op::BitMomentaryOff(build_bit_dest_expr(variable, tag_db))
        }
        FunctionKeyActionSpec::WordSet { variable, value } => {
            let (dest, is_float) = build_word_dest_expr(variable, tag_db);
            let val = build_word_value_expr(value, &dest.compiled, is_float, tag_db);
            Op::WordSet { dest, value: val }
        }
        FunctionKeyActionSpec::WordAdd { variable, value } => {
            let (dest, is_float) = build_word_dest_expr(variable, tag_db);
            let val = build_word_value_expr(value, &dest.compiled, is_float, tag_db);
            Op::WordAdd { dest, value: val }
        }
        FunctionKeyActionSpec::WordSubtract { variable, value } => {
            let (dest, is_float) = build_word_dest_expr(variable, tag_db);
            let val = build_word_value_expr(value, &dest.compiled, is_float, tag_db);
            Op::WordSubtract { dest, value: val }
        }
        FunctionKeyActionSpec::ChangePanel { panel_id } => Op::ChangePanel(panel_id.trim().to_owned()),
        FunctionKeyActionSpec::PreviousPanel => Op::PreviousPanel,
        FunctionKeyActionSpec::PopupOpenCentered { panel_id } => Op::PopupOpenCentered(panel_id.trim().to_owned()),
        FunctionKeyActionSpec::PopupClose { panel_id } => Op::PopupClose(panel_id.trim().to_owned()),
        FunctionKeyActionSpec::Configuration => Op::Other {
            kind: action_kind::CONFIGURATION,
            exprs: Vec::new(),
            strings: Vec::new(),
        },
        FunctionKeyActionSpec::Script { source, compiled } => {
            let linked_source = match tag_db {
                Some(db) => crate::actions::resolve_script_source_oids_pub(source, db),
                None => source.clone(),
            };
            Op::Script {
                source: linked_source,
                compiled: compiled.clone().unwrap_or_else(|| source.clone()),
            }
        }
        FunctionKeyActionSpec::Other { kind, exprs, strings } => {
            let mut parsed = Vec::with_capacity(exprs.len());
            for e in exprs {
                let mut expr = Expr::parse_cond(e)
                    .map_err(|err| VijeoError::invalid("action.exprs", format!("invalid expression '{e}': {err}")))?;
                if let Some(db) = tag_db {
                    resolve_expr_oids_best_effort(&mut expr, db);
                }
                parsed.push(expr);
            }
            Op::Other { kind: *kind, exprs: parsed, strings: strings.clone() }
        }
    };
    Ok(Action::new(op, internal_id))
}

/// Serializable action list for one operation condition (`WhenTouch`, `WhileTouch`, `WhenRelease`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionKeyActionList {
    pub condition_raw: u16,
    pub condition: Option<FunctionKeyOperationCondition>,
    pub actions: Vec<FunctionKeyActionSpec>,
}

/// Serializable target function key definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionKeyEntry {
    pub key: FunctionKeyId,
    pub key_raw: u8,
    pub modifiers: FunctionKeyModifiers,
    pub is_secondary: bool,
    pub states: Vec<FunctionKeyActionList>,
    pub interlock_enabled: bool,
    pub interlock_expr: Option<String>,
    pub security_enabled: bool,
    pub security_group_id: String,
    pub hold_delay_enabled: bool,
    pub hold_delay: Option<i16>,
}

impl FunctionKeyEntry {
    fn from_raw(raw: &FunctionKeyRaw, is_secondary: bool) -> Self {
        let (key, modifiers) = unpack_key_def(raw.key_def);
        let states = raw
            .states
            .iter()
            .filter(|s| !s.actions.is_empty())
            .map(|s| FunctionKeyActionList {
                condition_raw: s.condition_raw,
                condition: FunctionKeyOperationCondition::from_raw(s.condition_raw),
                actions: s.actions.iter().map(summarize_action).collect(),
            })
            .collect();
        Self {
            key,
            key_raw: key.to_raw(),
            modifiers,
            is_secondary,
            states,
            interlock_enabled: raw.interlock_enabled,
            interlock_expr: raw.interlock_expr.as_ref().map(summarize_expr),
            security_enabled: !raw.security_group_id.is_empty(),
            security_group_id: raw.security_group_id.clone(),
            hold_delay_enabled: raw.hold_delay_enabled,
            hold_delay: raw.hold_delay,
        }
    }
}

/// Report returned by [`list_function_keys`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionKeysReport {
    pub target_index: usize,
    pub target_storage: String,
    pub component_path: String,
    pub stream_present: bool,
    pub version: u16,
    pub flags: u32,
    pub keys: Vec<FunctionKeyEntry>,
}

/// Edit specification for [`edit_function_key`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionKeyEdit {
    pub key: FunctionKeyId,
    #[serde(default)]
    pub modifiers: FunctionKeyModifiers,
    /// When true, removes the matching key definition instead of upserting it.
    #[serde(default)]
    pub remove: bool,
    /// Replaces action lists when `Some`. Each entry maps an operation condition to its actions.
    pub states: Option<Vec<FunctionKeyActionList>>,
    /// Enables or disables interlock.
    pub interlock_enabled: Option<bool>,
    /// Condition expression for interlock (e.g. `"HMI.Permissive"` or `"!HMI.Lock"`).
    pub interlock_expr: Option<String>,
    /// Sets security group ID (`""` disables security on this key).
    pub security_group_id: Option<String>,
    /// Enables or disables hold delay.
    pub hold_delay_enabled: Option<bool>,
    /// Hold delay duration in seconds (written when `hold_delay_enabled == true`).
    pub hold_delay: Option<i16>,
}

// ============================================================================
// FunctionKey stream binary parser & serializer
// ============================================================================

fn parse_function_key_raw(r: &mut Reader) -> Result<FunctionKeyRaw, String> {
    let key_def = r.u16()?;
    let state_count = r.i16()?;
    if !(0..=16).contains(&state_count) {
        return Err(format!("CFunctionKey: invalid state_count {state_count}"));
    }
    let mut states = Vec::with_capacity(state_count as usize);
    for _ in 0..state_count {
        let condition_raw = r.u16()?;
        let action_count = r.i16()?;
        if !(0..=1024).contains(&action_count) {
            return Err(format!("CFunctionKey: invalid action_count {action_count}"));
        }
        let mut actions = Vec::with_capacity(action_count as usize);
        for _ in 0..action_count {
            actions.push(Action::parse(r)?);
        }
        states.push(FunctionKeyStateRaw { condition_raw, actions });
    }
    r.expect_u32(END_MARK, "CFunctionKey")?;
    let interlock_enabled = r.u8()? != 0;
    let interlock_expr = if interlock_enabled { Some(Expr::parse(r)?) } else { None };
    let security_group_id = r.bstr()?;
    let hold_delay_enabled = r.u8()? != 0;
    let hold_delay = if hold_delay_enabled { Some(r.i16()?) } else { None };
    Ok(FunctionKeyRaw {
        key_def,
        states,
        interlock_enabled,
        interlock_expr,
        security_group_id,
        hold_delay_enabled,
        hold_delay,
    })
}

fn write_function_key_raw(w: &mut Writer, key: &FunctionKeyRaw) {
    w.u16(key.key_def);
    w.i16(key.states.len() as i16);
    for st in &key.states {
        w.u16(st.condition_raw);
        w.i16(st.actions.len() as i16);
        for act in &st.actions {
            act.write(w);
        }
    }
    w.u32(END_MARK);
    let il_on = key.interlock_enabled && key.interlock_expr.is_some();
    w.u8(u8::from(il_on));
    if il_on {
        if let Some(ref expr) = key.interlock_expr {
            expr.write(w);
        }
    }
    w.bstr(&key.security_group_id);
    w.u8(u8::from(key.hold_delay_enabled));
    if key.hold_delay_enabled {
        w.i16(key.hold_delay.unwrap_or(1));
    }
}

/// Parses `FunctionKeyManagerStorage/FunctionKeyManagerStream`.
pub fn parse_function_key_stream(bytes: &[u8]) -> Result<FunctionKeyStreamRaw, String> {
    let mut r = Reader::new(bytes);
    let version = r.u16()?;
    let flags = r.u32()?;
    let mut secondary_keys = Vec::new();
    if version > 1 {
        let sec_count = r.i16()?;
        if !(0..=512).contains(&sec_count) {
            return Err(format!("FunctionKeyManagerStream: invalid secondary_count {sec_count}"));
        }
        secondary_keys.reserve(sec_count as usize);
        for _ in 0..sec_count {
            secondary_keys.push(parse_function_key_raw(&mut r)?);
        }
    }
    let pri_count = r.i16()?;
    if !(0..=512).contains(&pri_count) {
        return Err(format!("FunctionKeyManagerStream: invalid primary_count {pri_count}"));
    }
    let mut primary_keys = Vec::with_capacity(pri_count as usize);
    for _ in 0..pri_count {
        primary_keys.push(parse_function_key_raw(&mut r)?);
    }
    r.expect_u32(END_MARK, "FunctionKeyManagerStream")?;
    Ok(FunctionKeyStreamRaw { version, flags, secondary_keys, primary_keys })
}

/// Serializes `FunctionKeyManagerStorage/FunctionKeyManagerStream` matching `MainDocument.dll` `0x61278ee1`.
pub fn serialize_function_key_stream(raw: &FunctionKeyStreamRaw) -> Vec<u8> {
    let mut w = Writer::new();
    w.u16(raw.version);
    w.u32(raw.flags);
    if raw.version > 1 {
        w.i16(raw.secondary_keys.len() as i16);
        for key in &raw.secondary_keys {
            write_function_key_raw(&mut w, key);
        }
    }
    w.i16(raw.primary_keys.len() as i16);
    for key in &raw.primary_keys {
        write_function_key_raw(&mut w, key);
    }
    w.u32(END_MARK);
    w.u8(0);
    w.o
}

/// Lists all target-level function keys configured in `FunctionKeyManagerStorage/FunctionKeyManagerStream`.
pub fn list_function_keys(cfb: &mut Cfb, target_index: usize) -> VijeoResult<FunctionKeysReport> {
    let target_storage = target_storage_name(cfb, target_index)?;
    let component_path = target_main_component(cfb, target_index)?;
    let stream_path = format!("{component_path}/FunctionKeyManagerStorage/FunctionKeyManagerStream");

    let Some(bytes) = swx::stream(cfb, &stream_path) else {
        return Ok(FunctionKeysReport {
            target_index,
            target_storage,
            component_path,
            stream_present: false,
            version: FUNCTION_KEY_STREAM_VERSION,
            flags: FUNCTION_KEY_DEFAULT_FLAGS,
            keys: Vec::new(),
        });
    };

    let raw = parse_function_key_stream(&bytes)
        .map_err(|e| VijeoError::Internal(format!("failed to parse {stream_path}: {e}")))?;

    let mut keys = Vec::with_capacity(raw.primary_keys.len() + raw.secondary_keys.len());
    for k in &raw.primary_keys {
        keys.push(FunctionKeyEntry::from_raw(k, false));
    }
    for k in &raw.secondary_keys {
        keys.push(FunctionKeyEntry::from_raw(k, true));
    }

    Ok(FunctionKeysReport {
        target_index,
        target_storage,
        component_path,
        stream_present: true,
        version: raw.version,
        flags: raw.flags,
        keys,
    })
}

/// Creates, updates, or removes a target function key in `FunctionKeyManagerStorage/FunctionKeyManagerStream`.
/// Returns the resulting [`FunctionKeyEntry`] (or the removed entry when `edit.remove == true`).
pub fn edit_function_key(
    cfb: &mut Cfb,
    target_index: usize,
    edit: &FunctionKeyEdit,
) -> VijeoResult<FunctionKeyEntry> {
    if edit.key == FunctionKeyId::Undefined {
        return Err(VijeoError::invalid("key", "function key must not be Undefined"));
    }

    let component_path = target_main_component(cfb, target_index)?;
    let storage_path = format!("{component_path}/FunctionKeyManagerStorage");
    let stream_path = format!("{storage_path}/FunctionKeyManagerStream");

    let mut raw = match swx::stream(cfb, &stream_path) {
        Some(bytes) => parse_function_key_stream(&bytes)
            .map_err(|e| VijeoError::Internal(format!("failed to parse {stream_path}: {e}")))?,
        None => FunctionKeyStreamRaw::default(),
    };

    let target_def = pack_key_def(edit.key, edit.modifiers);

    if edit.remove {
        let pos = raw
            .primary_keys
            .iter()
            .position(|k| k.key_def == target_def)
            .ok_or_else(|| {
                VijeoError::invalid("key", format!("function key {:?} ({:?}) not found", edit.key, edit.modifiers))
            })?;
        let removed = raw.primary_keys.remove(pos);
        ensure_storage(cfb, &storage_path)?;
        swx::write_stream(cfb, &stream_path, &serialize_function_key_stream(&raw))?;
        return Ok(FunctionKeyEntry::from_raw(&removed, false));
    }

    let tag_db = load_target_tag_db(cfb, target_index);

    let entry = if let Some(existing) = raw.primary_keys.iter_mut().find(|k| k.key_def == target_def) {
        existing
    } else {
        raw.primary_keys.push(FunctionKeyRaw {
            key_def: target_def,
            states: Vec::new(),
            interlock_enabled: false,
            interlock_expr: None,
            security_group_id: String::new(),
            hold_delay_enabled: false,
            hold_delay: None,
        });
        raw.primary_keys.last_mut().unwrap()
    };

    if let Some(ref states_in) = edit.states {
        let mut compiled_states = Vec::with_capacity(states_in.len().max(CANONICAL_FK_CONDITIONS.len()));
        for st in states_in {
            let cond_raw = st.condition.map(FunctionKeyOperationCondition::to_raw).unwrap_or(st.condition_raw);
            let mut actions = Vec::with_capacity(st.actions.len());
            for (idx, spec) in st.actions.iter().enumerate() {
                actions.push(compile_action_spec(spec, (idx + 1) as u32, tag_db.as_ref())?);
            }
            let mut conflict = None;
            crate::validator::java::check_actions(&actions, &format!("Key {target_def} state {cond_raw}"), &|name| tag_db.as_ref().and_then(|db| crate::validator::writes::resolver(db)(name)), &mut |severity, code, msg| {
                if severity == crate::validator::catalog::Severity::Error {
                    conflict.get_or_insert_with(|| format!("[MCP] Error {code}: {msg}"));
                }
            });
            if let Some(message) = conflict {
                return Err(VijeoError::invalid("states", message));
            }
            compiled_states.push(FunctionKeyStateRaw { condition_raw: cond_raw, actions });
        }
        entry.states = compiled_states;
    }
    normalize_function_key_states(&mut entry.states);

    if let Some(ref il_expr_str) = edit.interlock_expr {
        let trimmed = il_expr_str.trim();
        if trimmed.is_empty() {
            entry.interlock_expr = None;
            entry.interlock_enabled = false;
        } else {
            let mut expr = Expr::parse_cond(trimmed)
                .map_err(|e| VijeoError::invalid("interlock_expr", format!("invalid expression '{trimmed}': {e}")))?;
            if let Some(ref db) = tag_db {
                resolve_expr_oids_best_effort(&mut expr, db);
            }
            entry.interlock_expr = Some(expr);
            if edit.interlock_enabled.is_none() {
                entry.interlock_enabled = true;
            }
        }
    }
    if let Some(il_en) = edit.interlock_enabled {
        if il_en && entry.interlock_expr.is_none() {
            return Err(VijeoError::invalid(
                "interlock_expr",
                "interlock_expr is required when enabling interlock",
            ));
        }
        entry.interlock_enabled = il_en;
        if !il_en {
            entry.interlock_expr = None;
        }
    }

    if let Some(ref sec) = edit.security_group_id {
        entry.security_group_id = sec.trim().to_owned();
    }

    if let Some(hd) = edit.hold_delay {
        if hd <= 0 {
            return Err(VijeoError::invalid("hold_delay", "hold_delay must be positive"));
        }
        entry.hold_delay = Some(hd);
        if edit.hold_delay_enabled.is_none() {
            entry.hold_delay_enabled = true;
        }
    }
    if let Some(hd_en) = edit.hold_delay_enabled {
        entry.hold_delay_enabled = hd_en;
        if hd_en && entry.hold_delay.is_none() {
            entry.hold_delay = Some(1);
        }
        if !hd_en {
            entry.hold_delay = None;
        }
    }

    let result = FunctionKeyEntry::from_raw(entry, false);
    for k in &mut raw.primary_keys {
        normalize_function_key_states(&mut k.states);
    }
    ensure_storage(cfb, &storage_path)?;
    swx::write_stream(cfb, &stream_path, &serialize_function_key_stream(&raw))?;
    Ok(result)
}

// ============================================================================
// Illuminated Switch enums & types (`HMIManagers.dll`)
// ============================================================================

/// Illuminated switch lamp control mode (`HMIManagers.dll`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LampMode {
    AlarmGroup = 1,
    Static = 2,
    Variable = 3,
}

impl LampMode {
    pub fn from_raw(v: i16) -> Option<Self> {
        match v {
            1 => Some(Self::AlarmGroup),
            2 => Some(Self::Static),
            3 => Some(Self::Variable),
            _ => None,
        }
    }

    pub fn to_raw(self) -> i16 {
        self as i16
    }
}

/// Illuminated switch LED color (`HMIManagers.dll`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LampColor {
    Red = 0,
    Yellow = 1,
    Green = 2,
    Blue = 3,
    Orange = 4,
    White = 5,
    Off = 6,
}

impl LampColor {
    pub fn from_raw(v: u16) -> Option<Self> {
        match v {
            0 => Some(Self::Red),
            1 => Some(Self::Yellow),
            2 => Some(Self::Green),
            3 => Some(Self::Blue),
            4 => Some(Self::Orange),
            5 => Some(Self::White),
            6 => Some(Self::Off),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u16 {
        self as u16
    }
}

/// Illuminated switch LED blink rate (`HMIManagers.dll`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LampBlink {
    None = 0,
    Fast = 1,
    Mid = 2,
    Slow = 3,
}

impl LampBlink {
    pub fn from_raw(v: u16) -> Option<Self> {
        match v {
            0 => Some(Self::None),
            1 => Some(Self::Fast),
            2 => Some(Self::Mid),
            3 => Some(Self::Slow),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u16 {
        self as u16
    }
}

/// Alarm operation bound to an illuminated switch (`HMIManagers.dll`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlarmSwitchOperation {
    AlarmCursorOn = 40,
    AlarmCursorOff = 41,
    AlarmCursorUp = 42,
    AlarmCursorDown = 43,
    AlarmPageUp = 44,
    AlarmPageDown = 45,
    AlarmJump = 46,
    AlarmMoveTop = 47,
    AlarmMoveBottom = 48,
    AlarmShowAction = 49,
    AlarmAck = 50,
    AlarmClear = 51,
    AlarmAckAll = 52,
    AlarmClearAll = 53,
    AlarmDelete = 54,
    AlarmDeleteAll = 55,
}

impl AlarmSwitchOperation {
    pub fn from_raw(v: u32) -> Option<Self> {
        match v {
            40 => Some(Self::AlarmCursorOn),
            41 => Some(Self::AlarmCursorOff),
            42 => Some(Self::AlarmCursorUp),
            43 => Some(Self::AlarmCursorDown),
            44 => Some(Self::AlarmPageUp),
            45 => Some(Self::AlarmPageDown),
            46 => Some(Self::AlarmJump),
            47 => Some(Self::AlarmMoveTop),
            48 => Some(Self::AlarmMoveBottom),
            49 => Some(Self::AlarmShowAction),
            50 => Some(Self::AlarmAck),
            51 => Some(Self::AlarmClear),
            52 => Some(Self::AlarmAckAll),
            53 => Some(Self::AlarmClearAll),
            54 => Some(Self::AlarmDelete),
            55 => Some(Self::AlarmDeleteAll),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u32 {
        self as u32
    }
}

/// 8-byte LED state block inside `CAlarmSwitch` (`enable: i16, color: u16, blink: u16, dim: i16`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IlluminatedSwitchLampState {
    pub enabled: bool,
    pub color_raw: u16,
    pub color: Option<LampColor>,
    pub blink_raw: u16,
    pub blink: Option<LampBlink>,
    pub dim: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RawLampState {
    enable_raw: i16,
    color_raw: u16,
    blink_raw: u16,
    dim_raw: i16,
}

impl RawLampState {
    fn parse(r: &mut Reader) -> Result<Self, String> {
        Ok(Self {
            enable_raw: r.i16()?,
            color_raw: r.u16()?,
            blink_raw: r.u16()?,
            dim_raw: r.i16()?,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.i16(self.enable_raw);
        w.u16(self.color_raw);
        w.u16(self.blink_raw);
        w.i16(self.dim_raw);
    }

    fn to_public(self) -> IlluminatedSwitchLampState {
        IlluminatedSwitchLampState {
            enabled: self.enable_raw != 0,
            color_raw: self.color_raw,
            color: LampColor::from_raw(self.color_raw),
            blink_raw: self.blink_raw,
            blink: LampBlink::from_raw(self.blink_raw),
            dim: self.dim_raw != 0,
        }
    }

    fn from_public(st: IlluminatedSwitchLampState) -> Self {
        Self {
            enable_raw: i16::from(st.enabled),
            color_raw: st.color.map(LampColor::to_raw).unwrap_or(st.color_raw),
            blink_raw: st.blink.map(LampBlink::to_raw).unwrap_or(st.blink_raw),
            dim_raw: i16::from(st.dim),
        }
    }
}

/// Lossless raw representation of one `CAlarmSwitch` entry inside `IlluminatedSwitchStream`.
#[derive(Debug, Clone, PartialEq)]
pub struct IlluminatedSwitchRaw {
    pub switch_no: i16,
    pub switch_type: i16,
    pub lamp_enabled: i16,
    pub lamp_mode: i16,
    pub alarm_group_id: u32,
    pub alarm_group_name: String,
    /// `[0..4]` = alarm states, `[4]` = static lamp state.
    alarm_and_static_states: [RawLampState; 5],
    /// Present when `switch_type == 1`.
    pub lamp_expr: Option<Expr>,
    /// `[0]` = variable ON state, `[1]` = variable OFF state.
    variable_states: [RawLampState; 2],
    pub switch_enabled: i16,
    pub link_to_function_key: i16,
    pub fk_and_mods: u16,
    pub change_panel_id: u32,
    pub change_panel_name: String,
    pub alarm_operation: u32,
    /// Present when `switch_type == 2`.
    pub alarm_summary_jump_expr: Option<Expr>,
    pub alarm_summary_name: String,
}

/// Lossless raw representation of `IlluminatedSwitchStorage/IlluminatedSwitchStream`.
#[derive(Debug, Clone, PartialEq)]
pub struct IlluminatedSwitchStreamRaw {
    pub version: u16,
    pub flags: u32,
    pub switches: Vec<IlluminatedSwitchRaw>,
}

/// Serializable view of one illuminated switch (`Switch 1..=5`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IlluminatedSwitchInfo {
    pub switch_no: i16,
    pub switch_type: i16,
    pub lamp_enabled: bool,
    pub lamp_mode_raw: i16,
    pub lamp_mode: Option<LampMode>,
    pub alarm_group_id: u32,
    pub alarm_group_name: String,
    pub static_lamp: IlluminatedSwitchLampState,
    pub variable_on_lamp: IlluminatedSwitchLampState,
    pub variable_off_lamp: IlluminatedSwitchLampState,
    pub lamp_variable_expr: Option<String>,
    pub switch_enabled: bool,
    pub link_to_function_key: bool,
    pub linked_key: FunctionKeyId,
    pub linked_key_modifiers: FunctionKeyModifiers,
    pub change_panel_id: u32,
    pub change_panel_name: String,
    pub alarm_operation_raw: u32,
    pub alarm_operation: Option<AlarmSwitchOperation>,
    pub alarm_summary_name: String,
}

impl IlluminatedSwitchInfo {
    fn from_raw(raw: &IlluminatedSwitchRaw) -> Self {
        let (linked_key, linked_key_modifiers) = unpack_key_def(raw.fk_and_mods);
        Self {
            switch_no: raw.switch_no,
            switch_type: raw.switch_type,
            lamp_enabled: raw.lamp_enabled != 0,
            lamp_mode_raw: raw.lamp_mode,
            lamp_mode: LampMode::from_raw(raw.lamp_mode),
            alarm_group_id: raw.alarm_group_id,
            alarm_group_name: raw.alarm_group_name.clone(),
            static_lamp: raw.alarm_and_static_states[4].to_public(),
            variable_on_lamp: raw.variable_states[0].to_public(),
            variable_off_lamp: raw.variable_states[1].to_public(),
            lamp_variable_expr: raw.lamp_expr.as_ref().map(summarize_expr).filter(|s| !s.is_empty()),
            switch_enabled: raw.switch_enabled != 0,
            link_to_function_key: raw.link_to_function_key != 0,
            linked_key,
            linked_key_modifiers,
            change_panel_id: raw.change_panel_id,
            change_panel_name: raw.change_panel_name.clone(),
            alarm_operation_raw: raw.alarm_operation,
            alarm_operation: AlarmSwitchOperation::from_raw(raw.alarm_operation),
            alarm_summary_name: raw.alarm_summary_name.clone(),
        }
    }
}

/// Report returned by [`list_illuminated_switches`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IlluminatedSwitchesReport {
    pub target_index: usize,
    pub target_storage: String,
    pub component_path: String,
    pub stream_present: bool,
    pub version: u16,
    pub flags: u32,
    pub switches: Vec<IlluminatedSwitchInfo>,
}

/// Partial edits for one illuminated switch (`1..=5`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IlluminatedSwitchEdit {
    pub lamp_enabled: Option<bool>,
    pub lamp_mode: Option<LampMode>,
    pub alarm_group_id: Option<u32>,
    pub alarm_group_name: Option<String>,
    pub static_lamp: Option<IlluminatedSwitchLampState>,
    pub variable_on_lamp: Option<IlluminatedSwitchLampState>,
    pub variable_off_lamp: Option<IlluminatedSwitchLampState>,
    pub lamp_variable_expr: Option<String>,
    pub switch_enabled: Option<bool>,
    pub link_to_function_key: Option<bool>,
    pub linked_key: Option<FunctionKeyId>,
    pub linked_key_modifiers: Option<FunctionKeyModifiers>,
    pub change_panel_id: Option<u32>,
    pub change_panel_name: Option<String>,
    pub alarm_operation: Option<AlarmSwitchOperation>,
    pub alarm_summary_name: Option<String>,
}

/// Parses `IlluminatedSwitchStorage/IlluminatedSwitchStream` (`HMIManagers.dll`).
pub fn parse_illuminated_switch_stream(bytes: &[u8]) -> Result<IlluminatedSwitchStreamRaw, String> {
    let mut r = Reader::new(bytes);
    let version = r.u16()?;
    let flags = r.u32()?;
    let mut switches = Vec::with_capacity(ILLUMINATED_SWITCH_COUNT);
    for _ in 0..ILLUMINATED_SWITCH_COUNT {
        let switch_no = r.i16()?;
        let switch_type = r.i16()?;
        let lamp_enabled = r.i16()?;
        let lamp_mode = r.i16()?;
        let alarm_group_id = r.u32()?;
        let alarm_group_name = r.bstr()?;
        let mut alarm_and_static_states = [RawLampState {
            enable_raw: 0,
            color_raw: 0,
            blink_raw: 0,
            dim_raw: 0,
        }; 5];
        for slot in &mut alarm_and_static_states {
            *slot = RawLampState::parse(&mut r)?;
        }
        let lamp_expr = if switch_type == 1 { Some(Expr::parse(&mut r)?) } else { None };
        let variable_states = [
            RawLampState::parse(&mut r)?,
            RawLampState::parse(&mut r)?,
        ];
        let switch_enabled = r.i16()?;
        let link_to_function_key = r.i16()?;
        let fk_and_mods = r.u16()?;
        let change_panel_id = r.u32()?;
        let change_panel_name = r.bstr()?;
        let alarm_operation = r.u32()?;
        let alarm_summary_jump_expr = if switch_type == 2 { Some(Expr::parse(&mut r)?) } else { None };
        let alarm_summary_name = r.bstr()?;

        switches.push(IlluminatedSwitchRaw {
            switch_no,
            switch_type,
            lamp_enabled,
            lamp_mode,
            alarm_group_id,
            alarm_group_name,
            alarm_and_static_states,
            lamp_expr,
            variable_states,
            switch_enabled,
            link_to_function_key,
            fk_and_mods,
            change_panel_id,
            change_panel_name,
            alarm_operation,
            alarm_summary_jump_expr,
            alarm_summary_name,
        });
    }
    Ok(IlluminatedSwitchStreamRaw { version, flags, switches })
}

/// Serializes `IlluminatedSwitchStorage/IlluminatedSwitchStream` matching `HMIManagers.dll` byte-for-byte.
pub fn serialize_illuminated_switch_stream(raw: &IlluminatedSwitchStreamRaw) -> Vec<u8> {
    let mut w = Writer::new();
    w.u16(raw.version);
    w.u32(raw.flags);
    for sw in &raw.switches {
        w.i16(sw.switch_no);
        w.i16(sw.switch_type);
        w.i16(sw.lamp_enabled);
        w.i16(sw.lamp_mode);
        w.u32(sw.alarm_group_id);
        w.bstr(&sw.alarm_group_name);
        for st in &sw.alarm_and_static_states {
            st.write(&mut w);
        }
        if sw.switch_type == 1 {
            if let Some(ref expr) = sw.lamp_expr {
                expr.write(&mut w);
            } else {
                empty_expr().write(&mut w);
            }
        }
        for st in &sw.variable_states {
            st.write(&mut w);
        }
        w.i16(sw.switch_enabled);
        w.i16(sw.link_to_function_key);
        w.u16(sw.fk_and_mods);
        w.u32(sw.change_panel_id);
        w.bstr(&sw.change_panel_name);
        w.u32(sw.alarm_operation);
        if sw.switch_type == 2 {
            if let Some(ref expr) = sw.alarm_summary_jump_expr {
                expr.write(&mut w);
            } else {
                empty_expr().write(&mut w);
            }
        }
        w.bstr(&sw.alarm_summary_name);
    }
    w.o
}

fn empty_expr() -> Expr {
    Expr {
        raw: String::new(),
        compiled: String::new(),
        compiled2: String::new(),
        kind: 0,
        l24: 0x20,
        l28: 8,
        l2c: 0,
        lists: Default::default(),
        l30: 0x20,
        flags: 6,
        placeholders: Vec::new(),
    }
}

/// Lists target-level illuminated switches (`IlluminatedSwitchStorage/IlluminatedSwitchStream`).
pub fn list_illuminated_switches(cfb: &mut Cfb, target_index: usize) -> VijeoResult<IlluminatedSwitchesReport> {
    let target_storage = target_storage_name(cfb, target_index)?;
    let component_path = target_main_component(cfb, target_index)?;
    let stream_path = format!("{component_path}/IlluminatedSwitchStorage/IlluminatedSwitchStream");

    let Some(bytes) = swx::stream(cfb, &stream_path) else {
        return Ok(IlluminatedSwitchesReport {
            target_index,
            target_storage,
            component_path,
            stream_present: false,
            version: ILLUMINATED_SWITCH_STREAM_VERSION,
            flags: 0,
            switches: Vec::new(),
        });
    };

    let raw = parse_illuminated_switch_stream(&bytes)
        .map_err(|e| VijeoError::Internal(format!("failed to parse {stream_path}: {e}")))?;
    let switches = raw.switches.iter().map(IlluminatedSwitchInfo::from_raw).collect();

    Ok(IlluminatedSwitchesReport {
        target_index,
        target_storage,
        component_path,
        stream_present: true,
        version: raw.version,
        flags: raw.flags,
        switches,
    })
}

/// Edits one target-level illuminated switch (`switch_no` in `1..=5`) in `IlluminatedSwitchStream`.
pub fn edit_illuminated_switch(
    cfb: &mut Cfb,
    target_index: usize,
    switch_no: i16,
    edit: &IlluminatedSwitchEdit,
) -> VijeoResult<IlluminatedSwitchInfo> {
    if !(1..=ILLUMINATED_SWITCH_COUNT as i16).contains(&switch_no) {
        return Err(VijeoError::invalid("switch_no", format!("switch_no must be 1..=5, got {switch_no}")));
    }

    let component_path = target_main_component(cfb, target_index)?;
    let stream_path = format!("{component_path}/IlluminatedSwitchStorage/IlluminatedSwitchStream");
    let bytes = swx::stream(cfb, &stream_path).ok_or_else(|| {
        VijeoError::invalid(
            "target_index",
            format!("target does not contain {stream_path} (not an illuminated-switch target)"),
        )
    })?;

    let tag_db = if edit.lamp_variable_expr.is_some() {
        load_target_tag_db(cfb, target_index)
    } else {
        None
    };

    let mut raw = parse_illuminated_switch_stream(&bytes)
        .map_err(|e| VijeoError::Internal(format!("failed to parse {stream_path}: {e}")))?;
    let sw = raw
        .switches
        .iter_mut()
        .find(|s| s.switch_no == switch_no)
        .ok_or_else(|| VijeoError::invalid("switch_no", format!("switch {switch_no} not found in stream")))?;

    if let Some(v) = edit.lamp_enabled {
        sw.lamp_enabled = i16::from(v);
    }
    if let Some(mode) = edit.lamp_mode {
        sw.lamp_mode = mode.to_raw();
    }
    if let Some(id) = edit.alarm_group_id {
        sw.alarm_group_id = id;
    }
    if let Some(ref name) = edit.alarm_group_name {
        sw.alarm_group_name = name.clone();
    }
    if let Some(st) = edit.static_lamp {
        sw.alarm_and_static_states[4] = RawLampState::from_public(st);
    }
    if let Some(st) = edit.variable_on_lamp {
        sw.variable_states[0] = RawLampState::from_public(st);
    }
    if let Some(st) = edit.variable_off_lamp {
        sw.variable_states[1] = RawLampState::from_public(st);
    }
    if let Some(ref expr_str) = edit.lamp_variable_expr {
        let trimmed = expr_str.trim();
        if trimmed.is_empty() {
            sw.lamp_expr = Some(empty_expr());
        } else {
            let mut compiled = Expr::parse_cond(trimmed).map_err(|e| {
                VijeoError::invalid("lamp_variable_expr", format!("invalid expression '{trimmed}': {e}"))
            })?;
            if let Some(ref db) = tag_db {
                resolve_expr_oids_best_effort(&mut compiled, db);
            }
            sw.lamp_expr = Some(compiled);
        }
    }
    if let Some(v) = edit.switch_enabled {
        sw.switch_enabled = i16::from(v);
    }
    if let Some(v) = edit.link_to_function_key {
        sw.link_to_function_key = i16::from(v);
    }
    if edit.linked_key.is_some() || edit.linked_key_modifiers.is_some() {
        let (cur_k, cur_m) = unpack_key_def(sw.fk_and_mods);
        sw.fk_and_mods = pack_key_def(
            edit.linked_key.unwrap_or(cur_k),
            edit.linked_key_modifiers.unwrap_or(cur_m),
        );
    }
    if let Some(id) = edit.change_panel_id {
        sw.change_panel_id = id;
    }
    if let Some(ref name) = edit.change_panel_name {
        sw.change_panel_name = name.clone();
    }
    if let Some(op) = edit.alarm_operation {
        sw.alarm_operation = op.to_raw();
    }
    if let Some(ref name) = edit.alarm_summary_name {
        sw.alarm_summary_name = name.clone();
    }

    let info = IlluminatedSwitchInfo::from_raw(sw);
    swx::write_stream(cfb, &stream_path, &serialize_illuminated_switch_stream(&raw))?;
    Ok(info)
}
