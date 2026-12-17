//! Static command checks. A tag name suggests intent, never the physical state of a machine.
use super::{
    communications::external,
    flow::{constant_condition, live_calls},
    writes::resolver,
};
use crate::{
    actions::{expr_text, native_kind as k},
    tagdb::{simple_type, TagDb},
    widgets::{
        action::{
            touch::{TouchAnimation, TouchOp, TouchSpecial, TouchWordSource},
            Action, Op,
        },
        expr::{is_valid_var_path, Expr},
        switch::Switch,
    },
};
use std::collections::{BTreeMap, BTreeSet};

// Only recognize explicit affirmative confirmation bits in simple conjunctions.
// A permissive or a visibility expression alone is not evidence of a second tap.
fn close_without_confirmation(name: &str, guard: &str) -> bool {
    let tag = name.rsplit(['.', '_']).next().unwrap_or_default().to_ascii_lowercase();
    if !matches!(tag.as_str(), "pulsocierre" | "closepulse" | "cmdclose" | "cmdcerrar") {
        return false;
    }
    if guard.contains("||") || guard.contains("!(") {
        return true;
    }
    !guard.split("&&").any(|part| {
        let part = part.trim().trim_matches(['(', ')']).trim();
        let Some((flag, value)) = part.split_once("==") else { return false };
        let flag = flag.trim();
        is_valid_var_path(flag)
            && value.trim() == "1"
            && matches!(flag.rsplit(['.', '_']).next().unwrap_or_default().to_ascii_lowercase().as_str(),
                "confcierre" | "confirmarcierre" | "confirmclose" | "closeconfirmed")
    })
}

// Match a terminal word only. Keep the equipment path and command prefix in the key.
fn intent(name: &str) -> Option<(String, &'static str, bool)> {
    for (family, on, off) in [
        ("run", "start", "stop"),
        ("run", "run", "stop"),
        ("run", "marcha", "parada"),
        ("run", "arranque", "paro"),
        ("direction", "fwd", "rev"),
        ("direction", "forward", "reverse"),
        ("direction", "avance", "retroceso"),
        ("valve", "open", "close"),
        ("valve", "abrir", "cerrar"),
        ("selector", "auto_manual", "manual_auto"),
        ("selector", "automanual", "manualauto"),
        ("mode", "auto", "manual"),
        ("pulse", "jog", ""),
        ("pulse", "pulse", ""),
        ("pulse", "pulso", ""),
        ("pulse", "inching", ""),
    ] {
        for (suffix, positive) in [(on, true), (off, false)] {
            if suffix.is_empty() {
                continue;
            }
            let Some(i) = name.len().checked_sub(suffix.len()) else { continue };
            let Some(tail) = name.get(i..) else { continue };
            if !tail.eq_ignore_ascii_case(suffix) {
                continue;
            }
            let head = &name[..i];
            if head.is_empty()
                || head.ends_with(['.', '_'])
                || head.to_ascii_lowercase().ends_with("cmd")
                || (tail.as_bytes()[0].is_ascii_uppercase() && head.ends_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()))
            {
                return Some((head.to_ascii_lowercase(), family, positive));
            }
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq)]
enum Bit {
    Set(bool),
    Momentary(bool),
    Toggle,
}
impl Bit {
    fn level(self) -> Option<bool> {
        match self {
            Self::Set(v) | Self::Momentary(v) => Some(v),
            Self::Toggle => None,
        }
    }
}
struct Write {
    name: String,
    bit: Bit,
    segment: usize,
    conditional: bool,
    quality: bool,
}
#[derive(Default)]
struct Phase {
    operator_record: bool,
    probes: Vec<super::freshness::Probe>,
    trace: super::synchronization::Trace,
    privileged: BTreeSet<&'static str>,
    leaves_panel: bool,
    writes: Vec<Write>,
    segment: usize,
}

fn operator_record(db: &TagDb, calls: &[super::flow::Call]) -> bool {
    let read = |tag: &str, method: &str| calls.iter().any(|c| c.name.eq_ignore_ascii_case(tag) && c.method == method);
    read("_UserName", "getStringValue")
        && ["_Year4", "_Month", "_Day", "_Hour", "_Minutes", "_Seconds"].iter().all(|tag| read(tag, "getIntValue"))
        && calls.iter().any(|c| c.method == "write" && db.declared_type(&c.name).and_then(simple_type) == Some("STRING") && !external(db, &c.name))
}
impl Phase {
    fn push(&mut self, name: String, bit: Bit, conditional: bool, quality: bool) {
        if is_valid_var_path(&name) {
            self.writes.push(Write { name, bit, segment: self.segment, conditional, quality });
        }
    }
    fn script(&mut self, db: &TagDb, source: &str, compiled: &str, conditional: bool) {
        let built = compiled.trim_start().starts_with("end:");
        let src = if built { compiled } else { source };
        let Some(calls) = live_calls(src, built, &resolver(db)) else {
            self.trace.boundary();
            self.segment += 1;
            return;
        };
        self.trace.script(&calls);
        self.operator_record |= !conditional && operator_record(db, &calls);
        self.probes.extend(super::freshness::probes(src, built, &calls, conditional, |name| external(db, name)));
        // The flow walk prunes dead code but can visit mutually exclusive arms.
        let branching = src
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|s| matches!(s, "if" | "switch" | "while" | "for" | "return" | "try"))
            || src.contains('?');
        if branching {
            self.segment += 1
        }
        for call in calls {
            if call.method != "write" || db.declared_type(&call.name).and_then(simple_type) != Some("BOOL") {
                continue;
            }
            let high = match call.value.as_deref() {
                Some("1") => true,
                Some("0") => false,
                _ => continue,
            };
            if branching {
                self.segment += 1
            }
            self.push(call.name, Bit::Set(high), conditional || branching, !call.unguarded);
        }
        if branching {
            self.segment += 1
        }
    }
    fn ops(&mut self, db: &TagDb, list: &[Action], conditional: bool) {
        for a in list {
            let (dest, bit) = match &a.op {
                Op::BitSet(e) => (e, Bit::Set(true)),
                Op::BitReset(e) => (e, Bit::Set(false)),
                Op::BitToggle(e) => (e, Bit::Toggle),
                Op::BitMomentaryOn(e) => (e, Bit::Momentary(true)),
                Op::BitMomentaryOff(e) => (e, Bit::Momentary(false)),
                Op::Other { kind, .. }
                    if matches!(
                        *kind,
                        k::CONFIGURATION | k::RESTART_RUNTIME | k::EXIT_RUNTIME | k::CONTROLLER_START | k::CONTROLLER_STOP
                    ) =>
                {
                    self.privileged.insert(match *kind {
                        k::CONFIGURATION => "Configuration",
                        k::EXIT_RUNTIME => "ExitRuntime",
                        k::RESTART_RUNTIME => "RestartRuntime",
                        k::CONTROLLER_START => "ControllerStart",
                        _ => "ControllerStop",
                    });
                    continue;
                }
                Op::ChangePanel(_) | Op::PreviousPanel => {
                    self.leaves_panel |= !conditional;
                    continue;
                }
                Op::PopupClose(id) if id == "-1" => {
                    self.leaves_panel |= !conditional;
                    continue;
                }
                Op::WordSet { dest, value } => {
                    self.trace.expr(value);
                    if let Some(level) = constant_condition(&expr_text(value)) {
                        self.trace.bit(&expr_text(dest), level, false)
                    } else {
                        self.trace.word(&expr_text(dest), &expr_text(value))
                    }
                    continue;
                }
                Op::Other { kind: k::DELAY, exprs, .. } => {
                    let delay = exprs.first().map(expr_text).and_then(|v| v.parse().ok());
                    if delay == Some(0) {
                        continue;
                    }
                    self.trace.delay(delay);
                    self.segment += 1;
                    continue;
                }
                Op::Script { source, compiled } => {
                    self.script(db, source, compiled, conditional);
                    continue;
                }
                Op::Decision { cond, if_true, if_false } => {
                    self.trace.expr(cond);
                    match constant_condition(&expr_text(cond)) {
                        Some(b) => self.ops(db, if b { if_true } else { if_false }, conditional),
                        None => {
                            for arm in [if_true, if_false] {
                                self.trace.boundary();
                                self.segment += 1;
                                self.ops(db, arm, true)
                            }
                            self.trace.boundary();
                            self.segment += 1
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            let name = expr_text(dest);
            if let Some(level) = bit.level() {
                self.trace.bit(&name, level, matches!(bit, Bit::Momentary(_)))
            } else {
                self.trace.modify(&name)
            }
            self.push(name, bit, conditional, false);
        }
    }
}

#[derive(Default)]
pub(crate) struct Audit {
    pub(super) freshness: super::freshness::Audit,
    pub(super) sync: super::synchronization::Audit,
    pub(super) access: super::access::Audit,
    issues: BTreeSet<(u32, String)>,
    // One representative of each exposure per destination.
    interlocks: BTreeMap<String, [Option<String>; 2]>,
    quality: BTreeSet<String>,
    missing: BTreeSet<String>,
}
impl Audit {
    fn phase(&mut self, label: &str, p: &Phase, held: bool) {
        let mut bits = BTreeMap::new();
        let mut pairs = BTreeMap::new();
        for w in &p.writes {
            let name = &w.name;
            let key = (w.segment, name.to_ascii_lowercase());
            let Some(high) = w.bit.level() else {
                bits.remove(&key);
                if held {
                    self.issues
                        .insert((99120, format!("{label}: toggle of '{name}' may repeat while held. Check for a single intended edge.")));
                }
                continue;
            };
            if bits.insert(key, high).is_some_and(|old| old != high) {
                self.issues.insert((
                    99116,
                    format!(
                        "{label}: '{name}' receives both ON and OFF without an intervening delay. Check write order and pulse duration."
                    ),
                ));
            }
            if let Some((stem, family, side)) = intent(name) {
                let pair = (w.segment, stem, family);
                if high {
                    if let Some((other, old)) = pairs.insert(pair, (name, side)) {
                        if old != side {
                            self.issues.insert((99117,format!("{label}: possible opposite {family} requests '{other}' and '{name}' asserted together. Verify actuator mapping.")));
                        }
                    }
                } else if pairs.get(&pair).is_some_and(|(n, _)| name.eq_ignore_ascii_case(n)) {
                    pairs.remove(&pair);
                }
            }
        }
    }
    pub(super) fn stored(&mut self, db: &TagDb, label: &str, a: &crate::actions::StoredAction, global: bool) {
        let mut p = Phase::default();
        for e in [&a.interlock_expr, &a.trigger_expr].into_iter().flatten() {
            p.trace.expr(e)
        }
        p.ops(db, &a.operations, false);
        self.freshness.stored(label, a, global, std::mem::take(&mut p.probes), &p.trace);
        self.sync.trace(label, &p.trace, Some(&a.trigger), false);
        self.phase(label, &p, false)
    }
    pub(super) fn switch(&mut self, db: &TagDb, label: &str, s: &Switch) {
        if s.visibility.as_ref().is_some_and(|e| constant_condition(&expr_text(e)) == Some(false)) {
            return;
        }
        let mut phases: [Phase; 3] = Default::default();
        for (p, list) in std::iter::zip(&mut phases, [&s.on_touch, &s.while_pressed, &s.on_release]) {
            if let Some(e) = &s.interlock {
                p.trace.expr(e)
            }
            Phase::ops(p, db, list, false);
        }
        self.control(
            db,
            label,
            &s.security_group,
            &phases,
            s.interlock.as_ref().map(expr_text),
            Some([s.lamp.as_ref(), s.monitor.as_ref()]),
        );
    }
    pub(super) fn key(&mut self, db: &TagDb, label: &str, key: &crate::peripherals::function_keys::FunctionKeyRaw) {
        let mut phases: [Phase; 3] = Default::default();
        for state in &key.states {
            if let Some(p) = phases.get_mut(state.condition_raw as usize) {
                if let Some(e) = key.interlock_expr.as_ref().filter(|_| key.interlock_enabled) {
                    p.trace.expr(e)
                }
                p.ops(db, &state.actions, false)
            }
        }
        self.control(
            db,
            label,
            &key.security_group_id,
            &phases,
            key.interlock_expr.as_ref().filter(|_| key.interlock_enabled).map(expr_text),
            None,
        )
    }
    pub(super) fn touch(&mut self, db: &TagDb, label: &str, t: &TouchAnimation) {
        let mut phases: [Phase; 3] = Default::default();
        for row in &t.rows {
            let condition = row.condition.as_ref().map(|e| e.ui_string());
            if condition.as_deref().and_then(constant_condition) == Some(false) {
                continue;
            }
            let conditional = condition.as_deref().is_some_and(|c| constant_condition(c).is_none());
            if let Some(e) = &row.condition {
                for name in e.referenced_vars() {
                    self.sync.reference(&name, false)
                }
            }
            match &row.op {
                TouchOp::Special(TouchSpecial::Simple(kind)) => {
                    let op = match kind {
                        1 => "RestartRuntime",
                        2 => "Configuration",
                        8 => "ExitRuntime",
                        _ => continue,
                    };
                    phases[0].privileged.insert(op);
                }
                TouchOp::Bit { op, dest } => {
                    let bit = match op {
                        0 => Bit::Set(true),
                        1 => Bit::Set(false),
                        2 => Bit::Toggle,
                        3 => Bit::Momentary(true),
                        4 => Bit::Momentary(false),
                        _ => continue,
                    };
                    if conditional {
                        phases[0].trace.boundary();
                        phases[0].segment += 1
                    }
                    if let Some(level) = bit.level() {
                        phases[0].trace.bit(&dest.ui_string(), level, matches!(bit, Bit::Momentary(_)))
                    } else {
                        phases[0].trace.modify(&dest.ui_string())
                    }
                    phases[0].push(dest.ui_string(), bit, conditional, false);
                    if conditional {
                        phases[0].trace.boundary();
                        phases[0].segment += 1
                    }
                }
                TouchOp::Word { dest, source, .. } => {
                    let trace = &mut phases[0].trace;
                    if conditional {
                        trace.boundary()
                    }
                    let value = match source {
                        TouchWordSource::None => String::new(),
                        TouchWordSource::Constant(v) => v.clone(),
                        TouchWordSource::Expr(e) => {
                            for name in e.referenced_vars() {
                                trace.read(&name)
                            }
                            e.ui_string()
                        }
                    };
                    if let Some(level) = constant_condition(&value) {
                        trace.bit(&dest.ui_string(), level, false)
                    } else {
                        trace.word(&dest.ui_string(), &value)
                    }
                    if conditional {
                        trace.boundary()
                    }
                }
                TouchOp::Script { script_type, source } => {
                    if let Some(p) = phases.get_mut(*script_type as usize) {
                        if conditional {
                            p.trace.boundary();
                            p.segment += 1
                        }
                        p.script(db, source, "", conditional);
                        if conditional {
                            p.trace.boundary();
                            p.segment += 1
                        }
                    }
                }
                _ => {}
            }
        }
        self.control(db, label, "", &phases, None, None)
    }

    fn control(
        &mut self,
        db: &TagDb,
        label: &str,
        group: &str,
        phases: &[Phase; 3],
        guard: Option<String>,
        indicators: Option<[Option<&Expr>; 2]>,
    ) {
        let constant = guard.as_deref().and_then(constant_condition);
        if constant == Some(false) {
            return;
        }
        self.freshness.control(label, guard.as_deref(), phases.iter().flat_map(|p| p.trace.destinations()));
        if let Some(fields) = indicators {
            for e in fields.into_iter().flatten() {
                self.sync.observe(e, true)
            }
        }
        let privileged = phases.iter().flat_map(|p| p.privileged.iter().copied()).collect();
        let mut commands = BTreeSet::new();
        // Last writes per destination keep release checks linear apart from map lookups.
        let last = phases.each_ref().map(|p| p.writes.iter().map(|w| (w.name.to_ascii_lowercase(), w)).collect::<BTreeMap<_, _>>());
        for (i, p) in phases.iter().enumerate() {
            let location = format!("{label} / {}", ["WhenTouch", "WhileTouch", "WhenRelease"][i]);
            self.sync.trace(&location, &p.trace, None, i == 1);
            self.phase(&location, p, i == 1);
            for w in &p.writes {
                let name = &w.name;
                let role = intent(name);
                // Either level of a combined Auto/Manual bit can select a mode.
                let selector = matches!(role, Some((_, "selector", _)));
                let high = w.bit.level() == Some(true);
                if i == 0 && indicators.is_some() && !p.operator_record && !w.conditional && matches!(w.bit, Bit::Set(_))
                    && matches!(name.rsplit(['.', '_']).next().unwrap_or_default().to_ascii_lowercase().as_str(),
                        "pulsocierre" | "closepulse" | "cmdclose" | "cmdcerrar" | "rstcont" | "resetcounter")
                    && external(db, name)
                {
                    self.issues.insert((99221, format!("{label}: no local operator, timestamp and internal string write recognized together in a touch script for '{name}'. Verify native or external logging.")));
                }
                if i == 0 && indicators.is_some() && high && !w.conditional
                    && close_without_confirmation(name, guard.as_deref().unwrap_or_default()) && external(db, name)
                {
                    self.issues.insert((99220, format!("{label}: direct close request '{name}' without a recognized confirmation bit in the switch interlock. Review the operator confirmation path.")));
                }
                if i != 2 && w.bit != Bit::Toggle {
                    let key = name.to_ascii_lowercase();
                    let native = matches!(w.bit, Bit::Momentary(_));
                    let pulse = high && matches!(role, Some((_, "pulse", _)));
                    let final_write = last[i][&key];
                    let cleared = final_write.bit == Bit::Set(!high) && !final_write.conditional;
                    if !cleared && (native || high && role.is_some()) {
                        if let Some(r) = last[2].get(&key) {
                            let reason = if r.bit != Bit::Set(!high) {
                                Some("release may restore the pressed level")
                            } else if native {
                                None
                            } else if r.conditional {
                                Some("the release write is conditional")
                            } else if indicators.is_some() && (p.leaves_panel || phases[1].leaves_panel) {
                                Some("navigation may remove the switch before release")
                            } else {
                                None
                            };
                            if let Some(reason) = reason {
                                self.issues.insert((
                                    99118,
                                    format!("{label}: '{name}' may retain its pressed level because {reason}. Verify the final bit state."),
                                ));
                            }
                        } else if pulse && !native && !w.conditional {
                            self.issues.insert((99119,format!("{label}: pulse-like '{name}' is set without a matching clear on release. Verify PLC reset or use a momentary operation.")));
                        }
                    }
                }
                if !high && !selector {
                    continue;
                }
                let self_gate = high && guard.as_ref().is_some_and(|g| g.eq_ignore_ascii_case(name));
                if self_gate || constant == Some(true) {
                    self.issues.insert((
                        99121,
                        format!(
                            "{label}: interlock '{}' for '{name}' is constant true or tests the asserted bit itself.",
                            guard.as_deref().unwrap()
                        ),
                    ));
                }
                let Some((stem, family, side)) = role else { continue };
                let guarded = guard.is_some() && constant.is_none() && !self_gate;
                if !w.conditional {
                    self.interlocks.entry(name.to_ascii_lowercase()).or_default()[guarded as usize]
                        .get_or_insert_with(|| label.to_string());
                }
                if let Some(fields) = indicators {
                    for (kind, e) in ["Lamp", "Monitor"].into_iter().zip(fields) {
                        let Some(e) = e else { continue };
                        let text = expr_text(e);
                        let opposite = intent(&text).is_some_and(|(s, f, b)| s == stem && f == family && b != side);
                        let reason = if text.eq_ignore_ascii_case(name) {
                            "echoes the request"
                        } else if opposite {
                            "references the opposite command"
                        } else if constant_condition(&text).is_some() {
                            "is constant"
                        } else {
                            continue;
                        };
                        self.issues
                            .insert((99123, format!("{label}: {kind} '{text}' for '{name}' {reason}. Verify independent feedback.")));
                    }
                }
                if !external(db, name) || family == "run" && !side {
                    continue;
                }
                commands.insert(name.clone());
                let location = format!("{name} ({label})");
                if !w.quality && !guarded && !w.conditional {
                    self.quality.insert(location.clone());
                }
                if indicators.is_some_and(|fields| fields.iter().all(Option::is_none)) && !guarded && !w.conditional {
                    self.missing.insert(location);
                }
            }
        }
        // Show the expression as evidence without treating it as a native permission.
        let context = guard.as_deref().map(|g| {
            let compact = g.split_whitespace().collect::<Vec<_>>().join(" ");
            let sample: String = compact.chars().take(160).collect();
            let suffix = if sample.len() < compact.len() { "..." } else { "" };
            format!("{label} [interlock: {sample}{suffix}]")
        });
        self.access.site(context.as_deref().unwrap_or(label), group, &privileged, &commands);
    }
    pub(super) fn report(mut self, mut emit: impl FnMut(u32, String)) {
        self.freshness.report(&mut emit);
        self.sync.report(&mut emit);
        self.access.report(&mut emit);
        for (name, sites) in self.interlocks {
            if let [Some(open), Some(gated)] = sites {
                self.issues.insert((
                    99121,
                    format!("'{name}' has an interlock at {gated} and no equivalent local interlock at {open}. Compare command paths."),
                ));
            }
        }
        for (code, items, detail) in [
            (99122, self.quality, "without a recognized local guard. Verify communication quality handling before command acceptance"),
            (99124, self.missing, "without a switch interlock, lamp or monitor. Check permissives and independent confirmation elsewhere"),
        ] {
            if !items.is_empty() {
                emit(
                    code,
                    format!(
                        "{} external command site(s) {detail}. Examples: {}. PLC logic is outside this audit.",
                        items.len(),
                        items.into_iter().take(5).collect::<Vec<_>>().join(", ")
                    ),
                );
            }
        }
        for (code, msg) in self.issues {
            emit(code, msg)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        objects::{Node, PanelObjects, EMPTY_EXTENSION},
        screens, swx,
        tagdb::Settings,
        validator, vdz_validate,
        widgets::{
            action::touch::{TouchRow, VERSION},
            anim,
            hmi::{ColorBlock, StateColors},
            switch::ButtonSpec,
        },
    };
    fn seed() -> (swx::Cfb, TagDb) {
        let mut c = swx::open_vdz(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let mut db =
            TagDb::parse(swx::stream(&mut c, "/Services/TagDatabase").unwrap(), swx::stream(&mut c, "/Services/NameServer").unwrap())
                .unwrap();
        db.select(0).unwrap();
        db.add_scan_group(9800, "PLC").unwrap();
        db.add_variable(
            "PumpStart",
            "BOOL",
            &Settings {
                source: Some("External".into()),
                scan_group: Some("PLC".into()),
                address: Some("%M1".into()),
                ..Default::default()
            },
        )
        .unwrap();
        (c, db)
    }
    fn button(on_touch: Vec<Op>, on_release: Vec<Op>) -> Switch {
        Switch::button(&ButtonSpec {
            label: None,
            font: None,
            on_touch,
            on_release,
            while_pressed: vec![],
            lamp: None,
            interlock: None,
            visibility: None,
            colors: ColorBlock::own(StateColors::standard(0), StateColors::standard(0)),
            style: "Square03",
            buzzer: false,
        })
    }
    fn set(n: &str) -> Op {
        Op::BitSet(Expr::bit_dest(n))
    }
    fn clear(n: &str) -> Op {
        Op::BitReset(Expr::bit_dest(n))
    }
    fn codes(db: &TagDb, buttons: &[Switch]) -> Vec<u32> {
        let mut a = Audit::default();
        for (i, s) in buttons.iter().enumerate() {
            a.switch(db, &i.to_string(), s)
        }
        let mut results = vec![];
        a.report(|c, _| results.push(c));
        results.sort();
        results
    }
    #[test]
    fn compare_script_switch_and_key_access() {
        use crate::peripherals::function_keys::{FunctionKeyRaw, FunctionKeyStateRaw};
        let (_, db) = seed();
        let streams = crate::validator::access::tests::fixture(false, true, 1, &[]);
        let mut audit = Audit { access: super::super::access::Audit::new(&streams, &[]), ..Default::default() };
        let key = FunctionKeyRaw {
            key_def: 1,
            states: vec![FunctionKeyStateRaw { condition_raw: 0, actions: vec![Action::new(set("PumpStart"), 1)] }],
            interlock_enabled: false,
            interlock_expr: None,
            security_group_id: "Tech".into(),
            hold_delay_enabled: false,
            hold_delay: None,
        };
        audit.key(&db, "Primary key 1", &key);
        let mut b = button(vec![Op::Script { source: "PumpStart.write(1);".into(), compiled: String::new() }], vec![]);
        b.interlock = Some(Expr::cond("Ready"));
        audit.switch(&db, "Run", &b);
        let mut codes = vec![];
        audit.report(|code, msg| {
            if code >= 99125 {
                if code == 99135 {
                    assert!(msg.contains("interlock: Ready"));
                }
                if code == 99133 {
                    assert!(msg.contains("Run") && msg.contains("Primary key 1"))
                }
                codes.push(code)
            }
        });
        assert_eq!(codes, [99133, 99135]);
    }
    #[test]
    fn operator_record_needs_clock_identity_and_live_internal_write() {
        let (_, mut db) = seed();
        db.add_variable("Journal", "STRING", &Settings::default()).unwrap();
        let check = |user: &str, write: &str| {
            let mut phase = Phase::default();
            let code = format!("int time = _Year4.getIntValue() + _Month.getIntValue() + _Day.getIntValue() + _Hour.getIntValue() + _Minutes.getIntValue() + _Seconds.getIntValue(); {user} {write}");
            phase.script(&db, &code, "", false);
            phase.operator_record
        };
        let user = "String who = _UserName.getStringValue();";
        let write = "Journal.write(who + time);";
        assert!(check(user, write));
        assert!(!check("", write));
        assert!(!check(user, "if (false) { Journal.write(who); }"));
    }
    #[test]
    fn close_confirmation_requires_a_positive_interlock() {
        let tag = "Bay_Man_PulsoCierre";
        assert!(close_without_confirmation(tag, "Ready == 1"));
        assert!(close_without_confirmation(tag, "Bay_ConfCierre == 0"));
        assert!(close_without_confirmation(tag, "Bay_ConfCierre == 1 || Ready"));
        assert!(!close_without_confirmation(tag, "(Ready == 1) && Bay_ConfCierre == 1"));
        assert!(!close_without_confirmation("Bay_Trip", ""));
    }
    #[test]
    fn contradictions_respect_phase_equipment_and_delay() {
        let (_, db) = seed();
        let check = |ops| codes(&db, &[button(ops, vec![])]);
        assert_eq!(check(vec![set("P_Marcha"), set("P_Parada"), set("V"), clear("V")]), [99116, 99117]);
        assert!(check(vec![set("A.xCmdFwd"), set("B.xCmdRev"), set("Restart"), set("ReStop")]).is_empty());
        assert!(check(vec![set("V"), Op::Other { kind: k::DELAY, exprs: vec![], strings: vec![] }, clear("V")]).is_empty());
        assert!(check(vec![Op::Decision {
            cond: Expr::cond("Ready"),
            if_true: vec![Action::new(set("V"), 1)],
            if_false: vec![Action::new(clear("V"), 2)]
        }])
        .is_empty());
    }
    #[test]
    fn automatic_and_manual_release() {
        let (_, db) = seed();
        let jog = Expr::bit_dest("M_Jog");
        let mut b = button(vec![Op::BitMomentaryOn(jog.clone()), Op::BitMomentaryOff(Expr::bit_dest("N_Jog"))], vec![]);
        assert!(codes(&db, &[b.clone(), button(vec![set("M_Jog")], vec![clear("M_Jog")])]).is_empty());
        b.on_release.push(Action::new(set("M_Jog"), 3));
        b.while_pressed.push(Action::new(Op::BitToggle(jog), 4));
        assert_eq!(codes(&db, &[b, button(vec![set("M_Jog")], vec![clear("N_Jog")])]), [99118, 99119, 99120]);
    }
    #[test]
    fn manual_release_after_navigation_or_under_condition() {
        let (_, db) = seed();
        let closes = button(vec![set("M_Jog"), Op::PopupClose("-1".into())], vec![clear("M_Jog")]);
        let conditional = button(
            vec![set("P_Pulso")],
            vec![Op::Decision { cond: Expr::cond("Ok"), if_true: vec![Action::new(clear("P_Pulso"), 1)], if_false: vec![] }],
        );
        assert_eq!(codes(&db, &[closes, conditional]), [99118, 99118]);
    }
    #[test]
    fn both_levels_of_a_mode_selector_are_requests() {
        let (_, mut db) = seed();
        let name = "PLC_Auto_Manual";
        db.add_variable(
            name,
            "BOOL",
            &Settings {
                source: Some("External".into()),
                scan_group: Some("PLC".into()),
                address: Some("%M2".into()),
                ..Default::default()
            },
        )
        .unwrap();
        for op in [set(name), clear(name), Op::BitToggle(Expr::bit_dest(name))] {
            assert_eq!(codes(&db, &[button(vec![op], vec![])]), [99122, 99124]);
        }
        assert!(codes(&db, &[button(vec![clear("PumpStart")], vec![])]).is_empty());
    }
    #[test]
    fn monitor_is_not_an_interlock() {
        let (_, db) = seed();
        let mut b = button(vec![set("PumpStart")], vec![]);
        assert_eq!(codes(&db, &[b.clone(), b.clone()]), [99122, 99124]);
        b.monitor = Some(Expr::cond("PumpStart"));
        assert_eq!(codes(&db, &[b.clone()]), [99122, 99123]);
        b.monitor = Some(Expr::cond("Running"));
        let mut gated = b.clone();
        gated.interlock = Some(Expr::cond("Ready"));
        assert_eq!(codes(&db, &[b.clone(), gated.clone()]), [99121, 99122]);
        gated.interlock = Some(Expr::constant("false", ""));
        assert!(codes(&db, &[gated]).is_empty());
        b.interlock = Some(Expr::constant("true", ""));
        assert_eq!(codes(&db, &[b]), [99121, 99122]);
    }
    #[test]
    fn java_uses_built_code_and_does_not_merge_branches() {
        let (_, db) = seed();
        let script = |compiled: &str| Op::Script { source: "PumpStart.write(1);".into(), compiled: compiled.into() };
        assert!(codes(
            &db,
            &[button(
                vec![script("end:{if(TagDB.PumpStart.isDataQualityGood()){TagDB.PumpStart.write(1);}else{TagDB.PumpStart.write(0);}}")],
                vec![]
            )]
        )
        .is_empty());
        assert_eq!(codes(&db, &[button(vec![script(""), clear("PumpStart")], vec![])]), [99116, 99122, 99124]);
    }
    #[test]
    fn touch_operations_and_function_keys() {
        use crate::peripherals::function_keys::{FunctionKeyRaw, FunctionKeyStateRaw};
        let (_, db) = seed();
        let mut a = Audit::default();
        let t = TouchAnimation {
            version: VERSION,
            extent: anim::Extent::DEFAULT,
            reverse: false,
            touch_buzzer: false,
            output_buzzer: false,
            enable_touch: true,
            f_select_version: 1,
            rows: ["M.xCmdFwd", "M.xCmdRev"]
                .into_iter()
                .map(|n| TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::Bit { op: 3, dest: anim::Expr::bit_dest(n) },
                    internal_id: 1,
                })
                .collect(),
        };
        a.touch(&db, "Touch", &t);
        let key = FunctionKeyRaw {
            key_def: 1,
            states: vec![FunctionKeyStateRaw { condition_raw: 1, actions: vec![Action::new(Op::BitToggle(Expr::bit_dest("A")), 1)] }],
            interlock_enabled: false,
            interlock_expr: None,
            security_group_id: String::new(),
            hold_delay_enabled: false,
            hold_delay: None,
        };
        a.key(&db, "Key", &key);
        let mut result = vec![];
        a.report(|c, _| result.push(c));
        assert_eq!(result, [99117, 99120]);
    }
    #[test]
    fn switch_in_both_reports() {
        let (mut c, mut db) = seed();
        for (name, address) in [("PumpReq", "%M2"), ("PumpAck", "%M3")] {
            db.add_variable(
                name,
                "BOOL",
                &Settings {
                    source: Some("External".into()),
                    scan_group: Some("PLC".into()),
                    address: Some(address.into()),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        swx::write_stream(&mut c, "/Services/TagDatabase", &db.b).unwrap();
        swx::write_stream(&mut c, "/Services/NameServer", &db.ns).unwrap();
        let b = button(vec![set("Motor_Start"), set("Motor_Stop"), set("PumpReq")], vec![]);
        let n =
            Node::new_leaf(anim::guid("{347CCED5-5E26-497A-A140-EA017D0272BA}"), "Run", [0, 0, 40, 32], &EMPTY_EXTENSION, &b.to_bytes())
                .unwrap();
        let streams = swx::all_streams(&mut c).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        let p = screens::screens(&streams).into_iter().find(|p| p.group == screens::BASE).unwrap();
        let po = PanelObjects { version: 1, objects: vec![([0; 16], n)], footer: vec![] };
        swx::write_stream(&mut c, &format!("{}/GraphicalObject", p.dir), &po.stream()).unwrap();
        let a = validator::collect_cfb(&mut c, None, None).unwrap();
        let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
        for code in [99163, 99164] {
            assert_eq!(a.diagnostics.iter().filter(|d| d.code == code && d.line.contains("PumpReq")).count(), 1);
            assert_eq!(b.diagnostics.iter().filter(|d| d.code == Some(code) && d.rule == "plc_sync_integrity").count(), 1);
        }
        assert_eq!(a.diagnostics.iter().filter(|d| d.code == 99117 && d.line.contains("Motor_Start")).count(), 1);
        assert_eq!(b.diagnostics.iter().filter(|d| d.code == Some(99117) && d.rule == "command_integrity").count(), 1);
    }
}
