//! Offline data logging and traceability. Configured intervals are not measured throughput.
use super::{communications::Scan, flow, writes};
use crate::{
    actions::{expr_text, strip_tag_links},
    tagdb::{self, prop, Prop, TagDb},
    widgets::{
        action::{Action, Op},
        expr::is_valid_var_path,
        trend::TrendGraph,
    },
};
use std::collections::{BTreeMap as Map, BTreeSet as Set};
use vijeo_core::{DataLogGroup, DataLoggingReport};

type Emit<'a> = dyn FnMut(u32, &str, String) + 'a;
fn link(props: &[Prop]) -> Option<u32> {
    props.iter().find(|p| p.id == prop::LOGGING_GROUP)?.int().filter(|id| *id != 0)
}
fn bindings(db: &TagDb) -> Map<String, u32> {
    let mut out = Map::new();
    for v in &db.vars {
        if let Some(id) = link(&v.props) {
            out.insert(v.name.to_ascii_lowercase(), id);
        }
        let Some(ty) = db.declared_type(&v.name).and_then(|c| db.data_type(c)) else { continue };
        if ty.members.is_empty() {
            continue;
        }
        for e in db.elements(v) {
            if let Some(id) = link(&e.props) {
                if let Some((_, member, _)) = ty.members.iter().find(|m| m.0 == e.index) {
                    out.insert(format!("{}.{member}", v.name).to_ascii_lowercase(), id);
                }
            }
        }
    }
    out
}
fn group_name(db: &TagDb, id: u32) -> Option<String> {
    Some(db.groups.get("logging")?.get(&id)?.to_ascii_lowercase())
}

fn report(streams: &Map<String, Vec<u8>>) -> Result<Option<DataLoggingReport>, String> {
    streams
        .iter()
        .find(|(p, _)| p.ends_with("/DataLogging/DataLoggingStream"))
        .map(|(_, b)| crate::subsystems::parse_data_logging(b))
        .transpose()
}
pub(crate) fn direct(raw: &str) -> Option<String> {
    let clean = strip_tag_links(raw).replace('$', "");
    let s = clean.trim();
    let s = s.strip_prefix('(').and_then(|v| v.strip_suffix(')')).unwrap_or(s).trim();
    let s = s.strip_prefix("TagDB.").unwrap_or(s);
    let s = s.strip_suffix("!= 0").or_else(|| s.strip_suffix("!=0")).unwrap_or(s).trim_end();
    let s = [".getIntValue()", ".getFloatValue()", ".getIntValue(0)", ".getFloatValue(0)"]
        .iter()
        .find_map(|suffix| s.strip_suffix(suffix))
        .unwrap_or(s);
    is_valid_var_path(s).then(|| s.to_owned())
}
fn valid_clock(s: &str) -> bool {
    s.split_once(':').is_some_and(|(h, m)| h.parse::<u8>().is_ok_and(|v| v < 24) && m.parse::<u8>().is_ok_and(|v| v < 60))
}
fn check_group(db: &TagDb, g: &DataLogGroup, emit: &mut Emit) {
    let owner = &g.name;
    if !g.deviation.is_finite()
        || g.deviation < 0.
        || !matches!(g.sampling_type.as_str(), "Periodic" | "Trigger")
        || g.sampling_type == "Periodic" && g.interval_seconds == 0
    {
        emit(99150, owner, "Invalid sampling type, periodic interval or deadband. Verify collection settings.".into())
    }
    if !(10..=1000).contains(&g.ram_records)
        || matches!(g.storage_type.as_str(), "SRAM" | "SRAMANDFILE") && g.ram_records > 300
        || !matches!(g.storage_type.as_str(), "DRAM" | "SRAM" | "FILE" | "SRAMANDFILE")
        || g.storage_type == "SRAMANDFILE"
            && (!(1..=999).contains(&g.num_files_to_keep)
                || g.file_limit == "Days" && !(1..=1825).contains(&g.num_days)
                || !matches!(g.file_limit.as_str(), "Days" | "Records"))
    {
        emit(
            99151,
            owner,
            format!(
                "Check storage and rotation settings ({} records, {}, {} days, {} files).",
                g.ram_records, g.storage_type, g.num_days, g.num_files_to_keep
            ),
        )
    }
    if g.sampling_type != "Trigger" {
        return;
    }
    let trigger = g.trigger_variable.as_deref().unwrap_or_default();
    if flow::constant_condition(trigger).is_some()
        || !matches!(g.trigger_condition.as_deref(), Some("WhenTrue" | "WhenFalse" | "OnDataChange"))
    {
        emit(99155, owner, "Constant logging trigger or unknown trigger condition. Check whether an edge is possible.".into())
    }
    let source = direct(trigger);
    let status = g.status_variable.as_deref().and_then(direct);
    for (role, name) in [("trigger", source.as_ref()), ("status", status.as_ref())] {
        let Some(name) = name else { continue };
        if let Some(code) = db.declared_type(name) {
            if !matches!(tagdb::simple_type(code), Some("BOOL" | "INT" | "UINT" | "DINT" | "UDINT" | "Integer"))
                || role == "status" && writes::read_only(name)
            {
                emit(99155, owner, format!("Invalid {role} '{name}'. Check integer or BOOL type and status write permissions."))
            }
        }
    }
    if let (Some(t), Some(s)) = (source, status) {
        if t.eq_ignore_ascii_case(&s) {
            emit(99155, owner, format!("Trigger and completion status share '{s}'. Check for self-triggering."))
        }
    }
}

pub(super) fn configuration(
    db: &TagDb,
    target: &str,
    streams: &Map<String, Vec<u8>>,
    scans: &Map<String, Scan>,
    emit: &mut Emit,
) -> Vec<String> {
    // Recovery already reports an undecodable stream.
    let Ok(log) = report(streams) else { return vec![] };
    let mut groups = Map::new();
    let mut notes = vec![];
    let mut status = Map::new();
    if let Some(log) = &log {
        if !valid_clock(&log.flush_time) || !valid_clock(&log.start_of_day) {
            emit(99150, "Data Logging", "Invalid flush or start-of-day time.".into())
        }
        for g in &log.groups {
            let key = g.name.to_ascii_lowercase();
            if key.trim().is_empty() || groups.insert(key, g).is_some() {
                emit(99149, "Data Logging", format!("Empty or duplicate group name '{}'.", g.name))
            }
            check_group(db, g, emit);
            if let Some(name) = g.status_variable.as_deref().and_then(direct) {
                if let Some(prev) = status.insert(name.to_ascii_lowercase(), &g.name) {
                    emit(99155, &g.name, format!("Completion status '{name}' also belongs to '{prev}'."))
                }
            }
        }
    }
    let mut members: Map<String, Vec<String>> = Map::new();
    let mut missing: Map<u32, Vec<String>> = Map::new();
    for (name, id) in bindings(db) {
        match group_name(db, id) {
            Some(key) if groups.contains_key(&key) => members.entry(key).or_default().push(name),
            _ => missing.entry(id).or_default().push(name),
        }
    }
    for (id, names) in missing {
        emit(
            99149,
            "Data Logging",
            format!(
                "Logging group ID {id} cannot be resolved in both TagDatabase and DataLoggingStream for {} variable(s), including '{}'.",
                names.len(),
                names[0]
            ),
        )
    }
    for (key, g) in groups {
        let vars = members.remove(&key).unwrap_or_default();
        let mut slow = vec![];
        let mut uncertain = vec![];
        let mut suppressed = vec![];
        let interval = u64::from(g.interval_seconds);
        let periodic = g.sampling_type == "Periodic" && interval > 0;
        let mut external = 0;
        for v in &vars {
            if super::communications::external(db, v) {
                external += 1;
                match scans.get(v) {
                    Some(s) if s.unavailable || s.rate.is_none() => uncertain.push(v.clone()),
                    None => uncertain.push(v.clone()),
                    Some(s) if periodic && s.rate.is_some_and(|ms| u64::from(ms) > interval * 1000) => {
                        slow.push(format!("{v} ({} ms)", s.rate.unwrap()))
                    }
                    _ => {}
                }
            }
            if g.deviation > 0. && g.deviation.is_finite() {
                let span = db.declared_type(v).and_then(tagdb::simple_type).and_then(|t| {
                    if t == "BOOL" {
                        Some(1.)
                    } else {
                        tagdb::int_bounds_f64(t).map(|(a, b)| b - a)
                    }
                });
                if span.is_some_and(|s| f64::from(g.deviation) >= s) {
                    suppressed.push(v.clone())
                }
            }
        }
        for (code, affected, detail) in [
            (99152, slow, "logging is faster than the configured scan. Samples may repeat"),
            (99153, uncertain, "external data has an unresolved scan rate or unavailable endpoint. Check quality and gaps"),
            (99154, suppressed, "deadband covers the entire type range. Changes may never be recorded"),
        ] {
            if !affected.is_empty() {
                emit(
                    code,
                    &g.name,
                    format!(
                        "{} variable(s): {detail}. Examples: {}",
                        affected.len(),
                        affected.into_iter().take(5).collect::<Vec<_>>().join(", ")
                    ),
                )
            }
        }
        let mut note = format!(
            "{target} | History '{}' | {} bound variables, {external} external. {} records in {}.",
            g.name,
            vars.len(),
            g.ram_records,
            g.storage_type
        );
        if vars.is_empty() {
            if periodic {
                note.push_str(&format!(" Configured interval: {interval} s."));
            }
            note.push_str(" No static recording source identified.")
        } else if periodic {
            let seconds = interval * u64::from(g.ram_records);
            note.push_str(&format!(" Every {interval} s. Nominal buffer fill in {seconds} s at one record per sample."));
            if g.deviation > 0. {
                note.push_str(" Deadband can extend this interval.")
            }
            if matches!(g.storage_type.as_str(), "DRAM" | "SRAM") {
                note.push_str(" Oldest records rotate in memory. Verify persistence after loss of power.")
            }
        } else if g.sampling_type == "Trigger" {
            note.push_str(" Triggered collection. Retention depends on event frequency.")
        }
        if g.storage_type == "SRAMANDFILE" && g.file_limit == "Days" {
            note.push_str(&format!(" File settings: {} days per file, {} files per variable.", g.num_days, g.num_files_to_keep))
        }
        notes.push(note)
    }
    notes
}

#[derive(Default)]
pub(super) struct Audit {
    groups: Map<String, DataLogGroup>,
    logged: Map<String, String>,
    status: Map<String, String>,
    issues: Set<(u32, String)>,
    startup: Set<u32>,
}
impl Audit {
    pub(super) fn new(db: &TagDb, streams: &Map<String, Vec<u8>>) -> Self {
        let mut a = Self::default();
        let Ok(Some(log)) = report(streams) else { return a };
        for g in log.groups {
            if let Some(s) = g.status_variable.as_deref().and_then(direct) {
                a.status.insert(s.to_ascii_lowercase(), g.name.clone());
            }
            a.groups.insert(g.name.to_ascii_lowercase(), g);
        }
        for (name, id) in bindings(db) {
            if let Some(k) = group_name(db, id) {
                a.logged.insert(name, k);
            }
        }
        let stream = |suffix: &str| streams.iter().find(|(p, _)| p.ends_with(suffix)).map(|(_, v)| v.as_slice());
        let master = stream("/MasterPanelManagerStream").and_then(|b| crate::screens::MasterPanelManager::parse(b).ok());
        let mut id = stream("/PrimaryTarget/Document").and_then(crate::actions::initial_panel_id);
        while let Some(i) = id {
            if !a.startup.insert(i) {
                break;
            }
            id = master.as_ref().and_then(|m| m.master_of(i))
        }
        a
    }
    pub(super) fn lifecycle(&self, panel: Option<u32>, trigger: &crate::actions::Trigger) -> bool {
        matches!(trigger,crate::actions::Trigger::Event{event} if (panel.is_none()&&matches!(event.as_str(),"OnStartup"|"OnShutdown"))||(event=="OnOpen"&&panel.is_some_and(|i|self.startup.contains(&i))))
    }
    pub(super) fn trend(&mut self, label: &str, t: &TrendGraph) {
        let mut seen = Set::new();
        let mut timings = Set::new();
        for (i, c) in t.channels.iter().enumerate() {
            let Some(name) = c.variable_name() else { continue };
            let key = name.to_ascii_lowercase();
            if !seen.insert(key.clone()) {
                self.issues.insert((99156, format!("{label}: channel {} repeats '{name}'. Check channel mapping.", i + 1)));
            }
            let Some(g) = self.logged.get(&key).and_then(|k| self.groups.get(k)) else { continue };
            if g.sampling_type == "Periodic" {
                timings.insert(format!("{} s", g.interval_seconds));
            } else if g.sampling_type == "Trigger" {
                timings.insert(format!("trigger {}", g.name));
            }
            if matches!(g.storage_type.as_str(), "DRAM" | "SRAM") && t.num_samples > g.ram_records {
                self.issues.insert((99157,format!("{label}: {} displayed samples exceed the {} records in memory for '{}'. Check available history after opening the panel.",t.num_samples,g.ram_records,g.name)));
            }
        }
        if timings.len() > 1 {
            self.issues.insert((
                99156,
                format!(
                    "{label}: mixed sampling schedules ({}). Check time alignment before comparing channels.",
                    timings.into_iter().collect::<Vec<_>>().join(", ")
                ),
            ));
        }
    }
    pub(super) fn script(&mut self, db: &TagDb, label: &str, source: &str, compiled: &str, lifecycle: bool) {
        let built = compiled.trim_start().starts_with("end:");
        let src = if built { compiled } else { source };
        if self.status.is_empty()
            && !["clearAllDataLoggingInMemory", "setDate", "setTime", "flushToStorage", "flushAllDataLogging"]
                .iter()
                .any(|m| src.contains(m))
        {
            return;
        }
        let Some(calls) = flow::live_calls(src, built, &writes::resolver(db)) else { return };
        for call in calls {
            let site = format!("{label} line {}", call.line);
            if !self.status.is_empty() && super::communications::access_kind(&call.method) == Some(true) {
                self.writer(&call.name, &site);
            }
            match (call.name.as_str(), call.method.as_str()) {
                ("Sys", "clearAllDataLoggingInMemory") if !lifecycle => {
                    self.issues.insert((99158,format!("{site}: clears all in-memory logging records. Verify pending data has been saved and the clear is intentional.")));
                }
                ("Sys", "setDate" | "setTime") if !self.logged.is_empty() => {
                    self.issues.insert((
                        99159,
                        format!(
                            "{site}: Sys.{} can shift logged timestamps. Check missing or repeated intervals and time synchronization.",
                            call.method
                        ),
                    ));
                }
                ("Sys", "flushAllDataLogging") if !self.groups.is_empty() && self.groups.values().all(|g| matches!(g.storage_type.as_str(), "DRAM" | "SRAM")) => {
                    self.issues.insert((99160, format!("{site}: flushAllDataLogging has no configured file-backed group.")));
                }
                (name, "flushToStorage") if db.declared_type(name).is_some() => {
                    let problem = match self.logged.get(&name.to_ascii_lowercase()).and_then(|k| self.groups.get(k)) {
                        Some(g) if matches!(g.storage_type.as_str(), "DRAM" | "SRAM") => Some("has memory-only storage"),
                        None if !self.groups.is_empty() => Some("has no resolved logging group"),
                        _ => None,
                    };
                    if let Some(reason) = problem {
                        self.issues.insert((99160, format!("{site}: flushToStorage on '{name}' {reason}. Verify persistence.")));
                    }
                }
                _ => {}
            }
        }
    }
    pub(super) fn ops(&mut self, db: &TagDb, label: &str, ops: &[Action], lifecycle: bool) {
        for a in ops {
            match &a.op {
                Op::Script { source, compiled } => self.script(db, label, source, compiled, lifecycle),
                Op::BitSet(e)
                | Op::BitReset(e)
                | Op::BitToggle(e)
                | Op::BitMomentaryOn(e)
                | Op::BitMomentaryOff(e)
                | Op::WordSet { dest: e, .. }
                | Op::WordAdd { dest: e, .. }
                | Op::WordSubtract { dest: e, .. }
                    if !self.status.is_empty() =>
                {
                    self.writer(&expr_text(e), label)
                }
                Op::Decision { cond, if_true, if_false } => {
                    let known = flow::constant_condition(&expr_text(cond));
                    if known != Some(false) {
                        self.ops(db, label, if_true, lifecycle)
                    }
                    if known != Some(true) {
                        self.ops(db, label, if_false, lifecycle)
                    }
                }
                _ => {}
            }
        }
    }
    pub(super) fn writer(&mut self, name: &str, site: &str) {
        if let Some(g) = self.status.get(&name.to_ascii_lowercase()) {
            self.issues.insert((
                99161,
                format!("{site}: action also writes logging status '{name}' for '{g}'. Verify completion and reset sequencing."),
            ));
        }
    }
    pub(super) fn report(self, mut emit: impl FnMut(u32, String)) {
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
        validator, vdz_validate,
        widgets::{bin::Writer, expr::Expr, shapes::Color, trend::TrendChannel},
    };
    fn seed() -> (swx::Cfb, TagDb) {
        let mut c = swx::open_vdz(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let mut db =
            TagDb::parse(swx::stream(&mut c, "/Services/TagDatabase").unwrap(), swx::stream(&mut c, "/Services/NameServer").unwrap())
                .unwrap();
        db.select(0).unwrap();
        db.add_scan_group(9800, "PLC").unwrap();
        db.add_variable(
            "Flag",
            "BOOL",
            &Settings {
                source: Some("External".into()),
                scan_group: Some("PLC".into()),
                address: Some("%M1".into()),
                ..Default::default()
            },
        )
        .unwrap();
        db.add_variable("Temp", "REAL", &Settings::default()).unwrap();
        db.groups.entry("logging").or_default().insert(1999, "Log".into());
        db.vars.iter_mut().find(|v| v.name == "Flag").unwrap().props.push(Prop::u32_value(prop::LOGGING_GROUP, 0x14, 1999));
        (c, db)
    }
    fn streams(interval: u32, ram: u16, deadband: f32) -> Map<String, Vec<u8>> {
        let mut w = Writer::new();
        w.u8(6);
        w.u32(0);
        w.u8(1);
        w.bstr("Log");
        w.u8(0);
        w.f32(deadband);
        w.u32(interval);
        w.u8(2);
        w.u16(ram);
        w.u8(0);
        w.u16(7);
        w.u16(10);
        w.u8(0);
        w.u32(0x1ced50da);
        w.bytes(&[0; 14]);
        Map::from([("/DataLogging/DataLoggingStream".into(), w.o)])
    }
    fn codes(a: Audit) -> Vec<u32> {
        let mut out = vec![];
        a.report(|c, _| out.push(c));
        out
    }
    #[test]
    fn sampling_scan_quality_and_deadband() {
        let (_, db) = seed();
        for (rate, expected) in [(Some(2000), vec![99152, 99154]), (Some(1000), vec![99154]), (None, vec![99153, 99154])] {
            let scans = Map::from([("flag".into(), Scan { rate, unavailable: false, ..Default::default() })]);
            let mut out = vec![];
            let n = configuration(&db, "HMI", &streams(1, 100, 1.), &scans, &mut |c, _, _| out.push(c));
            assert_eq!(out, expected);
            assert!(n[0].contains("100 s"));
        }
    }
    #[test]
    fn invalid_storage_clock_and_dangling_links() {
        let (_, db) = seed();
        let mut out = vec![];
        configuration(&db, "HMI", &Map::new(), &Map::new(), &mut |c, _, _| out.push(c));
        assert_eq!(out, [99149]);
        out.clear();
        configuration(&db, "HMI", &streams(0, 0, 0.), &Map::new(), &mut |c, _, _| out.push(c));
        assert_eq!(out, [99150, 99151, 99153]);
        assert!(valid_clock("23:59"));
        assert!(!valid_clock("24:00"));
    }
    #[test]
    fn triggers_types_aliases_and_status_writers() {
        let (_, db) = seed();
        let mut g = report(&streams(0, 100, 0.)).unwrap().unwrap().groups.remove(0);
        g.sampling_type = "Trigger".into();
        g.trigger_condition = Some("WhenTrue".into());
        g.trigger_variable = Some("TagDB.Flag.getIntValue()".into());
        g.status_variable = Some("Flag".into());
        let mut out = vec![];
        check_group(&db, &g, &mut |c, _, _| out.push(c));
        assert_eq!(out, [99155]);
        g.status_variable = None;
        check_group(&db, &g, &mut |_, _, m| panic!("{m}"));
        g.trigger_variable = Some("Temp".into());
        check_group(&db, &g, &mut |c, _, _| out.push(c));
        assert_eq!(out, [99155, 99155]);
        let mut a = Audit::default();
        a.status.insert("flag".into(), "Log".into());
        a.writer("flag", "Global");
        assert_eq!(codes(a), [99161]);
    }
    #[test]
    fn trend_schedules_memory_and_hidden_channels() {
        let (_, db) = seed();
        let mut a = Audit::new(&db, &streams(2, 100, 0.));
        a.groups.get_mut("log").unwrap().storage_type = "SRAM".into();
        let mut g = a.groups["log"].clone();
        g.interval_seconds = 5;
        g.storage_type = "SRAMANDFILE".into();
        a.groups.insert("slow".into(), g);
        a.logged.insert("temp".into(), "slow".into());
        let mut t = TrendGraph::default_trend(320, 240);
        t.num_samples = 120;
        t.channels = vec![TrendChannel::active("Flag", Color::BLACK, 1., 0., 1.), TrendChannel::active("Temp", Color::BLACK, 1., 0., 10.)];
        t.channels[1].enabled = 0;
        a.trend("Graph", &t);
        assert_eq!(a.issues.len(), 1);
        t.channels[1].enabled = 1;
        a.trend("Graph", &t);
        assert_eq!(codes(a), [99156, 99157]);
    }
    #[test]
    fn clear_flush_and_clock_follow_live_java() {
        let (_, db) = seed();
        let mut a = Audit::new(&db, &streams(1, 100, 0.));
        a.script(&db, "Btn", "if(false){Sys.clearAllDataLoggingInMemory();} Flag.flushToStorage();", "", false);
        a.script(&db, "Startup", "Sys.clearAllDataLoggingInMemory();", "", true);
        a.script(&db, "Btn", "Sys.clearAllDataLoggingInMemory();", "end:{Sys.flushAllDataLogging();}", false);
        assert!(a.issues.is_empty());
        a.script(&db, "Btn", "Sys.clearAllDataLoggingInMemory(); Sys.setTime(1,2,3); Temp.flushToStorage();", "", false);
        assert_eq!(codes(a), [99158, 99159, 99160]);
    }
    #[test]
    fn dead_native_branch_is_ignored() {
        let (_, db) = seed();
        let mut a = Audit::new(&db, &streams(1, 100, 0.));
        let clear = Op::Script { source: "Sys.clearAllDataLoggingInMemory();".into(), compiled: String::new() };
        let op = Op::Decision { cond: Expr::constant("false", ""), if_true: vec![Action::new(clear, 1)], if_false: vec![] };
        a.ops(&db, "Switch", &[Action::new(op, 2)], false);
        assert!(codes(a).is_empty());
    }
    #[test]
    fn rotation_limits_only_apply_to_selected_mode() {
        let (_, db) = seed();
        let mut g = report(&streams(1, 300, 0.)).unwrap().unwrap().groups.remove(0);
        g.num_days = 1825;
        g.num_files_to_keep = 999;
        check_group(&db, &g, &mut |_, _, m| panic!("{m}"));
        g.num_days = 1826;
        let mut codes = vec![];
        check_group(&db, &g, &mut |c, _, _| codes.push(c));
        assert_eq!(codes, [99151]);
        g.file_limit = "Records".into();
        check_group(&db, &g, &mut |_, _, m| panic!("{m}"));
        g.num_files_to_keep = 1000;
        check_group(&db, &g, &mut |c, _, _| codes.push(c));
        assert_eq!(codes, [99151, 99151]);
    }
    #[test]
    fn status_writes_skip_dead_branches() {
        let (_, db) = seed();
        let mut a = Audit::default();
        a.status.insert("flag".into(), "Log".into());
        a.script(&db, "Test", "if(false){Flag.write(1);}", "", false);
        assert!(a.issues.is_empty());
        a.ops(&db, "Button", &[Action::new(Op::BitReset(Expr::bit_dest("Flag")), 1)], false);
        a.script(&db, "Test", "Flag.write(1);", "", false);
        assert_eq!(codes(a), [99161, 99161]);
    }
    #[test]
    fn trigger_status_alias_in_real_group() {
        assert_eq!(direct(&Expr::cond("Flag").compiled).as_deref(), Some("Flag"));
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/cosas/cosas.SwxCF");
        if !p.is_file() {
            return;
        }
        let mut c = swx::open_swx(&p).unwrap();
        let a = validator::collect_cfb(&mut c, None, None).unwrap();
        let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
        assert_eq!(a.diagnostics.iter().filter(|d| d.code == 99155 && d.line.contains("share 'sada'")).count(), 1);
        assert_eq!(
            b.diagnostics
                .iter()
                .filter(|d| d.code == Some(99155) && d.rule == "history_integrity" && d.message.contains("share 'sada'"))
                .count(),
            1
        );
    }
    #[test]
    fn serialized_logging_in_both_validators() {
        let (mut c, _) = seed();
        let path = swx::all_streams(&mut c)
            .into_iter()
            .map(|(p, _)| p.replace('\\', "/"))
            .find(|p| p.ends_with("/DataLogging/DataLoggingStream"))
            .unwrap();
        swx::write_stream(&mut c, &path, &streams(0, 0, 0.)["/DataLogging/DataLoggingStream"]).unwrap();
        let a = validator::collect_cfb(&mut c, None, None).unwrap();
        let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
        for code in [99150, 99151] {
            assert_eq!(a.diagnostics.iter().filter(|d| d.code == code).count(), 1);
            assert_eq!(b.diagnostics.iter().filter(|d| d.code == Some(code) && d.rule == "history_integrity").count(), 1);
        }
    }
}
