//! Target-local handshake evidence. Tag names are hints, never proof of PLC behavior.
use super::{communications::access_kind, flow::Call};
use crate::{actions::Trigger, tagdb::TagDb, widgets::expr::Expr};
use std::collections::{BTreeMap as Map, BTreeSet as Set};

pub(crate) mod timing;

enum Event {
    Delay(Option<u32>),
    Word(String, String),
    Read(String, bool),
    Write(String, bool, bool, bool),
    Modify(String),
    Boundary,
}
#[derive(Default)]
pub(super) struct Trace {
    events: Vec<Event>,
    copies: Vec<(String, String)>,
}
impl Trace {
    pub(super) fn destinations(&self) -> impl Iterator<Item = &str> {
        self.events.iter().filter_map(|event| match event {
            Event::Word(name, _) | Event::Write(name, ..) | Event::Modify(name) => Some(name.as_str()),
            _ => None,
        })
    }
    pub(super) fn delay(&mut self, ms: Option<u32>) {
        self.events.push(Event::Delay(ms))
    }
    pub(super) fn word(&mut self, name: &str, value: &str) {
        if crate::widgets::expr::is_valid_var_path(value) {
            self.copies.push((value.to_ascii_lowercase(), name.to_ascii_lowercase()));
        }
        if let Some(v) = value.parse::<f64>().ok().filter(|v| v.is_finite()) {
            self.events.push(Event::Word(name.to_ascii_lowercase(), v.to_string()))
        } else {
            self.modify(name)
        }
    }
    pub(super) fn boundary(&mut self) {
        self.events.push(Event::Boundary)
    }
    pub(super) fn bit(&mut self, name: &str, high: bool, momentary: bool) {
        self.events.push(Event::Write(name.to_ascii_lowercase(), high, momentary, false))
    }
    pub(super) fn modify(&mut self, name: &str) {
        self.events.push(Event::Modify(name.to_ascii_lowercase()))
    }
    pub(super) fn read(&mut self, name: &str) {
        self.events.push(Event::Read(name.to_ascii_lowercase(), false))
    }
    pub(super) fn expr(&mut self, e: &Expr) {
        for n in e.referenced_vars() {
            self.read(&n)
        }
    }
    pub(super) fn script(&mut self, calls: &[Call]) {
        let mut region = 0;
        // Getter arguments execute before the enclosing write.
        let mut ordered: Vec<_> = calls.iter().collect();
        ordered.sort_by_key(|c| (c.region, c.end));
        for c in ordered {
            if region != c.region {
                self.boundary();
                region = c.region
            }
            if let Some(src) = &c.copy_from {
                self.copies.push((src.to_ascii_lowercase(), c.name.to_ascii_lowercase()))
            }
            match access_kind(&c.method) {
                Some(false) => self.events.push(Event::Read(c.name.to_ascii_lowercase(), c.polling)),
                Some(true) => {
                    if let ("write", Some(v @ ("0" | "1"))) = (c.method.as_str(), c.value.as_deref()) {
                        self.events.push(Event::Write(c.name.to_ascii_lowercase(), v == "1", false, c.repeating))
                    } else {
                        if let ("write", Some(v)) = (c.method.as_str(), c.value.as_deref()) {
                            self.word(&c.name, v)
                        } else {
                            self.modify(&c.name)
                        }
                    }
                }
                _ => {}
            }
        }
        if region != 0 {
            self.boundary()
        }
    }
}

#[derive(Default)]
struct Pair {
    name: String,
    explicit: bool,
    feedback: Vec<String>,
    aliased: bool,
}
#[derive(Default)]
pub(super) struct Audit {
    units: super::scaling::Units,
    rates: Map<String, (String, u64, bool)>,
    pairs: Map<String, Pair>,
    names: Map<String, String>,
    heartbeats: Set<String>,
    read: Set<String>,
    visual: Set<String>,
    set: Map<String, String>,
    reset: Set<String>,
    written: Map<String, String>,
    issues: Set<(u32, String)>,
}

// Restrict substitutions to a complete token in the final member. Never
// pair similarly named signals belonging to different folders or actuators.
pub(super) fn token(name: &str, word: &str) -> Option<usize> {
    let leaf = name.rsplit('.').next()?;
    let lower = leaf.to_ascii_lowercase();
    lower.match_indices(word).find_map(|(i, _)| {
        let end = i + word.len();
        let left = &leaf[..i];
        let right = &leaf[end..];
        let before = i == 0
            || left.ends_with('_')
            || left.eq_ignore_ascii_case("x")
            || left.eq_ignore_ascii_case("b")
            || (leaf.as_bytes()[i].is_ascii_uppercase() && left.ends_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()));
        let after = right.is_empty() || right.starts_with('_') || right.starts_with(|c: char| c.is_ascii_uppercase() || c.is_ascii_digit());
        (before && after).then_some(name.len() - leaf.len() + i)
    })
}
fn candidates(name: &str) -> Option<(bool, Vec<String>)> {
    let key = name.to_ascii_lowercase();
    for (word, replies) in [
        ("request", &["ack", "acknowledge", "acknowledged", "done", "confirmed"][..]),
        ("req", &["ack", "done"][..]),
        ("solicitud", &["confirmacion", "confirmado", "acuse", "fin"][..]),
        ("pedido", &["confirmacion", "confirmado", "acuse", "fin"][..]),
        ("cmd", &["statcmd", "ack", "done", "fb"][..]),
        ("comando", &["confirmacion", "estado"][..]),
    ] {
        if let Some(i) = token(name, word) {
            let names = replies.iter().map(|s| format!("{}{s}{}", &key[..i], &key[i + word.len()..])).collect();
            return Some((!matches!(word, "cmd" | "comando"), names));
        }
    }
    // Directional aliases such as N2W_Cell_Man_PulsoCierre and N2R_Cell_Posicion.
    for suffix in ["_man_pulsocierre", "_man_pulsoapertura", "_pulsocierre", "_pulsoapertura"] {
        if let Some(prefix) = key.strip_suffix(suffix) {
            let mut names = vec![format!("{prefix}_posicion")];
            if let Some((node, rest)) = prefix.split_once('_') {
                if let Some(n) = node.strip_suffix('w').filter(|s| s.ends_with(|c: char| c.is_ascii_digit())) {
                    names.push(format!("{n}r_{rest}_posicion"));
                }
            }
            return Some((false, names));
        }
    }
    None
}
fn connection(name: &str) -> bool {
    ["connected", "reconnected", "commok", "comok", "conectado", "reconexion"].iter().any(|w| token(name, w).is_some())
}

impl Audit {
    #[cfg(test)]
    fn new(db: &TagDb) -> Self {
        Self::configured(db, None)
    }
    pub(super) fn configured(db: &TagDb, config: Option<&vijeo_core::TargetConfig>) -> Self {
        let groups = config.map(super::communications::groups).unwrap_or_default();
        let mut a = Self::default();
        let mut addresses = Map::new();
        let mut requests = vec![];
        for v in db.variables("", true, false) {
            if let Some(msg) = a.units.register(&v.name, &v.data_type, v.description.as_deref()) {
                a.issues.insert((99184, msg));
            }
            if v.source != "External" {
                continue;
            }
            let key = v.name.to_ascii_lowercase();
            if !v.extra.contains_key("Reference") {
                if let Some(rate) = v
                    .extra
                    .get("ScanGroup")
                    .and_then(|s| groups.get(&s.to_ascii_lowercase()))
                    .copied()
                    .flatten()
                    .filter(|s| !s.unavailable)
                    .and_then(|s| s.rate)
                {
                    a.rates.insert(
                        key.clone(),
                        (v.name.clone(), u64::from(rate), matches!(v.data_type.to_ascii_uppercase().as_str(), "BOOL" | "DISCRETE")),
                    );
                }
            }
            if super::freshness::heartbeat(&v.name) {
                a.heartbeats.insert(key.clone());
            }
            if !matches!(v.data_type.to_ascii_uppercase().as_str(), "BOOL" | "DISCRETE") {
                if a.heartbeats.contains(&key) {
                    a.names.insert(key, v.name);
                }
                continue;
            }
            if let (Some(scan), Some(addr)) = (v.extra.get("ScanGroup"), v.address.as_deref().filter(|s| !s.is_empty())) {
                addresses.insert(key.clone(), (scan.to_ascii_lowercase(), addr.to_ascii_lowercase()));
            }
            if let Some((explicit, list)) = candidates(&v.name) {
                requests.push((key.clone(), explicit, list))
            }
            a.names.insert(key, v.name);
        }
        for (key, explicit, list) in requests {
            let feedback: Vec<_> = list.into_iter().filter(|f| a.names.contains_key(f)).collect();
            if !explicit && feedback.is_empty() {
                continue;
            }
            let aliased = addresses.get(&key).is_some_and(|addr| feedback.iter().any(|f| addresses.get(f) == Some(addr)));
            a.pairs.insert(key.clone(), Pair { name: a.names[&key].clone(), explicit, feedback, aliased });
        }
        a
    }
    pub(super) fn observe(&mut self, expr: &Expr, visual: bool) {
        for name in expr.referenced_vars() {
            self.reference(&name, visual)
        }
    }
    pub(super) fn reference(&mut self, name: &str, visual: bool) {
        let key = name.to_ascii_lowercase();
        if visual {
            self.visual.insert(key);
        } else {
            self.read.insert(key);
        }
    }
    pub(super) fn trace(&mut self, label: &str, trace: &Trace, trigger: Option<&Trigger>, held: bool) {
        self.units.copies(label, &trace.copies, &mut self.issues);
        self.timing(label, trace, trigger);
        if self.pairs.is_empty() && self.heartbeats.is_empty() {
            return;
        }
        let mut active: Option<&str> = None;
        let mut checked = Set::new();
        let mut polls = Set::new();
        let (periodic, restore) = match trigger {
            Some(Trigger::Periodic { .. }) => (true, false),
            Some(Trigger::Conditional { variable, condition }) => {
                self.reference(variable, false);
                (false, condition == "WhenTrue" && connection(variable))
            }
            _ => (false, false),
        };
        for event in &trace.events {
            match event {
                // A branch interrupts the sequence. Keep earlier predicate reads as
                // possible guards against automatic replay within this phase.
                Event::Boundary | Event::Delay(_) => active = None,
                Event::Modify(key) | Event::Word(key, _) => {
                    if self.names.contains_key(key) {
                        self.written.entry(key.clone()).or_insert_with(|| label.into());
                    }
                    if active == Some(key.as_str()) {
                        active = None;
                    }
                }
                Event::Read(key, poll) => {
                    self.read.insert(key.clone());
                    checked.insert(key.as_str());
                    if *poll {
                        polls.insert(key.clone());
                    }
                    if let Some(previous) = active {
                        let p = &self.pairs[previous];
                        if p.feedback.contains(key) && !*poll {
                            self.issues.insert((
                                99165,
                                format!(
                                    "{label}: '{}' read immediately after '{}'. Verify a fresh PLC response before accepting the level.",
                                    self.names[key], p.name
                                ),
                            ));
                        }
                    }
                }
                Event::Write(key, high, momentary, repeated) => {
                    if !self.names.contains_key(key) {
                        continue;
                    }
                    self.written.entry(key.clone()).or_insert_with(|| label.into());
                    let Some(pair) = self.pairs.get(key) else { continue };
                    if !high {
                        self.reset.insert(key.clone());
                        if active == Some(key.as_str()) {
                            active = None
                        }
                        continue;
                    }
                    self.set.entry(key.clone()).or_insert_with(|| label.into());
                    if *momentary {
                        self.reset.insert(key.clone());
                    }
                    if restore {
                        self.issues.insert((
                            99170,
                            format!(
                                "{label}: '{}' asserted when connectivity returns. Verify outstanding requests before replay.",
                                pair.name
                            ),
                        ));
                    }
                    let guarded = pair.feedback.iter().any(|k| checked.contains(k.as_str()));
                    let automatic_retry = *repeated || ((periodic || held) && !guarded && !*momentary);
                    if automatic_retry {
                        self.issues.insert((
                            99166,
                            format!(
                                "{label}: repeated assertion of '{}' is possible. Verify retry limits and duplicate handling.",
                                pair.name
                            ),
                        ));
                    }
                    if let Some(previous) = active {
                        if previous == key {
                            if !automatic_retry {
                                self.issues.insert((99166, format!("{label}: '{}' is asserted twice in one sequence.", pair.name)));
                            }
                        } else if pair.explicit && self.pairs[previous].explicit {
                            self.issues.insert((99168,format!("{label}: '{}' follows '{}' without a recognized completion gate. Verify whether requests may run in parallel.",pair.name,self.pairs[previous].name)));
                        }
                    }
                    active = Some(key.as_str());
                }
            }
        }
        for name in polls {
            if self.pairs.values().any(|p| p.feedback.contains(&name)) {
                self.issues.insert((
                    99167,
                    format!(
                        "{label}: loop polls '{}' without a visible timeout or exit. Check communication loss handling.",
                        self.names[&name]
                    ),
                ));
            }
        }
    }
    pub(super) fn report(mut self, mut emit: impl FnMut(u32, String)) {
        let mut states = Set::new();
        for (key, site) in self.set {
            let pair = &self.pairs[&key];
            let name = &pair.name;
            if pair.feedback.is_empty() {
                self.issues.insert((
                    99162,
                    format!("{site}: no matching external acknowledgement found for '{name}'. Check naming and PLC ownership."),
                ));
            } else if !pair.feedback.iter().any(|f| self.read.contains(f)) {
                let feedback = &self.names[&pair.feedback[0]];
                let visual = pair.feedback.iter().any(|f| self.visual.contains(f));
                if pair.explicit {
                    let hint = if visual { "Only visual use was recognized." } else { "Check independent confirmation." };
                    self.issues
                        .insert((99163, format!("{site}: no action read of candidate acknowledgement '{feedback}' for '{name}'. {hint}")));
                } else {
                    states.insert(format!("{name} / {feedback} ({site})"));
                }
            }
            if pair.explicit && !self.reset.contains(&key) {
                self.issues.insert((99164,format!("{site}: '{name}' is set without a recognized HMI reset. Verify the PLC clears it or the protocol uses a maintained request.")));
            }
            if pair.aliased {
                self.issues.insert((
                    99169,
                    format!(
                        "{site}: '{name}' and candidate feedback share the same address and scan group. Check independent acknowledgement."
                    ),
                ));
            }
            for f in &pair.feedback {
                if let Some(owner) = self.written.get(f) {
                    self.issues.insert((
                        99169,
                        format!("{owner}: HMI writes candidate PLC feedback '{}' for '{name}'. Check signal ownership.", self.names[f]),
                    ));
                }
            }
        }
        if !states.is_empty() {
            self.issues.insert((99171,format!("{} command/state pair(s) inferred by name without a recognized action check. Verify PLC sequencing and timeout handling. Examples: {}",states.len(),states.into_iter().take(5).collect::<Vec<_>>().join(", "))));
        }
        for name in self.heartbeats {
            if !self.read.contains(&name) {
                self.issues.insert((99172,format!("No action read identified for possible heartbeat '{}'. Verify stale data detection in the PLC or other supervision.",self.names[&name])));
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
        swx,
        tagdb::Settings,
        validator::{flow, writes},
    };
    fn project(tags: &[&str]) -> TagDb {
        let mut c = swx::open_vdz(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let mut db =
            TagDb::parse(swx::stream(&mut c, "/Services/TagDatabase").unwrap(), swx::stream(&mut c, "/Services/NameServer").unwrap())
                .unwrap();
        db.select(0).unwrap();
        db.add_scan_group(9800, "PLC").unwrap();
        for (i, name) in tags.iter().enumerate() {
            db.add_variable(
                name,
                "BOOL",
                &Settings {
                    source: Some("External".into()),
                    scan_group: Some("PLC".into()),
                    address: Some(format!("%M{}", i + 10)),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        db
    }
    fn codes(a: Audit) -> Vec<u32> {
        let mut out = vec![];
        a.report(|c, _| out.push(c));
        out
    }
    fn script(db: &TagDb, src: &str) -> Vec<u32> {
        let mut a = Audit::new(db);
        let mut t = Trace::default();
        t.script(&flow::live_calls(src, false, &writes::resolver(db)).unwrap());
        a.trace("Java", &t, None, false);
        codes(a)
    }
    #[test]
    fn nominal_windows() {
        let db = project(&["PumpReq", "PumpAck"]);
        for (delay, expected) in [(Some(99), vec![99173, 99175, 99176]), (Some(100), vec![]), (None, vec![])] {
            let mut a = Audit::new(&db);
            for n in ["PumpReq", "PumpAck"] {
                a.rates.insert(n.to_ascii_lowercase(), (n.into(), 100, true));
            }
            let mut t = Trace::default();
            t.bit("PumpReq", true, false);
            t.delay(Some(20));
            t.delay(delay.map(|ms| ms - 20));
            t.read("PumpAck");
            t.read("PumpReq");
            t.bit("PumpReq", false, false);
            a.trace("Button", &t, None, false);
            assert_eq!(codes(a), expected)
        }
    }
    #[test]
    fn nested_read_precedes_enclosing_write() {
        let db = project(&["Flag"]);
        let mut a = Audit::new(&db);
        a.rates.insert("flag".into(), ("Flag".into(), 100, true));
        let mut t = Trace::default();
        t.script(&flow::live_calls("Flag.write(1-Flag.getIntValue());", false, &writes::resolver(&db)).unwrap());
        a.trace("Toggle", &t, None, false);
        assert!(a.issues.is_empty());
        t.read("Flag");
        a.trace("Readback", &t, None, false);
        assert_eq!(codes(a), [99175]);
    }
    #[test]
    fn sample_visibility_and_boundaries() {
        let mut t = Trace::default();
        t.word("Speed", "10");
        t.delay(Some(15));
        t.word("Speed", "20");
        let mut a = Audit::default();
        a.trace("Unknown scan", &t, None, false);
        assert!(a.issues.is_empty());
        a.rates.insert("speed".into(), ("Speed".into(), 100, false));
        a.trace("Speed", &t, None, false);
        assert_eq!(codes(a), [99174]);
        let mut a = Audit::default();
        let trigger = Trigger::Periodic { frequency: 0.1, scheduling: "Normal".into() };
        t.boundary();
        t.delay(Some(85));
        a.trace("Exclusive", &t, Some(&trigger), false);
        assert!(a.issues.is_empty());
        t.delay(Some(15));
        a.trace("Same branch", &t, Some(&trigger), false);
        assert_eq!(codes(a), [99177]);
    }
    #[test]
    fn scoped_pairs() {
        assert!(candidates("A.ReqMotor.xRun").is_none());
        assert!(candidates("Frequency").is_none());
        assert_eq!(candidates("Line.xCmdFwd").unwrap().1[0], "line.xstatcmdfwd");
        assert!(candidates("N2W_Cell_Man_PulsoCierre").unwrap().1.contains(&"n2r_cell_posicion".into()));
        let db = project(&["PumpReq", "OtherAck", "MotorCmd", "MotorStatCmd", "PLC_Vida"]);
        let mut a = Audit::new(&db);
        let mut t = Trace::default();
        t.bit("PumpReq", true, false);
        t.boundary();
        t.bit("MotorCmd", true, true);
        a.reference("PLC_Vida", true);
        a.trace("Screen", &t, None, false);
        assert_eq!(codes(a), [99162, 99164, 99171, 99172]);
    }
    #[test]
    fn feedback_ownership_and_release() {
        let db = project(&["PumpReq", "PumpAck"]);
        let mut t = Trace::default();
        t.bit("PumpReq", true, true);
        let mut a = Audit::new(&db);
        a.reference("PumpAck", true);
        a.trace("Button", &t, None, false);
        assert_eq!(codes(a), [99163]);
        let mut a = Audit::new(&db);
        a.reference("PumpAck", false);
        a.trace("Button", &t, None, false);
        assert!(codes(a).is_empty());
        assert_eq!(script(&db, "PumpReq.write(1); PumpAck.write(0); PumpReq.write(0);"), [99163, 99169]);
    }
    #[test]
    fn shared_address_and_dynamic_write() {
        let mut db = project(&["PumpReq", "PumpAck"]);
        assert!(script(&db, "PumpReq.write(1); PumpAck.write(PumpReq.getIntValue());").contains(&99169));
        db.add_variable(
            "FillReq",
            "BOOL",
            &Settings {
                source: Some("External".into()),
                scan_group: Some("PLC".into()),
                address: Some("%M12".into()),
                ..Default::default()
            },
        )
        .unwrap();
        db.add_variable(
            "FillAck",
            "BOOL",
            &Settings {
                source: Some("External".into()),
                scan_group: Some("PLC".into()),
                address: Some("%M12".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(script(&db, "FillReq.write(1);").contains(&99169));
    }
    #[test]
    fn waits_and_retries() {
        let db = project(&["PumpReq", "PumpAck"]);
        assert_eq!(script(&db, "PumpReq.write(1); while(PumpAck.getIntValue()==0){PumpReq.write(1);} PumpReq.write(0);"), [99166, 99167]);
        assert!(script(&db, "int i=0; while(PumpAck.getIntValue()==0 && i<3){i++;}").is_empty());
        assert!(script(&db, "while(PumpAck.getIntValue()==0){break;}").is_empty());
        assert!(script(&db, "int retry=0; while(retry++ != PumpAck.getIntValue()){}").is_empty());
        assert!(script(&db, "while(expected == PumpAck.getIntValue()){}").is_empty());
        assert_eq!(script(&db, "while(0 == (PumpAck.getIntValue())){}"), [99167]);
        assert_eq!(script(&db, "PumpReq.write(1); if(PumpAck.getIntValue()!=0){PumpReq.write(0);}"), [99165]);
    }
    #[test]
    fn sequence_boundaries() {
        let db = project(&["PumpReq", "PumpAck", "FillReq", "FillDone"]);
        assert!(script(&db, "PumpReq.write(1); FillReq.write(1);").contains(&99168));
        assert!(!script(&db, "if(PumpAck.getIntValue()==0){PumpReq.write(1);}else{FillReq.write(1);}").contains(&99168));
        assert!(script(&db, "if(false){PumpReq.write(1);}").is_empty());
    }
    #[test]
    fn compiled_zero_index_and_literal_reset() {
        let db = project(&["PumpReq", "PumpAck"]);
        for (src, built) in
            [("PumpReq.write(1); PumpReq.write(0);", false), ("end:{TagDB.PumpReq.write(1,0);TagDB.PumpReq.write(0,0);}", true)]
        {
            let mut t = Trace::default();
            t.script(&flow::live_calls(src, built, &writes::resolver(&db)).unwrap());
            let mut a = Audit::new(&db);
            a.trace("Button", &t, None, false);
            assert_eq!(codes(a), [99163]);
        }
        let mut t = Trace::default();
        t.script(&flow::live_calls("end:{TagDB.PumpReq.write(1,1);}", true, &writes::resolver(&db)).unwrap());
        let mut a = Audit::new(&db);
        a.trace("Button", &t, None, false);
        assert!(codes(a).is_empty());
    }
    #[test]
    fn one_retry_warning_per_repeated_sequence() {
        let db = project(&["PumpReq", "PumpAck"]);
        let mut t = Trace::default();
        t.bit("PumpReq", true, false);
        t.bit("PumpReq", true, false);
        for held in [true, false] {
            let mut a = Audit::new(&db);
            a.trace("Manual", &t, None, held);
            assert_eq!(codes(a), [99163, 99164, 99166]);
        }
    }
    #[test]
    fn automatic_replay() {
        let db = project(&["PumpReq", "PumpAck"]);
        let mut t = Trace::default();
        t.bit("PumpReq", true, false);
        let mut a = Audit::new(&db);
        a.trace("Connection", &t, Some(&Trigger::Conditional { variable: "PLC_CommOK".into(), condition: "WhenTrue".into() }), false);
        a.trace("Periodic", &t, Some(&Trigger::Periodic { frequency: 1.0, scheduling: "Normal".into() }), false);
        assert_eq!(codes(a), [99163, 99164, 99166, 99170]);
        let mut a = Audit::new(&db);
        let mut t = Trace::default();
        t.script(&flow::live_calls("if(PumpAck.getIntValue()==0){PumpReq.write(1);}", false, &writes::resolver(&db)).unwrap());
        a.trace("Gated", &t, Some(&Trigger::Periodic { frequency: 1.0, scheduling: "Normal".into() }), false);
        assert_eq!(codes(a), [99164]);
    }
}
