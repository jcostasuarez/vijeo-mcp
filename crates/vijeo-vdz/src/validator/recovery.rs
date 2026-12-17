//! Offline restart audit. Never assume that a download restores retained data,
//! that the initial page opens only once, or that a PLC is ready at startup.
use super::{communications, conflicts, flow, writes};
use crate::{
    actions::{self, native_kind as k, StoredAction, Trigger},
    screens::{self, ScreenFile},
    swx,
    tagdb::{prop, Prop, TagDb},
    widgets::action::{Action, Op},
};
use std::collections::{BTreeMap as Map, BTreeSet as Set};
type Emit<'a> = dyn FnMut(u32, &str, String) + 'a;

#[derive(Default, Clone, Copy)]
struct Tag {
    retained: bool,
    initial: bool,
    external: bool,
}
fn number(props: &[Prop], id: u32) -> Option<u32> {
    props.iter().find(|p| p.id == id)?.int()
}
fn tag(props: &[Prop], parent: Tag) -> Tag {
    Tag {
        retained: number(props, prop::RETENTIVE).map_or(parent.retained, |n| n != 0),
        initial: props.iter().any(|p| p.id == prop::INITIAL),
        external: parent.external
            || props.iter().any(|p| p.id == prop::SCAN_GROUP)
            || number(props, prop::EXTERNAL).is_some_and(|n| n != 0),
    }
}
fn inventory(db: &TagDb, emit: &mut Emit) -> Map<String, Tag> {
    let mut tags = Map::new();
    let mut add = |name: &str, props: &[Prop], system: bool, parent: Tag| {
        let t = tag(props, parent);
        let key = name.to_ascii_lowercase();
        let recipe = key.starts_with("_recipe") || key.starts_with("_parison");
        if t.retained && (system || recipe || t.external || number(props, prop::INDIRECT).is_some_and(|v| v != 0)) {
            emit(
                99105,
                name,
                "Retentive flag on an external, system, recipe or indirect variable. Verify the actual owner of the saved value.".into(),
            );
        }
        // External tags also carry serialized defaults. That field alone is not
        // evidence of an HMI write to equipment during startup.
        if !system && !recipe && !props.iter().any(|p| p.id == prop::INDIRECT) {
            tags.insert(key, t);
        }
        t
    };
    for v in &db.vars {
        let parent = add(&v.name, &v.props, v.system, Tag::default());
        let Some(ty) = number(&v.props, prop::TYPE).and_then(|n| db.data_type(n)) else { continue };
        for e in db.elements(v) {
            let name = if ty.array.is_some() {
                format!("{}[{}]", v.name, e.index)
            } else if let Some(m) = ty.members.iter().find(|m| m.0 == e.index) {
                format!("{}.{}", v.name, m.1)
            } else {
                continue;
            };
            add(&name, &e.props, v.system, parent);
        }
    }
    tags
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Startup,
    Open,
    Shutdown,
}
#[derive(Default)]
struct Audit {
    tags: Map<String, Tag>,
    reported: Set<(u32, String, String)>,
    reads: Map<String, String>,
    shutdown: Map<String, String>,
    startup: Map<String, (String, String)>,
    opens: Map<String, (String, String)>,
    actions: [usize; 3],
    written: Set<String>,
    early: Map<String, String>,
}
impl Audit {
    fn issue(&mut self, code: u32, owner: &str, key: &str, msg: String, emit: &mut Emit) {
        if self.reported.insert((code, owner.into(), key.into())) {
            emit(code, owner, msg);
        }
    }
    fn lookup(&self, key: &str) -> Option<Tag> {
        self.tags.get(key).or_else(|| self.tags.get(key.split_once('[')?.0)).copied()
    }
    fn read(&mut self, name: &str, phase: Phase, owner: &str) {
        if phase == Phase::Shutdown {
            return;
        }
        let key = name.to_ascii_lowercase();
        if self.lookup(&key).is_some_and(|t| !t.external && !t.retained) {
            if !self.written.contains(&key) && !self.tags.get(&key).is_some_and(|t| t.initial) {
                self.early.entry(key.clone()).or_insert_with(|| owner.to_owned());
            }
            self.reads.entry(key).or_insert_with(|| owner.to_owned());
        }
    }
    fn write(&mut self, name: &str, value: Option<String>, phase: Phase, owner: &str, unguarded: bool, emit: &mut Emit) {
        let key = name.to_ascii_lowercase();
        if (key.starts_with("_recipecontrol") || key.starts_with("_parisoncontrol")) && key.ends_with(".operation") {
            if value.as_deref() != Some("0") {
                self.issue(
                    99113,
                    owner,
                    &key,
                    format!("Recipe command '{name}' may run during a lifecycle event. Verify selection, readiness and completion status."),
                    emit,
                );
            }
            return;
        }
        let Some(t) = self.lookup(&key) else { return };
        if phase == Phase::Shutdown {
            if !t.retained && !t.external {
                self.shutdown.insert(key, owner.to_owned());
            }
            return;
        }
        if t.external {
            if unguarded {
                self.issue(
                    99110,
                    owner,
                    &key,
                    format!("Startup write to external '{name}' without a recognized quality guard. Check communication readiness."),
                    emit,
                );
            }
            return;
        }
        if t.retained {
            self.issue(
                99107,
                owner,
                &key,
                format!("Writing '{name}' may replace its restored value. Verify the initialization condition."),
                emit,
            );
        }
        self.written.insert(key.clone());
        if let Some(value) = value {
            let writes = if phase == Phase::Startup { &mut self.startup } else { &mut self.opens };
            writes.insert(key, (owner.to_owned(), value));
        }
    }
    fn ops(&mut self, db: &TagDb, list: &[Action], phase: Phase, owner: &str, emit: &mut Emit) {
        for (i, a) in list.iter().enumerate() {
            let at = format!("{owner}/op{}", i + 1);
            match &a.op {
                Op::BitSet(e) | Op::BitReset(e) | Op::BitToggle(e) | Op::BitMomentaryOn(e) | Op::BitMomentaryOff(e) => {
                    let value = match &a.op {
                        Op::BitSet(_) => Some("1".into()),
                        Op::BitReset(_) => Some("0".into()),
                        _ => None,
                    };
                    self.write(&actions::expr_text(e), value, phase, &at, true, emit);
                }
                Op::WordSet { dest, value } | Op::WordAdd { dest, value } | Op::WordSubtract { dest, value } => {
                    let src = actions::expr_text(value);
                    self.read(&src, phase, &at);
                    for v in value.referenced_vars() {
                        self.read(&v, phase, &at);
                    }
                    let literal = if matches!(a.op, Op::WordSet { .. }) {
                        crate::lint::comparison_tokens(&src).and_then(|raw| conflicts::literal(&super::java::normalize(&raw, false)))
                    } else {
                        None
                    };
                    self.write(&actions::expr_text(dest), literal, phase, &at, true, emit);
                }
                Op::Decision { cond, if_true, if_false } => {
                    for v in cond.referenced_vars() {
                        self.read(&v, phase, &at);
                    }
                    let truth = flow::constant_condition(&cond.raw);
                    if truth != Some(false) {
                        self.ops(db, if_true, phase, &format!("{at}/true"), emit);
                    }
                    if truth != Some(true) {
                        self.ops(db, if_false, phase, &format!("{at}/false"), emit);
                    }
                }
                Op::Script { source, compiled } => {
                    let built = compiled.trim_start().starts_with("end:");
                    let src = if built { compiled } else { source };
                    let Some(calls) = flow::live_calls(src, built, &writes::resolver(db)) else {
                        emit(99006, &at, "Restart analysis could not follow this Java control flow.".into());
                        continue;
                    };
                    for c in calls {
                        let site = format!("{at} Java line {}", c.line);
                        match communications::access_kind(&c.method) {
                            Some(true) => {
                                self.write(&c.name, if c.method == "write" { c.value } else { None }, phase, &site, c.unguarded, emit)
                            }
                            Some(false) => self.read(&c.name, phase, &site),
                            None if (c.name == "Sys" && c.method == "clearAllDataLoggingInMemory")
                                || matches!(c.method.as_str(), "clearAll" | "deleteAll" | "grpCountSumClear") =>
                            {
                                self.issue(
                                    99114,
                                    &site,
                                    &c.name,
                                    format!(
                                        "{}.{} may clear logging memory, displayed history or counters. Verify recovery requirements.",
                                        c.name, c.method
                                    ),
                                    emit,
                                );
                            }
                            _ => {}
                        }
                    }
                }
                Op::Other { kind: k::RESTART_RUNTIME | k::EXIT_RUNTIME, .. } if phase != Phase::Shutdown => {
                    emit(
                        99112,
                        &at,
                        "Runtime restart or exit during startup can prevent the initial screen from remaining available.".into(),
                    );
                }
                Op::Other { kind: k::ALARM_CLEAR_ALL | k::ALARM_DELETE_ALL, .. } => {
                    emit(99114, &at, "Lifecycle action clears or deletes alarm summary messages. Check history recovery.".into());
                }
                _ => {}
            }
        }
    }
    fn action(&mut self, db: &TagDb, a: &StoredAction, phase: Phase, scope: &str, emit: &mut Emit) {
        if a.interlock.as_deref().and_then(flow::constant_condition) == Some(false) {
            return;
        }
        self.actions[phase as usize] += 1;
        let owner = format!("{scope} {} #{}", a.trigger.display(), a.index);
        if let Some(e) = &a.interlock_expr {
            for v in e.referenced_vars() {
                self.read(&v, phase, &owner);
            }
        }
        self.ops(db, &a.operations, phase, &owner, emit);
    }
}

pub(super) fn check(
    db: &TagDb,
    target: &vijeo_core::TargetConfig,
    panels: &[ScreenFile],
    streams: &Map<String, Vec<u8>>,
    emit: &mut Emit,
) -> Vec<String> {
    let mut audit = Audit { tags: inventory(db, emit), ..Default::default() };
    let retained = audit.tags.values().filter(|t| t.retained && !t.external).count();
    let family = target.model.as_deref().unwrap_or_default().to_ascii_uppercase();
    if retained > 0 && (family.contains("HMISTO") || family.contains("HMISTU")) {
        emit(
            99106,
            &target.name,
            format!("{retained} retained entries on {family}. Verify simulated SRAM saves and orderly shutdown before power loss."),
        );
    }
    let doc = streams.iter().find(|(p, _)| p.ends_with("/PrimaryTarget/Document")).map(|(_, b)| b.as_slice());
    let delay = doc
        .and_then(swx::read_target_extended_settings)
        .map(|s| format!("{} s", s.startup_delay_seconds))
        .unwrap_or_else(|| "unknown".into());
    match actions::global_actions_raw(streams) {
        Ok(actions) => {
            for a in &actions {
                if let Trigger::Event { event } = &a.trigger {
                    match event.as_str() {
                        "OnStartup" => audit.action(db, a, Phase::Startup, "Global", emit),
                        "OnShutdown" => audit.action(db, a, Phase::Shutdown, "Global", emit),
                        _ => {}
                    }
                }
            }
        }
        Err(_) => emit(99006, &target.name, "Could not decode global restart actions.".into()),
    }
    let mut id = doc.and_then(actions::initial_panel_id);
    let master = streams
        .iter()
        .find(|(p, _)| p.ends_with("/MasterPanelManagerStream"))
        .and_then(|(_, b)| screens::MasterPanelManager::parse(b).ok());
    let mut seen = Set::new();
    while let Some(p) = id {
        if !seen.insert(p) {
            break;
        }
        let Some(panel) = panels.iter().find(|s| s.id == p && s.group != screens::POPUP) else { break };
        let scope = format!("P{p} {}", panel.name);
        match actions::panel_actions_raw(streams, &panel.dir) {
            Ok(actions) => {
                for a in &actions {
                    if matches!(&a.trigger,Trigger::Event{event} if event=="OnOpen") {
                        audit.action(db, a, Phase::Open, &scope, emit);
                    }
                }
            }
            Err(_) => emit(99006, &scope, "Could not decode initial panel actions.".into()),
        }
        id = master.as_ref().and_then(|m| m.master_of(p));
    }
    for (key, reader) in &audit.early {
        if let Some((writer, _)) = audit.startup.get(key).or_else(|| audit.opens.get(key)) {
            emit(99108,reader,format!("'{key}' has no explicit initial value or retention. A constant assignment appears later at {writer}. Verify initialization order."));
        }
    }
    for (key, (first, x)) in &audit.startup {
        if let Some((second, y)) = audit.opens.get(key) {
            if x != y {
                emit(
                    99109,
                    first,
                    format!("'{key}' receives different startup and initial panel constants ({second}). Check which value should survive."),
                );
            }
        }
    }
    for (key, writer) in &audit.shutdown {
        if let Some(reader) = audit.early.get(key).or_else(|| audit.reads.get(key).filter(|_| !audit.written.contains(key))) {
            emit(
                99111,
                writer,
                format!("Non-retained '{key}' is written on shutdown and read at {reader}. Verify how its last value is restored."),
            );
        }
    }
    let mut notes = vec![];
    let [startup, open, shutdown] = audit.actions;
    let mut note=format!("{} | Restart: {startup} OnStartup, {open} initial OnOpen, {shutdown} OnShutdown. Startup delay: {delay}. Retained entries: {retained}.",target.name);
    if retained > 0 {
        let names = audit
            .tags
            .iter()
            .filter(|(_, t)| t.retained && !t.external)
            .take(8)
            .map(|(n, _)| db.find_var(n).map_or(n.as_str(), |v| v.name.as_str()))
            .collect::<Vec<_>>();
        note.push_str(&format!(" Examples: {}. Verify first launch after download separately from restart.", names.join(", ")));
    }
    notes.push(note);
    for (path, bytes) in streams.iter().filter(|(p, _)| p.ends_with("/DataLogging/DataLoggingStream")) {
        if let Ok(log) = crate::subsystems::parse_data_logging(bytes) {
            let buffered: Vec<_> = log
                .groups
                .iter()
                .filter(|g| g.ram_records > 0 && matches!(g.storage_type.as_str(), "FILE" | "SRAMANDFILE"))
                .map(|g| format!("{} ({} records)", g.name, g.ram_records))
                .collect();
            if !buffered.is_empty() {
                notes.push(format!(
                    "{} | File logging buffers: {}. Configured flush time: {}. Verify history after an interrupted shutdown.",
                    target.name,
                    buffered.join(", "),
                    log.flush_time
                ));
            }
        } else {
            emit(99006, path, "Could not check logging buffers for restart recovery.".into());
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        tagdb::{ExtraSettings, Settings},
        validator, vdz_validate,
        widgets::expr::Expr,
    };
    use std::path::Path;
    fn seed() -> (swx::Cfb, TagDb) {
        let mut c = swx::open_vdz(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let mut db =
            TagDb::parse(swx::stream(&mut c, "/Services/TagDatabase").unwrap(), swx::stream(&mut c, "/Services/NameServer").unwrap())
                .unwrap();
        db.select(0).unwrap();
        db.add_variable_ext(
            "Saved",
            "INT",
            &Settings { initial_value: Some("5".into()), ..Default::default() },
            &ExtraSettings { retentive: Some(true), ..Default::default() },
        )
        .unwrap();
        db.add_variable("Ready", "BOOL", &Default::default()).unwrap();
        db.add_variable("Mode", "INT", &Default::default()).unwrap();
        db.add_scan_group(9800, "PLC").unwrap();
        db.add_variable(
            "Cmd",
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
    fn script(source: &str) -> Op {
        Op::Script { source: source.into(), compiled: String::new() }
    }
    fn event(name: &str, ops: Vec<Op>) -> StoredAction {
        StoredAction {
            index: 1,
            trigger_id: 1,
            publish_to: 1,
            trigger: Trigger::Event { event: name.into() },
            interlock: None,
            description: None,
            operations: ops.into_iter().enumerate().map(|(i, op)| Action::new(op, i as u32 + 1)).collect(),
            interlock_expr: None,
            trigger_expr: None,
            description_null: true,
            description_raw: None,
            group_name_null: false,
        }
    }
    #[test]
    fn guarded_external_writes_dead_paths_and_compiled_precedence() {
        let (_, db) = seed();
        let mut a = Audit { tags: inventory(&db, &mut |_, _, m| panic!("{m}")), ..Default::default() };
        let e = event(
            "OnStartup",
            vec![
                script("if(false){Saved.write(0);} if(Cmd.isDataQualityGood()){Cmd.write(1);}"),
                script("if(!Cmd.isDataQualityGood())return; Cmd.write(1);"),
                Op::Script { source: "Saved.write(1);".into(), compiled: "end:{TagDB.Cmd.write(1);}".into() },
                Op::BitSet(Expr::bit_dest("Cmd")),
                Op::Decision {
                    cond: Expr::constant("false", ""),
                    if_true: vec![Action::new(Op::BitSet(Expr::bit_dest("Cmd")), 1)],
                    if_false: vec![],
                },
            ],
        );
        let mut out = vec![];
        a.action(&db, &e, Phase::Startup, "Global", &mut |c, p, _| out.push((c, p.to_owned())));
        assert_eq!(out.iter().map(|p| p.0).collect::<Vec<_>>(), [99110, 99110], "{out:?}");
        assert!(out[0].1.contains("op3") && out[1].1.contains("op4"));
    }
    #[test]
    fn initial_values_and_retention_are_compatible() {
        let (mut c, mut db) = seed();
        let mut target = swx::read_targets(&mut c, None).remove(0);
        target.model = Some("Model_HMISTO531".into());
        db.vars.iter_mut().find(|v| v.name == "Cmd").unwrap().props.push(Prop::byte_value(prop::RETENTIVE, 1));
        let mut out = vec![];
        check(&db, &target, &[], &Map::new(), &mut |code, name, _| out.push((code, name.to_string())));
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(out[0], (99105, "Cmd".into()));
        assert_eq!(out[1].0, 99106);
    }
    #[test]
    fn external_defaults_are_not_startup_writes() {
        let (_, mut db) = seed();
        db.vars.iter_mut().find(|v| v.name == "Cmd").unwrap().props.push(Prop::byte_value(prop::INITIAL, 0));
        let tags = inventory(&db, &mut |_, _, msg| panic!("{msg}"));
        assert!(tags["cmd"].external && tags["cmd"].initial);
    }
    #[test]
    fn recipe_reset_does_not_start_a_recipe() {
        let (_, db) = seed();
        let mut a = Audit::default();
        let mut codes = vec![];
        let op=event("OnStartup",vec![script("_RecipeControlDefault.Operation.write(0); _RecipeControlDefault.Operation.write(2); Sys.clearAllDataLoggingInMemory();"),
            Op::Other{kind:k::RESTART_RUNTIME,exprs:vec![],strings:vec![]}]);
        a.action(&db, &op, Phase::Startup, "Global", &mut |c, _, _| codes.push(c));
        assert_eq!(codes, [99113, 99114, 99112]);
    }
    #[test]
    fn alarm_archive_checks_follow_enabled_groups() {
        use crate::tagdb::{edit_alarm_group_cfb, AlarmGroupChanges, AlarmSettings};
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpAlarmas.vdz");
        if !path.is_file() {
            return;
        }
        let mut c = swx::open_vdz(&path).unwrap();
        let mut db =
            TagDb::parse(swx::stream(&mut c, "/Services/TagDatabase").unwrap(), swx::stream(&mut c, "/Services/NameServer").unwrap())
                .unwrap();
        db.select(0).unwrap();
        let (lang_path, lang) = crate::langdb::load(&mut c, 0).unwrap();
        let mut lang = lang.unwrap();
        db.set_alarm("AlHigh", &AlarmSettings { enabled: Some(true), group: Some("AlarmGroup1".into()), ..Default::default() }, &mut lang)
            .unwrap();
        swx::write_stream(&mut c, "/Services/TagDatabase", &db.b).unwrap();
        swx::write_stream(&mut c, "/Services/NameServer", &db.ns).unwrap();
        swx::write_stream(&mut c, &lang_path, &lang.b).unwrap();
        for (history, expected) in [(None, 1), (Some(100), 0)] {
            edit_alarm_group_cfb(
                &mut c,
                0,
                "AlarmGroup1",
                &AlarmGroupChanges {
                    history_records: Some(history),
                    log_records: Some(None),
                    save_to_file: Some(false),
                    ..Default::default()
                },
            )
            .unwrap();
            let a = validator::collect_cfb(&mut c, None, None).unwrap();
            let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
            assert_eq!(a.diagnostics.iter().filter(|d| d.code == 99115).count(), expected);
            assert_eq!(b.diagnostics.iter().filter(|d| d.code == Some(99115) && d.rule == "restart_integrity").count(), expected);
        }
    }
    #[test]
    fn startup_shutdown_and_initial_panel_in_both_reports() {
        let (mut c, db) = seed();
        swx::write_stream(&mut c, "/Services/TagDatabase", &db.b).unwrap();
        swx::write_stream(&mut c, "/Services/NameServer", &db.ns).unwrap();
        let streams = swx::all_streams(&mut c).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        let panel = screens::screens(&streams).into_iter().find(|p| p.id == 1).unwrap();
        let comp = crate::panel_ops::comp_dir_of(&panel.dir);
        let startup = event("OnStartup", vec![script("Saved.write(Ready.getIntValue()); Mode.write(1);")]);
        let stop = event("OnShutdown", vec![Op::BitSet(Expr::bit_dest("Ready"))]);
        let open = event(
            "OnOpen",
            vec![Op::BitReset(Expr::bit_dest("Ready")), Op::WordSet { dest: Expr::word_dest("Mode"), value: Expr::constant("2", "") }],
        );
        for (dir, events) in [(comp, vec![startup, stop]), (panel.dir, vec![open])] {
            let folder = format!("{dir}/ActionsManagerStorage");
            c.create_storage_all(&folder).unwrap();
            swx::write_stream(&mut c, &format!("{folder}/ActionsManagerStream"), &actions::write_stream(&events, 2).unwrap()).unwrap();
        }
        let a = validator::collect_cfb(&mut c, None, None).unwrap();
        let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
        for code in [99107, 99108, 99109, 99111] {
            assert_eq!(a.diagnostics.iter().filter(|d| d.code == code).count(), 1, "{:?}", a.diagnostics);
            assert_eq!(b.diagnostics.iter().filter(|d| d.code == Some(code) && d.rule == "restart_integrity").count(), 1);
        }
        assert_eq!(a.notes, b.notes);
    }
}
