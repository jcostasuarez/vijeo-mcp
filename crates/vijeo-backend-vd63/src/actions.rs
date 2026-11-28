//! Lectura offline de acciones y scripts desde `.SwxCF` (`.vdz`), sin exportar `.vxml` ni abrir Vijeo.
//!
//! Cubre tres orígenes dentro de los streams de un target:
//! 1. **Acciones globales**: `<comp>/ActionsManagerStorage/ActionsManagerStream`
//! 2. **Acciones de panel** (paneles base, maestros y ventanas emergentes): `<panel_dir>/ActionsManagerStorage/ActionsManagerStream`
//! 3. **Acciones de botones (`Switch`)**: listas `WhenTouch`, `WhileTouch` y `WhenRelease` dentro de `GraphicalObject`
//!
//! Formato de `ActionsManagerStream` (`HMIManagers.dll`, `CActionsManager::Load/Save`, versión 2):
//! ```text
//! u8   version        (2 en Vijeo 6.3)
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
//! u8   action_count   (pareado 1:1 con triggers)
//! action_count × (BSTR description, CActionList)
//!   CActionList: u8 op_count | op_count × CNativeAction (versiones 1..=7; en 6+ lleva u32 internal_id al final)
//! u32  0x1CED50DA     (marca de fin; puede seguir un byte de relleno ignorado por Vijeo)
//! ```

use std::collections::BTreeMap;

use vijeo_core::{ActionInfo, PanelReport};

use crate::objects::{Node, PanelObjects};
use crate::screens;
use crate::widgets::action::{self, Action, Op};
use crate::widgets::bin::{Reader, R};
use crate::widgets::expr::Expr;
use crate::widgets::switch::mask as switch_mask;

const END_MARK: u32 = 0x1CED_50DA;

/// Disparador de una acción en `ActionsManagerStream`.
#[derive(Debug, Clone, PartialEq)]
pub enum Trigger {
    Periodic {
        frequency: f32,
        /// `"Monitored"`, `"Normal"`, `"Low"` (o código si desconocido).
        scheduling: String,
    },
    Scheduled {
        /// `"Daily"` o `"Weekly"`.
        kind: String,
        hour: u16,
        minute: u16,
        repeat_minutes: u16,
        /// Máscara de días (bit 0 = domingo … bit 6 = sábado).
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
    /// Texto legible del disparador, compatible con el formato del informe / `.vxml`.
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

/// Acción deserializada de `ActionsManagerStream`.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredAction {
    /// Índice base 1 dentro del stream.
    pub index: u32,
    pub trigger_id: u16,
    pub publish_to: u16,
    pub trigger: Trigger,
    pub interlock: Option<String>,
    pub description: Option<String>,
    pub operations: Vec<Action>,
}

/// Script extraído de acciones globales, acciones de panel o botones `Switch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedScript {
    /// Ubicación legible (`Global Action #1`, `Panel «Start» › Action #1`, `Panel «Start» › Switch «Switch01» › WhenTouch`).
    pub location: String,
    /// Código fuente limpio (sin marcadores de enlace `{F,…}` / `{T,…}`).
    pub source: String,
    /// Java traducido por Vijeo (puede estar vacío si no se compiló todavía).
    pub compiled: String,
}

/// Referencia a un `PanelID` desde una acción de cambio de panel o popup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelIdRef {
    pub location: String,
    /// `"ChangePanel"`, `"PopupOpen"`, `"PopupOpenCentered"` o `"PopupClose"`.
    pub kind: &'static str,
    /// PanelID numérico (`u32::MAX` corresponde a `-1`, es decir, cerrar el propio popup).
    pub panel_id: u32,
    /// `true` si apunta a un panel de ventana emergente; `false` si apunta a un panel base.
    pub is_popup: bool,
    /// `true` si la acción vive dentro de un panel de ventana emergente.
    pub from_popup: bool,
}

// ---------------------------------------------------------------------------------------------------------------
// Limpieza de enlaces de variables y formateo de operaciones
// ---------------------------------------------------------------------------------------------------------------

/// Elimina los marcadores internos de enlace de variables/carpetas (`{F,2:1.1,Carpeta}`, `{T,2:1.42,Var}`,
/// `{T,3:1.42.0,Miembro}`) sustituyéndolos por el nombre legible (`Carpeta`, `Var`, `Miembro`).
/// No toca las llaves `{ ... }` propias del código Java.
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

/// Texto legible de una `CExpression` (sin marcadores `{F,…}`, `{T,…}` ni `$`).
pub fn expr_text(e: &Expr) -> String {
    let raw = strip_tag_links(&e.raw).replace('$', "");
    let raw = raw.trim();
    if !raw.is_empty() {
        raw.to_owned()
    } else {
        e.compiled.strip_prefix("TagDB.").unwrap_or(&e.compiled).trim().to_owned()
    }
}

/// Nombre corto de la operación (compatible con las etiquetas XML de `.vxml`).
pub fn op_kind_name(op: &Op) -> &'static str {
    match op {
        Op::BitSet(_) | Op::BitReset(_) | Op::BitToggle(_) | Op::BitMomentaryOn(_) | Op::BitMomentaryOff(_) => "Bit",
        Op::WordSet { .. } | Op::WordAdd { .. } | Op::WordSubtract { .. } => "Word",
        Op::ChangePanel(_) | Op::PreviousPanel => "Panel",
        Op::PopupOpen { .. } | Op::PopupOpenCentered(_) | Op::PopupClose(_) => "PopupPanel",
        Op::Script { .. } => "Script",
        Op::Decision { .. } => "Decision",
        Op::Other { kind, .. } => match *kind {
            action::kind::WORD_AND | action::kind::WORD_OR | action::kind::WORD_XOR => "Word",
            action::kind::STRING_OVERWRITE | action::kind::STRING_ADD => "String",
            action::kind::CONFIGURATION => "Configuration",
            0x28..=0x37 => "Recipe",
            0x3C | 0x3D | 0x3E => "Alarm",
            0x46 | 0x47 | 0xF2 | 0xF3 => "Special",
            0x50..=0x57 => "System",
            _ => "Operation",
        },
    }
}

/// Representación en texto plano de una operación (mismo estilo que `vxml.rs`).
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
            let mut args: Vec<String> = exprs.iter().map(expr_text).collect();
            args.extend(strings.iter().map(|s| strip_tag_links(s)));
            format!("{}[0x{kind:X}]({})", op_kind_name(op), args.join(", "))
        }
    }
}

/// Convierte una [`StoredAction`] al tipo de dominio [`ActionInfo`].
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
// Parser binario de CNativeAction (versiones 1..=7) y ActionsManagerStream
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

/// Parsea una `CNativeAction` soportando las versiones 1..=7 (`ActionsManagerStream` de proyectos
/// 6.2/6.3 usa tanto v6 como v7; `widgets::action::Action::parse` sólo acepta v7).
pub fn parse_native_action(r: &mut Reader) -> R<Action> {
    let at = r.p;
    let version = r.u32()?;
    if !(1..=7).contains(&version) {
        return Err(format!("CNativeAction versión {version} no soportada en {at:#x}"));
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
    let (ne, ns) = action::layout(k).ok_or_else(|| format!("CNativeAction de tipo {k:#x} no soportado en {at:#x}"))?;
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

/// `CActionList::Load`: `u8 n` + `n` acciones (`CNativeAction`).
fn parse_action_list_u8(r: &mut Reader) -> R<Vec<Action>> {
    let n = r.u8()? as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(parse_native_action(r)?);
    }
    Ok(out)
}

/// `CArray<CNativeAction>` (usado en `Switch`): `u32 n` + `n` acciones.
fn parse_action_list_u32(r: &mut Reader) -> R<Vec<Action>> {
    let at = r.p;
    let n = r.u32()? as usize;
    if n > 256 {
        return Err(format!("lista de {n} acciones en {at:#x}"));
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

/// Parsea el contenido binario de un stream `ActionsManagerStream` (global o de panel).
pub fn parse_stream(bytes: &[u8]) -> R<Vec<StoredAction>> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let mut r = Reader::new(bytes);
    let version = r.u8()?;
    if version != 1 && version != 2 {
        return Err(format!("ActionsManagerStream versión {version} no soportada"));
    }
    let _reserved = r.u32()?;
    let trigger_count = r.u8()? as usize;
    let mut triggers = Vec::with_capacity(trigger_count);
    for i in 0..trigger_count {
        let kind = r.u16()?;
        let trigger_id = r.u16()?;
        let publish_to = r.u16()?;
        let has_interlock = r.u16()?;
        let interlock = if has_interlock == 1 {
            let e = Expr::parse(&mut r).map_err(|e| format!("interlock de disparador #{i}: {e}"))?;
            let t = expr_text(&e);
            (!t.is_empty()).then_some(t)
        } else {
            None
        };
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
                let expr = Expr::parse(&mut r).map_err(|e| format!("variable de disparador #{i}: {e}"))?;
                let condition = condition_name(r.u16()?);
                Trigger::Conditional { variable: expr_text(&expr), condition }
            }
            4 => {
                let event = event_name(r.u16()?);
                Trigger::Event { event }
            }
            5 => {
                let expr = Expr::parse(&mut r).map_err(|e| format!("alarma de disparador #{i}: {e}"))?;
                let condition = var_alarm_condition_name(r.u16()?);
                Trigger::VariableAlarm { variable: expr_text(&expr), condition }
            }
            6 => {
                let group_id = r.u32()?;
                let group_name = r.bstr()?;
                let condition = alarm_group_condition_name(r.u16()?);
                Trigger::AlarmGroup { group_id, group_name, condition }
            }
            other => return Err(format!("tipo de disparador desconocido {other} en índice {i} ({:#x})", r.p)),
        };
        triggers.push((trigger_id, publish_to, trigger, interlock));
    }

    let action_count = r.u8()? as usize;
    let mut actions_lists = Vec::with_capacity(action_count);
    for i in 0..action_count {
        let desc = r.bstr().map_err(|e| format!("descripción de acción #{i}: {e}"))?;
        let description = (!desc.trim().is_empty()).then_some(desc);
        let ops = parse_action_list_u8(&mut r).map_err(|e| format!("operaciones de acción #{i}: {e}"))?;
        actions_lists.push((description, ops));
    }

    if r.left() >= 4 {
        let mark = r.u32()?;
        if mark != END_MARK {
            return Err(format!("marca final de ActionsManagerStream: esperado {END_MARK:#x}, leído {mark:#x}"));
        }
    }

    let count = triggers.len().max(actions_lists.len());
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let (trigger_id, publish_to, trigger, interlock) = triggers
            .get(i)
            .cloned()
            .unwrap_or_else(|| (0, 1, Trigger::Event { event: "Unknown".to_owned() }, None));
        let (description, operations) = actions_lists.get(i).cloned().unwrap_or((None, Vec::new()));
        out.push(StoredAction { index: (i + 1) as u32, trigger_id, publish_to, trigger, interlock, description, operations });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------
// Lectura sobre streams de un target
// ---------------------------------------------------------------------------------------------------------------

/// Componente gráfico del target (`/Targets/Target 1/Component 1` o el que tenga `WindowList`/`ActionsManagerStorage`).
fn graphics_component(streams: &BTreeMap<String, Vec<u8>>) -> Option<String> {
    streams
        .keys()
        .find_map(|p| p.split_once("/WindowList/BasePanelsList/").map(|(c, _)| c.to_owned()))
        .or_else(|| {
            streams.keys().find_map(|p| {
                let (c, _) = p.split_once("/ActionsManagerStorage/ActionsManagerStream")?;
                // Excluye subcarpetas de paneles (`.../WindowList/...` o `.../PopupWindowList/...`).
                (!c.contains("/WindowList/") && !c.contains("/PopupWindowList/")).then(|| c.to_owned())
            })
        })
}

/// Acciones globales del target (desde `<comp>/ActionsManagerStorage/ActionsManagerStream`).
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

/// Acciones globales del target convertidas a [`ActionInfo`].
pub fn global_actions(streams: &BTreeMap<String, Vec<u8>>, target: &str) -> R<Vec<ActionInfo>> {
    Ok(global_actions_raw(streams)?.iter().map(|a| to_action_info(target, a)).collect())
}

/// Acciones de un panel concreto dado su almacén (`ScreenFile::dir`).
pub fn panel_actions_raw(streams: &BTreeMap<String, Vec<u8>>, panel_dir: &str) -> R<Vec<StoredAction>> {
    let path = format!("{panel_dir}/ActionsManagerStorage/ActionsManagerStream");
    match streams.get(&path) {
        Some(b) => parse_stream(b),
        None => Ok(Vec::new()),
    }
}

/// Informe offline de todos los paneles del target (base, maestros y popups) con sus acciones de panel.
/// En ventanas emergentes (`Popup Windows`) coincide con el formato `.vxml` de Vijeo: una entrada por ventana
/// con su nombre/ruta de ventana (p.ej. `"ComErrorCodes"`, `"Window1"`, `"Avisos"`), no `"Ventana\\Panel"`.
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
// Extracción de acciones de Switch (WhenTouch / WhileTouch / WhenRelease)
// ---------------------------------------------------------------------------------------------------------------

/// Extrae las 3 listas de acciones (`on_touch`, `while_pressed`, `on_release`) de los `class_data` de un `Switch`.
/// Soporta `CNativeAction` versiones 1..=7 y se detiene justo después de las 3 listas (sin parsear colores/etiquetas).
pub fn parse_switch_actions(class_data: &[u8]) -> R<(Vec<Action>, Vec<Action>, Vec<Action>)> {
    let mut r = Reader::new(class_data);
    let version = r.u32()?;
    if version != 6 {
        return Err(format!("Switch versión {version} no soportada"));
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
    let _hold_delay = r.u16()?;
    let _security_group = r.bstr()?;
    let on_touch = parse_action_list_u32(&mut r)?;
    let while_pressed = parse_action_list_u32(&mut r)?;
    let on_release = parse_action_list_u32(&mut r)?;
    Ok((on_touch, while_pressed, on_release))
}

fn walk_ops<'a>(ops: &'a [Action], f: &mut dyn FnMut(&'a Op)) {
    for a in ops {
        f(&a.op);
        if let Op::Decision { if_true, if_false, .. } = &a.op {
            walk_ops(if_true, f);
            walk_ops(if_false, f);
        }
    }
}

fn walk_switch_nodes(node: &Node, prefix: &str, f: &mut dyn FnMut(&str, &[Action], &[Action], &[Action])) {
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

/// Extrae todos los scripts de un target: acciones globales, acciones de panel y botones `Switch`.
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

fn parse_panel_id_str(s: &str) -> Option<u32> {
    let s = s.trim();
    if s == "-1" {
        return Some(u32::MAX);
    }
    let s = s.strip_prefix('P').or_else(|| s.strip_prefix('p')).unwrap_or(s);
    s.parse::<u32>().ok()
}

/// Extrae todas las referencias a `PanelID` / `PopupPanelID` presentes en acciones globales, de panel y de botones `Switch`.
pub fn collect_panel_refs(streams: &BTreeMap<String, Vec<u8>>) -> Vec<PanelIdRef> {
    let mut out = Vec::new();
    let mut push_ops = |loc: &str, from_popup: bool, ops: &[Action]| {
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
    };

    if let Ok(globals) = global_actions_raw(streams) {
        for a in globals {
            let loc = format!("Global Action #{}", a.index);
            push_ops(&loc, false, &a.operations);
        }
    }

    for s in screens::screens(streams) {
        let label = s.label();
        let from_popup = s.group == screens::POPUP;
        if let Ok(pactions) = panel_actions_raw(streams, &s.dir) {
            for a in pactions {
                let loc = format!("{label} › Action #{}", a.index);
                push_ops(&loc, from_popup, &a.operations);
            }
        }
        if let Some(go) = streams.get(&format!("{}/GraphicalObject", s.dir)) {
            if let Ok(po) = PanelObjects::parse_fast(go) {
                for (_, node) in &po.objects {
                    walk_switch_nodes(node, &label, &mut |here, touch, hold, release| {
                        if !touch.is_empty() {
                            push_ops(&format!("{here} › WhenTouch"), from_popup, touch);
                        }
                        if !hold.is_empty() {
                            push_ops(&format!("{here} › WhileTouch"), from_popup, hold);
                        }
                        if !release.is_empty() {
                            push_ops(&format!("{here} › WhenRelease"), from_popup, release);
                        }
                    });
                }
            }
        }
    }

    out
}

/// Lee el `InitialPanelID` del stream `PrimaryTarget/Document` de un target.
///
/// En `PrimaryTarget/Document` (`CArchive` de MFC), el `u32` inmediatamente posterior a la 3.ª cadena
/// `CString` (el código de modelo, índice 2) es el `InitialPanelID` del target (verificado en 6 proyectos
/// reales de Vijeo 6.3: P1, P2 y P301).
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

    /// Construye un `ActionsManagerStream` sintético con los 6 tipos de disparador, enclavamiento y
    /// operaciones v6 y v7 (Script, Bit, ChangePanel, Decision), y comprueba el parseo completo.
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

    /// Contrastado contra el `.vxml` exportado por Vijeo en los cuatro ejemplos reales.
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

    /// Si existe el proyecto real SET03, comprueba las acciones de panel (`OnOpen`) y `InitialPanelID = 301`.
    #[test]
    fn reads_panel_actions_in_set03_if_present() {
        let p = std::path::Path::new(r"C:\Users\Operador\Documents\SET03\EZEIZA_SET3.vdz");
        if !p.is_file() {
            return;
        }
        let streams = streams_of(p);
        let doc_bytes = streams.get("/Targets/Target 1/PrimaryTarget/Document").unwrap();
        assert_eq!(initial_panel_id(doc_bytes), Some(301));

        let reports = panel_reports(&streams, "SET03");
        let with_actions: Vec<&PanelReport> = reports.iter().filter(|r| !r.actions.is_empty()).collect();
        assert!(with_actions.len() >= 2, "expected panel actions in SET03, found {}", with_actions.len());
        assert!(with_actions.iter().any(|r| r.actions.iter().any(|a| a.trigger.contains("OnOpen"))));
    }
}
