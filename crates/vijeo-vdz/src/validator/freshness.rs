//! Offline evidence of fresh PLC data. A scan rate, an IP check or a valid
//! sample alone never establishes that a PLC counter is still advancing.
use super::{
    communications::{access_kind, groups, Scan},
    flow::{constant_condition, Call},
    java,
    synchronization::{token, Trace},
};
use crate::{
    actions::{StoredAction, Trigger},
    tagdb::TagDb,
};
use std::collections::{BTreeMap as Map, BTreeSet as Set};
type Names = Set<String>;

pub(super) fn heartbeat(name: &str) -> bool {
    ["heartbeat", "watchdog", "vida"].iter().any(|w| token(name, w).is_some())
}
pub(super) fn health(name: &str) -> bool {
    ["commok", "comok", "comm_ok", "com_ok", "plcok", "plc_ok", "online", "conectado", "connected", "fresh", "vidaok"]
        .iter()
        .any(|w| token(name, w).is_some())
}
#[derive(Default)]
pub(super) struct Probe {
    tag: String,
    unchecked: bool,
    change: bool,
    conditional: bool,
    asserted: Names,
    cleared: Names,
    clears_outside_good: Names,
}

// Match a comparison between the sample and an earlier value held in a
// read/write tag. Mere comparisons with zero or an unrelated limit don't count.
fn changes(t: &[&str], tag: &str, reads: &Names, writes: &Names) -> bool {
    let mut origins = Map::new();
    for (i, w) in t.windows(5).enumerate() {
        if w[0] == "=" && w[2] == "." && matches!(w[3], "getIntValue" | "getFloatValue") && w[4] == "(" && i > 0 {
            origins.insert(t[i - 1], w[1].to_ascii_lowercase());
        }
    }
    let origin = |s: &str| origins.get(s).map(String::as_str);
    for (i, w) in t.windows(2).enumerate() {
        if !matches!(w, ["=" | "!", "="]) && w[0] != "-" {
            continue;
        }
        let rhs = if w[0] == "-" { i + 1 } else { i + 2 };
        let left = match &t[..i] {
            [.., v, ".", "getIntValue" | "getFloatValue", "(", ")"] => Some(v.to_ascii_lowercase()),
            [.., v] => origin(v).map(str::to_owned),
            _ => None,
        };
        let right = match &t[rhs..] {
            [v, ".", "getIntValue" | "getFloatValue", "(", ")", ..] => Some(v.to_ascii_lowercase()),
            [v, ..] => origin(v).map(str::to_owned),
            _ => None,
        };
        if let (Some(l), Some(r)) = (left, right) {
            let state = if l == tag {
                r
            } else if r == tag {
                l
            } else {
                continue;
            };
            if state != tag && writes.contains(&state) && reads.contains(&state) {
                return true;
            }
        }
    }
    false
}
pub(super) fn probes(src: &str, built: bool, calls: &[Call], conditional: bool, external: impl Fn(&str) -> bool) -> Vec<Probe> {
    let mut beats = Map::new();
    for c in calls {
        if access_kind(&c.method) == Some(false) && heartbeat(&c.name) && external(&c.name) {
            *beats.entry(c.name.to_ascii_lowercase()).or_insert(false) |= c.unguarded;
        }
    }
    // Multiple possible counters in one script cannot be attributed to
    // a single permission without tracing branches between devices.
    if beats.len() != 1 {
        return beats.into_iter().map(|(tag, unchecked)| Probe { tag, unchecked, conditional, ..Default::default() }).collect();
    }
    let (tag, unchecked) = beats.pop_first().unwrap();
    let Some(raw) = crate::lint::comparison_tokens(src) else { return vec![] };
    let t = java::normalize(&raw, built);
    let mut clears_outside_good = Names::new();
    let (mut reads, mut writes, mut asserted, mut cleared) = (Names::new(), Names::new(), Names::new(), Names::new());
    for c in calls {
        let name = c.name.to_ascii_lowercase();
        match access_kind(&c.method) {
            Some(false) => {
                reads.insert(name);
            }
            Some(true) => {
                writes.insert(name.clone());
                match (c.method.as_str(), c.value.as_deref()) {
                    ("write", Some("1")) => {
                        asserted.insert(name);
                    }
                    ("write", Some("0")) => {
                        if c.good_heartbeat.as_ref() != Some(&tag) {
                            clears_outside_good.insert(name.clone());
                        }
                        cleared.insert(name);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    vec![Probe { change: changes(&t, &tag, &reads, &writes), tag, unchecked, conditional, asserted, cleared, clears_outside_good }]
}

// Sufficient positive terms only. Across alternatives a permit has to be
// mandatory on *every* path. Unknown expressions do not create evidence.
fn required(s: &str, depth: usize) -> Names {
    if depth == 0 || s.is_empty() {
        return Names::new();
    }
    let mut level = 0i32;
    let mut and = None;
    let mut outer = s.starts_with('(') && s.ends_with(')');
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'(' => level += 1,
            b')' => {
                level -= 1;
                if level < 0 {
                    return Names::new();
                }
                if level == 0 && i + 1 < s.len() {
                    outer = false
                }
            }
            b'|' if level == 0 && s[i..].starts_with("||") => {
                let a = required(&s[..i], depth - 1);
                let b = required(&s[i + 2..], depth - 1);
                return a.intersection(&b).cloned().collect();
            }
            b'&' if level == 0 && s[i..].starts_with("&&") => and = Some(i),
            _ => {}
        }
    }
    if level != 0 {
        return Names::new();
    }
    if outer {
        return required(&s[1..s.len() - 1], depth - 1);
    }
    if let Some(i) = and {
        let mut a = required(&s[..i], depth - 1);
        a.extend(required(&s[i + 2..], depth - 1));
        return a;
    }
    let s = s
        .strip_suffix("==1")
        .or_else(|| s.strip_suffix("==true"))
        .or_else(|| s.strip_suffix("!=0"))
        .or_else(|| s.strip_prefix("1=="))
        .or_else(|| s.strip_prefix("true=="))
        .unwrap_or(s);
    if crate::widgets::expr::is_valid_var_path(s) {
        Set::from([s.to_owned()])
    } else {
        Names::new()
    }
}

#[derive(Default)]
struct Device {
    name: String,
    beats: Names,
    alarms: Names,
    monitored: Names,
}
#[derive(Default)]
struct Guard {
    positive: Names,
    mentioned: Names,
}
impl Guard {
    fn parse(raw: &str) -> Self {
        if raw.len() > 4096 || raw.contains(['"', '\'', '?', ':']) {
            return Self::default();
        }
        let Some(words) = crate::lint::comparison_tokens(raw) else { return Self::default() };
        let s = words.concat().to_ascii_lowercase();
        let mentioned =
            s.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '.').filter(|w| !w.is_empty()).map(str::to_owned).collect();
        Self { positive: required(&s, 32), mentioned }
    }
}
#[derive(Default)]
pub(super) struct Audit {
    devices: Map<usize, Device>,
    scans: Map<String, Scan>,
    flags: Names,
    startup: Names,
    alarms: Names,
    periodic: Names,
    sampled: Names,
    sources: Map<String, Set<usize>>,
    writers: Map<String, Names>,
    controls: Map<(String, String), Guard>,
    issues: Set<(u32, String)>,
}
impl Audit {
    pub(super) fn new(db: &TagDb, config: Option<&vijeo_core::TargetConfig>) -> Self {
        let mut a = Self::default();
        let Some(cfg) = config else { return a };
        let groups = groups(cfg);
        if groups.is_empty() {
            return a;
        }
        let equipment: Vec<_> = cfg.drivers.iter().flat_map(|d| d.equipment.iter()).collect();
        for v in db.variables("", true, false) {
            let name = v.name.to_ascii_lowercase();
            if v.source == "Internal" && matches!(v.data_type.as_str(), "BOOL" | "DISCRETE") && health(&v.name) {
                if v.extra.get("InitialValue").is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "enabled" | "true" | "1")) {
                    a.startup.insert(name.clone());
                }
                a.flags.insert(name);
                continue;
            }
            if v.source != "External" || v.extra.contains_key("Reference") {
                continue;
            }
            let Some(scan) = v.extra.get("ScanGroup").and_then(|g| groups.get(&g.to_ascii_lowercase())).copied().flatten() else {
                continue;
            };
            let dev = a.devices.entry(scan.equipment).or_default();
            if dev.name.is_empty() {
                dev.name = equipment[scan.equipment].name.clone()
            }
            if heartbeat(&v.name) {
                dev.beats.insert(name.clone());
            }
            a.scans.insert(name, scan);
        }
        super::alarms::active(db, |name, _, _, _, scan| {
            let key = name.to_ascii_lowercase();
            a.alarms.insert(key.clone());
            if let Some(scan) =
                scan.and_then(|id| db.groups.get("scan")?.get(&id)).and_then(|g| groups.get(&g.to_ascii_lowercase())).copied().flatten()
            {
                if let Some(dev) = a.devices.get_mut(&scan.equipment) {
                    dev.alarms.insert(key);
                }
            }
        });
        a
    }
    pub(super) fn stored(&mut self, label: &str, a: &StoredAction, global: bool, probes: Vec<Probe>, trace: &Trace) {
        let periodic = global && matches!(a.trigger,Trigger::Periodic{frequency,..} if frequency.is_finite() && frequency>0.0);
        let gated = a.interlock.as_deref().is_some_and(|s| !s.trim().is_empty() && constant_condition(s) != Some(true));
        for name in trace.destinations() {
            if self.flags.contains(name) && periodic {
                self.writers.entry(name.to_owned()).or_default().insert(label.to_owned());
            }
            self.check_owner(label, name);
        }
        for p in probes {
            self.observe(label, periodic, gated, p)
        }
    }
    fn check_owner(&mut self, label: &str, name: &str) {
        if self.scans.get(name).is_some_and(|s| self.devices[&s.equipment].beats.contains(name)) {
            self.issues.insert((
                99211,
                format!("{label} writes possible PLC heartbeat '{name}'. Verify ownership and independent freshness evidence."),
            ));
        }
    }
    fn observe(&mut self, label: &str, periodic: bool, gated: bool, p: Probe) {
        let Some(scan) = self.scans.get(&p.tag) else { return };
        let dev = self.devices.get_mut(&scan.equipment).unwrap();
        self.sampled.insert(p.tag.clone());
        if !periodic {
            return;
        }
        self.periodic.insert(p.tag.clone());
        let mut warn = |code, reason: &str| {
            self.issues.insert((code, format!("{label} / '{}': {reason}", p.tag)));
        };
        if p.unchecked {
            warn(99201, "heartbeat sample without a dominating quality check. A cached value may survive disconnection.")
        }
        if !p.change {
            warn(99202, "no sample change comparison against stored state recognized. Valid quality alone cannot detect a frozen counter.")
        }
        if gated || p.conditional {
            warn(99203, "conditional supervision may stop checking while its last permission remains set. Verify the disabled path.")
        }
        for flag in p.asserted.intersection(&self.flags) {
            if !p.cleared.contains(flag) {
                warn(
                    99204,
                    &format!(
                        "'{flag}' can be asserted but no explicit reset was found in the same script. Check stale and invalid samples."
                    ),
                );
            } else if !p.clears_outside_good.contains(flag) {
                warn(
                    99214,
                    &format!("All recognized resets of '{flag}' require good heartbeat quality. Verify revocation after a failed read."),
                );
            } else if !p.unchecked && p.change && !gated && !p.conditional && !scan.unavailable {
                self.sources.entry(flag.clone()).or_default().insert(scan.equipment);
                dev.monitored.insert(flag.clone());
            }
        }
    }
    pub(super) fn control<'a>(&mut self, label: &str, guard: Option<&str>, destinations: impl Iterator<Item = &'a str>) {
        for name in destinations {
            self.check_owner(label, name);
            if self.flags.contains(name) {
                self.issues
                    .insert((99205, format!("{label} writes communication indicator '{name}' from a control. Verify competing writers.")));
            }
            if let Some(scan) = self.scans.get(name) {
                if !self.devices[&scan.equipment].beats.is_empty() || !self.flags.is_empty() {
                    self.controls.entry((label.to_owned(), name.to_owned())).or_insert_with(|| Guard::parse(guard.unwrap_or_default()));
                }
            }
        }
    }
    pub(super) fn report(mut self, emit: &mut impl FnMut(u32, String)) {
        for name in self.sampled.difference(&self.periodic) {
            self.issues.insert((
                99200,
                format!(
                    "'{name}' is read by an action but no global periodic script read was found. Check supervision after panel changes."
                ),
            ));
        }
        for flag in &self.startup {
            self.issues.insert((
                99212,
                format!("Communication indicator '{flag}' starts enabled. Verify inhibition before the first valid sample."),
            ));
        }
        for (flag, writers) in &self.writers {
            if writers.len() > 1 {
                self.issues.insert((
                    99205,
                    format!(
                        "'{flag}' has {} periodic writers including {}. Verify competing health decisions.",
                        writers.len(),
                        writers.first().unwrap()
                    ),
                ));
            }
        }
        let mut groups: Map<(usize, u32), Names> = Map::new();
        for ((label, dest), g) in &self.controls {
            let scan = self.scans[dest];
            let dev = &self.devices[&scan.equipment];
            let flags: Vec<_> = g.positive.intersection(&self.flags).collect();
            let reason = if flags.is_empty() {
                if !g.mentioned.is_disjoint(&self.flags) {
                    Some(99210)
                } else {
                    Some(99206)
                }
            } else if flags.iter().any(|f| self.sources.get(*f).is_some_and(|ids| ids.len() == 1 && ids.contains(&scan.equipment))) {
                None
            } else if flags.iter().any(|f| self.sources.contains_key(*f)) {
                Some(99207)
            } else {
                Some(99208)
            };
            if let Some(code) = reason {
                groups.entry((scan.equipment, code)).or_default().insert(format!("{label} -> {dest}"));
            }
            if let Some(rate) = dev.beats.iter().filter_map(|b| self.scans[b].rate).min() {
                for key in &g.mentioned {
                    if let Some(input) = self.scans.get(key).filter(|s| s.equipment == scan.equipment && s.rate.is_some_and(|r| r > rate)) {
                        groups
                            .entry((scan.equipment, 99209))
                            .or_default()
                            .insert(format!("{label} / {key} ({} ms vs heartbeat {rate} ms)", input.rate.unwrap()));
                    }
                }
            }
        }
        for ((id, code), items) in groups {
            let reason = match code {
                99206 => "without a recognized communication permit in the control interlock",
                99207 => "with a permit linked to different or ambiguous PLC equipment",
                99208 => "with a permit lacking a recognized periodic quality and progress check",
                99209 => "using inputs scanned more slowly than a heartbeat",
                _ => "where a communication flag is mentioned but not required positively on all paths",
            };
            emit(
                code,
                format!(
                    "Equipment '{}': {} control reference(s) {reason}. Verify independent PLC checks. Examples: {}",
                    self.devices[&id].name,
                    items.len(),
                    items.into_iter().take(4).collect::<Vec<_>>().join(", ")
                ),
            );
        }
        for dev in self.devices.values() {
            if dev.alarms.is_empty() || dev.beats.is_empty() {
                continue;
            }
            if dev.monitored.is_disjoint(&self.alarms) {
                let reason = match dev.monitored.first() {
                    None => "no recognized periodic freshness indicator".to_owned(),
                    Some(flag) => format!("no active alarm on inferred local freshness indicators such as '{flag}'"),
                };
                emit(99213, format!(
                    "Equipment '{}': {} external alarm signal(s), {reason}. Verify operator indication when samples stop changing. Example: '{}'.",
                    dev.name, dev.alarms.len(), dev.alarms.first().unwrap()
                ));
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
    use crate::validator::{flow, writes};

    fn setup() -> Audit {
        let mut a = Audit::default();
        for (name, id, ms) in [("plc_vida", 0, 1000), ("cmd", 0, 1000), ("position", 0, 2000), ("remote", 1, 500)] {
            a.scans.insert(name.into(), Scan { equipment: id, rate: Some(ms), ..Default::default() });
            a.devices.entry(id).or_default().name = format!("PLC{id}");
        }
        a.devices.get_mut(&0).unwrap().beats.insert("plc_vida".into());
        a.flags.insert("comok".into());
        a
    }
    fn result(a: Audit) -> Vec<u32> {
        let mut out = vec![];
        a.report(&mut |c, _| out.push(c));
        out.sort();
        out
    }
    fn probe() -> Probe {
        Probe {
            tag: "plc_vida".into(),
            change: true,
            asserted: Names::from(["comok".into()]),
            cleared: Names::from(["comok".into()]),
            clears_outside_good: Names::from(["comok".into()]),
            ..Default::default()
        }
    }
    fn watch() -> Audit {
        let mut a = setup();
        a.observe("A", true, false, probe());
        a
    }
    #[test]
    fn heartbeat_is_a_terminal_token() {
        for s in ["PLC_Vida", "Line.PumpHeartbeat", "Watchdog2"] {
            assert!(heartbeat(s))
        }
        for s in ["actividad", "vidautilidadx", "Vida.Other", "heartbeatdisabled"] {
            assert!(!heartbeat(s))
        }
        assert!(health("Cell_PLC_ComOK"));
        assert!(!health("comokay"));
    }
    #[test]
    fn shared_permission_cannot_identify_one_of_two_counters() {
        let src = "int x=A_Vida.getIntValue(); int y=B_Vida.getIntValue(); ComOK.write(1);";
        let calls = flow::live_calls(src, false, &|_| writes::scalar("INT")).unwrap();
        let results = probes(src, false, &calls, false, |_| true);
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|p| p.asserted.is_empty()));
    }
    #[test]
    fn global_periodic_scope_matters() {
        let mut a = setup();
        a.observe("page", false, false, probe());
        assert_eq!(result(a), [99200]);
        let mut a = watch();
        a.observe("page", false, false, probe());
        assert!(result(a).is_empty());
    }
    #[test]
    fn guarded_counter_and_local_previous_sample() {
        let src="int x=0; if(PLC_Vida.isDataQualityGood()){x=PLC_Vida.getIntValue();} int old=Vida_Ant.getIntValue(); if(x!=old){ComOK.write(1);}else{ComOK.write(0);} Vida_Ant.write(x);";
        for (script, expected) in [
            (src.to_string(), vec![]),
            (src.replace(";} int old", "; int old") + "}", vec![99214]),
            (src.replace("x!=old", "x!=0"), vec![99202]),
            (src.replace("PLC_Vida.isDataQualityGood()", "true"), vec![99201]),
            (src.replace("Vida_Ant.write(x);", ""), vec![99202]),
            (src.replace("ComOK.write(0);", ""), vec![99204]),
        ] {
            let calls = flow::live_calls(&script, false, &|s| {
                let mut v = writes::scalar("INT")?;
                v.external = s == "PLC_Vida";
                Some(v)
            })
            .unwrap();
            let mut p = probes(&script, false, &calls, false, |s| s == "PLC_Vida");
            assert_eq!(p.len(), 1);
            let mut a = setup();
            a.observe("A", true, false, p.pop().unwrap());
            assert_eq!(result(a), expected, "{script}");
        }
    }
    #[test]
    fn gated_or_unchecked_supervisor_does_not_certify_permit() {
        for (p, gated, code) in [
            (probe(), true, 99203),
            (Probe { conditional: true, ..probe() }, false, 99203),
            (Probe { unchecked: true, ..probe() }, false, 99201),
            (Probe { change: false, ..probe() }, false, 99202),
            (Probe { cleared: Names::new(), ..probe() }, false, 99204),
        ] {
            let mut a = setup();
            a.observe("A", true, gated, p);
            a.control("B", Some("ComOK"), ["cmd"].into_iter());
            assert_eq!(result(a), [code, 99208]);
        }
    }
    #[test]
    fn required_on_every_path() {
        for s in ["ComOK", "ComOK == 1 && User >= 1", "(ComOK && A) || (B && ComOK != 0)", "(ComOK == true) && (A || B)", "true == ComOK"] {
            let mut a = watch();
            a.control("B", Some(s), ["cmd"].into_iter());
            assert!(result(a).is_empty(), "{s}");
        }
        for s in ["!ComOK", "ComOK==0", "ComOK || Override", "(ComOK && Ready) || B", "(ComOK==1 || Local) && Ready"] {
            let mut a = watch();
            a.control("B", Some(s), ["cmd"].into_iter());
            assert_eq!(result(a), [99210], "{s}");
        }
        let mut a = watch();
        a.control("B", Some("IP_OK && _UserLevel>=1"), ["cmd"].into_iter());
        assert_eq!(result(a), [99206]);
    }
    #[test]
    fn equipment_and_scan_rates_are_independent() {
        let mut a = watch();
        a.control("A", Some("ComOK && Position==1"), ["cmd", "remote"].into_iter());
        assert_eq!(result(a), [99207, 99209]);
        let mut a = watch();
        a.scans.get_mut("position").unwrap().rate = None;
        a.control("A", Some("ComOK && Position==1"), ["cmd"].into_iter());
        assert!(result(a).is_empty());
    }
    #[test]
    fn competing_writers_and_startup() {
        let mut a = watch();
        a.startup.insert("comok".into());
        a.writers.insert("comok".into(), Names::from(["A".into(), "B".into()]));
        assert_eq!(result(a), [99205, 99212]);
        let mut a = watch();
        a.control("B", None, ["comok"].into_iter());
        assert_eq!(result(a), [99205]);
    }
    #[test]
    fn alarm_must_apply_to_linked_health_signal() {
        for (alarm, expected) in [("comok", vec![]), ("other", vec![99213])] {
            let mut a = watch();
            a.devices.get_mut(&0).unwrap().alarms.insert("external_alarm".into());
            a.alarms.insert(alarm.into());
            assert_eq!(result(a), expected);
        }
    }
    #[test]
    fn heartbeat_is_not_a_command_destination() {
        let mut a = setup();
        a.control("B", None, ["plc_vida"].into_iter());
        assert_eq!(result(a), [99206, 99211]);
    }
    #[test]
    fn control_and_destination_are_deduplicated() {
        let mut a = watch();
        a.control("B", None, ["cmd", "cmd", "internal"].into_iter());
        let mut issues = vec![];
        a.report(&mut |_, s| issues.push(s));
        assert_eq!(issues.len(), 1);
        assert!(issues[0].contains("1 control reference"));
    }
}
