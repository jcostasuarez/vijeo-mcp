//! Active alarm definitions and evidence of operator coverage in one target.
use super::catalog::Severity::{self, Error, Warning};
use crate::{
    actions::native_kind as k,
    langdb::LangTable,
    objects::Node,
    tagdb::{self, prop, AlarmBehavior, AlarmInfo, NumericAlarmInfo, NumericAlarmType, Prop, TagDb},
    widgets::{
        action::{Action, Op},
        alarm_summary::AlarmSummary,
        smartobj,
    },
};
use std::collections::{BTreeMap, BTreeSet};
type Report<'a> = dyn FnMut(Severity, u32, &str, String) + 'a;
type Names = BTreeSet<String>;

fn number(props: &[Prop], id: u32) -> Option<u32> {
    props.iter().find(|p| p.id == id)?.int()
}

// Member alarm properties live on the element. Scan group membership can
// instead be inherited from the structure instance.
pub(super) fn active(db: &TagDb, mut f: impl FnMut(&str, &str, &[Prop], AlarmInfo, Option<u32>)) {
    for v in db.vars.iter().filter(|v| !v.system) {
        let code = number(&v.props, prop::TYPE);
        let scan = number(&v.props, prop::SCAN_GROUP);
        let ty = db.data_type_name(code);
        if let Some(a) = db.alarm_info_of(&v.props, &ty).filter(|a| a.enabled) {
            f(&v.name, &ty, &v.props, a, scan)
        }
        let Some(ty) = code.and_then(|c| db.data_type(c)) else { continue };
        for e in db.elements(v) {
            let Some((_, name, c)) = ty.members.iter().find(|m| m.0 == e.index) else { continue };
            let kind = db.data_type_name(Some(*c));
            if let Some(a) = db.alarm_info_of(&e.props, &kind).filter(|a| a.enabled) {
                f(&format!("{}.{name}", v.name), &kind, &e.props, a, number(&e.props, prop::SCAN_GROUP).or(scan))
            }
        }
    }
}

fn numeric(ty: &str, n: &NumericAlarmInfo, emit: &mut dyn FnMut(Severity, u32, String)) {
    // InputRange restricts manual writes, not PLC values. Use storage bounds.
    let (min, max) = if ty == "REAL" {
        (-(f32::MAX as f64), f32::MAX as f64)
    } else if let Some(bounds) = tagdb::int_bounds_f64(ty) {
        bounds
    } else {
        return;
    };
    let valid = |x: f64| x.is_finite() && (ty == "REAL" || x.fract() == 0.0);
    if n.alarm_type != NumericAlarmType::Limit {
        let Some(target) = n.target else { return };
        if !valid(target) || target < min || target > max {
            emit(Error, 99075, format!("Invalid deviation target {target} for {ty}."));
            return;
        }
        if n.minor.is_none() && n.major.is_none() {
            emit(Warning, 99076, "No enabled deviation levels.".into());
            return;
        }
        if let (Some(lo), Some(hi)) = (n.minor, n.major) {
            if lo > hi {
                emit(Error, 99075, format!("Minor deviation {lo} exceeds Major {hi}."))
            } else if lo == hi {
                emit(Warning, 99075, "Minor and Major use the same deviation.".into())
            }
        }
        let pct = n.alarm_type == NumericAlarmType::DeviationPercent;
        if pct && target == 0.0 {
            emit(Warning, 99075, "Percentage deviation uses a zero target. Review the alarm basis.".into())
        }
        for (label, limit) in [("Minor", n.minor), ("Major", n.major)] {
            let Some(x) = limit else { continue };
            if !valid(x) || x < 0.0 || pct && x > 100.0 {
                emit(Error, 99075, format!("Invalid {} {label} value {x}.", n.alarm_type.as_vijeo_str()));
                continue;
            }
            let distance = if pct { target.abs() * (x / 100.0) } else { x };
            if target - distance <= min && target + distance >= max {
                emit(Warning, 99076, format!("{label} deviation cannot be exceeded within {ty}."))
            }
        }
        return;
    }
    let db = n.deadband;
    if !valid(db) || db < 0.0 {
        emit(Error, 99077, format!("Invalid dead band {db} for {ty}."));
    }
    let mut previous = None;
    let mut low = None;
    let mut high = None;
    for (label, level, lower) in [("LoLo", n.lolo, true), ("Lo", n.lo, true), ("Hi", n.hi, false), ("HiHi", n.hihi, false)] {
        let Some(x) = level else { continue };
        if !valid(x) {
            emit(Error, 99075, format!("Invalid {label} threshold {x} for {ty}."));
            continue;
        }
        if let Some((prev, v)) = previous {
            if v >= x {
                emit(Error, 99075, format!("{prev} ({v}) must be below {label} ({x})."))
            }
        }
        previous = Some((label, x));
        if lower {
            low = Some(x)
        } else if high.is_none() {
            high = Some(x)
        }
        if lower && x <= min || !lower && x >= max {
            emit(Warning, 99076, format!("{label} ({x}) cannot be crossed on {ty}."));
        } else if lower && x > max || !lower && x < min {
            emit(Warning, 99076, format!("{label} ({x}) is active throughout the {ty} range."));
        } else if db > 0.0 && (lower && x + db >= max || !lower && x - db <= min) {
            emit(Warning, 99077, format!("{label} ({x}) with dead band {db} cannot return to normal on {ty}."));
        }
    }
    if previous.is_none() {
        emit(Warning, 99076, "Alarm is enabled without an active LoLo, Lo, Hi or HiHi threshold.".into())
    }
    if let (Some(l), Some(h)) = (low, high) {
        if l < h && db > 0.0 && l + db >= h - db {
            emit(Warning, 99077, format!("Dead band {db} leaves no shared recovery interval between {l} and {h}."));
        }
    }
}

fn messages(lang: &LangTable, id: u32) -> Option<String> {
    let mut missing = vec![];
    for (i, name) in lang.language_names().iter().enumerate() {
        if lang.text_for_language(i, id).is_none_or(|s| s.trim().is_empty()) {
            missing.push(name.to_string())
        }
    }
    (!missing.is_empty()).then(|| format!("Alarm message ID {id} missing or blank in {}.", missing.join(", ")))
}

pub(super) fn configuration(db: &TagDb, lang: Option<&LangTable>, emit: &mut Report) {
    let mut missing_table = false;
    active(db, |name, ty, props, a, _| {
        if !(1..=999).contains(&a.severity) {
            emit(Error, 99078, name, format!("Alarm severity {} outside 1..999.", a.severity))
        }
        if let Some(id) = a.group_id.filter(|id| *id != 0 && *id != u32::MAX) {
            if db.groups.get("alarm").is_none_or(|g| !g.contains_key(&id)) {
                emit(Error, 99078, name, format!("Alarm group #{id} is missing."));
            }
        }
        if let Some(n) = &a.numeric {
            let mode = number(props, prop::ALARM_TYPE).unwrap_or(0);
            if NumericAlarmType::from_code(mode).is_none() {
                emit(Warning, 99078, name, format!("Unknown alarm mode {mode}."))
            } else {
                numeric(ty, n, &mut |s, c, m| emit(s, c, name, m))
            }
        } else if ty == "BOOL" && number(props, prop::ALARM_TRIGGER).is_some_and(|n| n > 2) {
            emit(Warning, 99078, name, "Unknown BOOL alarm trigger.".into())
        }
        match (lang, a.message_id) {
            (_, None) => emit(Warning, 99079, name, "Enabled alarm has no message ID. Verify the displayed text.".into()),
            (Some(table), Some(id)) => {
                if let Some(detail) = messages(table, id) {
                    emit(Warning, 99079, name, detail)
                }
            }
            (None, Some(_)) => missing_table = true,
        }
    });
    if missing_table {
        emit(Warning, 99006, "Alarms", "Could not check alarm messages without a readable language table.".into())
    }
}

#[derive(Default)]
pub(crate) struct Audit {
    enabled: BTreeMap<String, Names>,
    external: BTreeMap<String, Names>,
    mandatory: Names,
    no_archive: Names,
    volatile: Names,
    buffers: BTreeMap<String, (Option<u16>, Option<u16>)>,
    views: BTreeSet<(String, &'static str)>,
    groups: Names,
    categories: BTreeMap<String, Vec<String>>,
    quality: Names,
    visible: Names,
    ack: BTreeSet<(u32, String)>,
    summaries: BTreeMap<(u32, String), String>,
    buttons: BTreeSet<(u32, String)>,
    panel: u32,
    incomplete: bool,
}
impl Audit {
    pub(super) fn new(target: &str, db: &TagDb, streams: &BTreeMap<String, Vec<u8>>) -> Self {
        let mut a = Self::default();
        active(db, |name, _, _, info, scan| {
            a.enabled.entry(info.group.to_ascii_lowercase()).or_default().insert(name.to_owned());
            if let Some(sg) = scan.and_then(|id| db.groups.get("scan")?.get(&id)) {
                a.external.entry(sg.clone()).or_default().insert(name.to_owned());
            }
        });
        if a.enabled.is_empty() {
            return a;
        }
        a.groups = db.alarm_groups().into_iter().map(|(_, s)| s.to_ascii_lowercase()).collect();
        for (path, manager) in streams.iter().filter(|(k, _)| k.ends_with("/Alarms/AlarmUnitManager")) {
            let units = streams.get(&path.replace("/AlarmUnitManager", "/AlarmUnits")).map(Vec::as_slice).unwrap_or_default();
            match tagdb::alarm_behaviors(db, manager, units, target, &mut a.categories) {
                Ok(groups) => {
                    let backup = tagdb::alarm_backup(manager);
                    for record in groups {
                        let (id, mode) = (record.id, record.mode);
                        let Some(group) = db.groups.get("alarm").and_then(|gs| gs.get(&id)) else { continue };
                        if mode == AlarmBehavior::MandatoryAck {
                            a.mandatory.insert(group.to_ascii_lowercase());
                        }
                        let key = group.to_ascii_lowercase();
                        if !a.enabled.contains_key(&key) {
                            continue;
                        }
                        a.buffers.insert(key, (record.history, record.log));
                        if record.history.is_none() && record.log.is_none() {
                            if !record.save {
                                a.no_archive.insert(group.clone());
                            }
                        } else if backup == Some(false) {
                            a.volatile.insert(group.clone());
                        }
                    }
                }
                Err(_) => a.incomplete = true,
            }
        }
        a
    }
    pub(super) fn panel(&mut self, id: u32) {
        self.panel = id
    }
    fn display(&mut self, id: u32, name: &str, groups: &[(u32, String)]) -> String {
        let group = groups.iter().find(|g| g.0 == id).map_or(name, |g| &g.1).to_ascii_lowercase();
        self.visible.insert(group.clone());
        group
    }
    pub(super) fn node(&mut self, node: &Node, groups: &[(u32, String)]) {
        if self.enabled.is_empty() {
            return;
        }
        if let Some(Ok(tail)) = smartobj::read_any(node) {
            for p in tail.props {
                if let smartobj::PropValue::AlarmGroup { id, name } = p.value {
                    self.display(id, name.flatten().as_deref().unwrap_or_default(), groups);
                }
            }
        }
    }
    pub(super) fn summary(&mut self, object: &str, a: &AlarmSummary, groups: &[(u32, String)]) {
        let group = self.display(a.group_name_id(), &a.alarm_group_name, groups);
        self.views.insert((group.clone(), a.alarm_list_kind()));
        self.summaries.insert((self.panel, object.to_ascii_lowercase()), group.clone());
        if a.show_buttons != 0
            && (a.button_groups.iter().all(Vec::is_empty)
                || a.button_groups
                    .iter()
                    .flatten()
                    .any(|b| matches!(u32::from(b.button_type), k::ALARM_ACK | k::ALARM_ACK_ALL)))
        {
            self.ack.insert((self.panel, group));
        }
    }
    pub(super) fn ops(&mut self, ops: &[Action]) {
        if self.enabled.is_empty() {
            return;
        }
        for action in ops {
            match &action.op {
                Op::Other { kind: k::ALARM_ACK | k::ALARM_ACK_ALL, strings, .. } => {
                    if let Some(name) = strings.first() {
                        self.buttons.insert((self.panel, name.to_ascii_lowercase()));
                    }
                }
                Op::Decision { cond, if_true, if_false } => {
                    let truth = super::flow::constant_condition(&cond.raw);
                    if truth != Some(false) {
                        self.ops(if_true);
                    }
                    if truth != Some(true) {
                        self.ops(if_false);
                    }
                }
                Op::Script { source, compiled } => self.script(source, compiled),
                _ => {}
            }
        }
    }
    pub(super) fn script(&mut self, source: &str, compiled: &str) {
        if self.enabled.is_empty() {
            return;
        }
        let built = compiled.trim_start().starts_with("end:");
        let src = if built { compiled } else { source };
        if src.len() > 256 * 1024 {
            return;
        }
        if let Some(calls) = super::flow::live_calls(src, built, &|_| None) {
            for call in calls {
                if call.method == "isDataQualityGood" {
                    self.quality.insert(call.name.to_ascii_lowercase());
                }
            }
        }
        let Some(raw) = crate::lint::comparison_tokens(src) else { return };
        let t = super::java::normalize(&raw, built);
        for (i, w) in t.windows(3).enumerate() {
            if w[0] != "." || w[2] != "(" || !matches!(w[1], "ack" | "ackAll") {
                continue;
            }
            let Some(name) = super::conflicts::path(&t[..i]) else { continue };
            self.ack.insert((self.panel, name.to_ascii_lowercase()));
            self.buttons.insert((self.panel, name.to_ascii_lowercase()));
        }
    }
    pub(crate) fn report(mut self, reachable: Option<&BTreeSet<u32>>, mut emit: impl FnMut(u32, String)) {
        if self.incomplete {
            emit(99006, "Alarm group records could not be fully decoded. Verify acknowledgment settings.".into())
        }
        if !self.volatile.is_empty() {
            emit(99215, format!("BackupAlarmGroup is disabled. Runtime restart clears in-memory alarm records for {}. File saving does not restore the viewer.", self.volatile.into_iter().collect::<Vec<_>>().join(", ")));
        }
        for (group, list) in self.views {
            let Some(&(history, log)) = self.buffers.get(&group) else { continue };
            let Some(tags) = self.enabled.get(&group) else { continue };
            match (list, history, log) {
                ("Log", _, None) | ("History", None, _) => {
                    emit(99217, format!("Group '{group}' has a {list} viewer but its {list} buffer is disabled."));
                }
                ("Log", _, Some(rows)) if usize::from(rows) < tags.len() * 3 => {
                    emit(99216, format!("Group '{group}' has {rows} Log rows. A scenario with one activation, ACK and return per enabled signal ({} signals) needs {} rows. Review rollover against the expected event rate.", tags.len(), tags.len() * 3));
                }
                _ => {}
            }
        }
        if !self.no_archive.is_empty() {
            emit(99115,format!("Enabled alarms in groups without configured history, log or file saving: {}. Check whether events must be recoverable after restart.",self.no_archive.into_iter().collect::<Vec<_>>().join(", ")));
        }
        for key in self.buttons {
            if let Some(group) = self.summaries.get(&key) {
                self.ack.insert((key.0, group.clone()));
            }
        }
        for (scan, tags) in self.external {
            let unchecked: Names = tags.into_iter().filter(|s| !self.quality.contains(&s.to_ascii_lowercase())).collect();
            if let Some(example) = unchecked.first() {
                let groups = self.enabled.iter().filter_map(|(group, names)| {
                    let count = names.intersection(&unchecked).count();
                    (count > 0).then(|| format!("{group} ({count})"))
                }).take(8).collect::<Vec<_>>().join(", ");
                emit(99080, format!(
                    "Scan group '{scan}': {} external alarm variable(s) without a recognized per-tag script quality check, including '{example}'. Groups: {groups}. Verify individual signal loss with a healthy heartbeat. Driver quality handling is not assessed.",
                    unchecked.len()
                ));
            }
        }
        let unknown = self.visible.iter().any(|s| !s.is_empty() && !self.groups.contains(s) && !self.categories.contains_key(s));
        let mut ack = Names::new();
        let mut inaccessible = Names::new();
        for (panel, name) in self.ack {
            let set = if reachable.is_none_or(|r| r.contains(&panel)) { &mut ack } else { &mut inaccessible };
            if let Some(groups) = self.categories.get(&name) {
                set.extend(groups.iter().cloned());
            }
            set.insert(name);
        }
        for (name, members) in self.categories {
            if self.visible.contains(&name) {
                self.visible.extend(members.iter().cloned());
            }
        }
        let absent = self.visible.is_empty() && !self.enabled.is_empty();
        if absent {
            emit(99081, format!("No linked alarm display identified for {} group(s) with enabled alarms.", self.enabled.len()));
        }
        for (group, tags) in self.enabled {
            let sample = tags.first().unwrap();
            if !absent && ((!unknown && !self.visible.contains(&group)) || group == "none") {
                emit(
                    99081,
                    format!(
                        "Group '{group}': no linked alarm display identified for {} enabled alarm(s), including '{sample}'.",
                        tags.len()
                    ),
                );
            }
            if self.mandatory.contains(&group) && !ack.contains(&group) {
                let missing = tags.iter().map(|s| s.to_ascii_lowercase()).filter(|s| !ack.contains(s));
                let (blocked, other): (Vec<_>, Vec<_>) = missing.partition(|s| inaccessible.contains(&group) || inaccessible.contains(s));
                if !blocked.is_empty() {
                    emit(
                        99088,
                        format!(
                            "Group '{group}' requires ACK. Controls for {} alarm(s) were identified only on panels without a static route.",
                            blocked.len()
                        ),
                    );
                }
                let count = other.len();
                if count > 0 {
                    emit(99082,format!("Group '{group}' requires ACK. No direct acknowledgment control identified for {count} alarm(s). Review category controls and scripts."));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{swx, validator, vdz_validate};
    use std::path::Path;

    #[test]
    fn limits_and_deviations_use_storage_bounds() {
        let codes = |n: &NumericAlarmInfo| {
            let mut out = vec![];
            numeric("INT", n, &mut |_, c, _| out.push(c));
            out
        };
        let mut n = NumericAlarmInfo {
            alarm_type: NumericAlarmType::Limit,
            deadband: 2.0,
            lolo: None,
            lo: Some(10.0),
            hi: Some(20.0),
            hihi: None,
            target: None,
            minor: None,
            major: None,
        };
        assert!(codes(&n).is_empty());
        n.deadband = 5.0;
        assert_eq!(codes(&n), [99077]);
        n.hi = Some(9.0);
        assert_eq!(codes(&n), [99075]);
        n.alarm_type = NumericAlarmType::DeviationFixed;
        n.target = Some(0.0);
        n.major = Some(32768.0);
        assert_eq!(codes(&n), [99076]);
        n.alarm_type = NumericAlarmType::DeviationPercent;
        n.target = Some(50.0);
        n.minor = Some(80.0);
        n.major = Some(40.0);
        assert_eq!(codes(&n), [99075]);
    }

    #[test]
    fn retention_requires_evidence_and_uses_only_the_displayed_buffer() {
        let mut header = [0u8; 20];
        assert_eq!(tagdb::alarm_backup(&header), None);
        header[0] = 14;
        assert_eq!(tagdb::alarm_backup(&header[..19]), None);
        for (byte, expected) in [(1, Some(true)), (0, Some(false)), (2, None)] {
            header[8] = byte;
            assert_eq!(tagdb::alarm_backup(&header), expected);
        }
        let codes = |view, history, log, volatile| {
            let mut a = Audit::default();
            a.enabled.insert("plant".into(), Names::from(["A".into(), "B".into()]));
            a.buffers.insert("plant".into(), (history, log));
            a.views.insert(("plant".into(), view));
            if volatile {
                a.volatile.insert("plant".into());
            }
            let mut warnings = vec![];
            a.report(None, |code, _| {
                if code >= 99215 {
                    warnings.push(code)
                }
            });
            warnings
        };
        assert_eq!(codes("Log", Some(100), Some(5), true), [99215, 99216]);
        assert!(codes("Log", None, Some(6), false).is_empty());
        assert!(codes("Active", None, None, false).is_empty());
        assert_eq!(codes("History", None, Some(6), false), [99217]);
        assert_eq!(codes("Log", Some(6), None, false), [99217]);
    }

    #[test]
    fn per_tag_quality_counts_only_unchecked_signals_in_each_group() {
        let mut a = Audit::default();
        a.external.insert("PLC".into(), Names::from(["A".into(), "B".into(), "C".into()]));
        a.enabled.insert("events".into(), Names::from(["A".into(), "B".into()]));
        a.enabled.insert("alarms".into(), Names::from(["C".into()]));
        a.script("", "end:{if(TagDB.A.getTagDataQuality() == CgpTag.TAG_QUALITY_GOOD){}}");
        a.script("if (false) { B.isDataQualityGood(); }", "");
        let mut warnings = vec![];
        a.report(None, |code, msg| {
            if code == 99080 {
                warnings.push(msg)
            }
        });
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("2 external") && warnings[0].contains("alarms (1), events (1)"));
    }

    #[test]
    fn quality_and_category_ack_are_scoped() {
        let mut a = Audit::default();
        for group in ["pump", "tank"] {
            a.enabled.entry(group.into()).or_default().insert(group.into());
            a.mandatory.insert(group.into());
        }
        a.external.entry("PLC".into()).or_default().insert("Pump".into());
        a.categories.insert("plant".into(), vec!["pump".into()]);
        a.display(1, "Plant", &[]);
        a.summaries.insert((0, "summary".into()), "plant".into());
        a.script("Pump.isDataQualityGood(); Summary.ackAll(); // Tank.ack()", "");
        let mut codes = vec![];
        a.report(None, |c, m| {
            assert!(m.contains("tank"), "{m}");
            codes.push(c)
        });
        assert_eq!(codes, [99081, 99082]);
    }

    #[test]
    fn mandatory_ack_only_on_disconnected_category_panel() {
        let mut a = Audit::default();
        a.enabled.entry("pump".into()).or_default().insert("trip".into());
        a.mandatory.insert("pump".into());
        a.categories.insert("plant".into(), vec!["pump".into()]);
        a.panel(5);
        a.display(1, "Plant", &[]);
        a.script("Plant.ackAll();", "");
        let mut codes = vec![];
        a.report(Some(&BTreeSet::from([0, 1])), |c, _| codes.push(c));
        assert_eq!(codes, [99088]);
    }

    #[test]
    fn both_reports_find_unreachable_alarm_and_blank_translation() {
        let mut c = swx::open_vdz(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let mut db =
            TagDb::parse(swx::stream(&mut c, "/Services/TagDatabase").unwrap(), swx::stream(&mut c, "/Services/NameServer").unwrap())
                .unwrap();
        db.select(0).unwrap();
        let (path, lang) = crate::langdb::load(&mut c, 0).unwrap();
        let mut lang = lang.unwrap();
        db.add_variable("Level", "INT", &Default::default()).unwrap();
        db.set_numeric_alarm(
            "Level",
            &tagdb::NumericAlarmSettings { message: Some("High".into()), hi: Some(Some(32767.0)), ..Default::default() },
            &mut lang,
        )
        .unwrap();
        lang.add_language("Italian", None, None).unwrap();
        let id = db.alarm_info_by_name("Level").unwrap().message_id.unwrap();
        lang.set_for_language(1, id, "  ").unwrap();
        swx::write_stream(&mut c, &path, &lang.b).unwrap();
        swx::write_stream(&mut c, "/Services/TagDatabase", &db.b).unwrap();
        swx::write_stream(&mut c, "/Services/NameServer", &db.ns).unwrap();
        let a = validator::collect_cfb(&mut c, None, None).unwrap();
        let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
        for code in [99076, 99079] {
            assert_eq!(a.diagnostics.iter().filter(|d| d.code == code).count(), 1, "{:?}", a.diagnostics);
            assert_eq!(b.diagnostics.iter().filter(|d| d.code == Some(code) && d.rule == "alarm_integrity").count(), 1);
        }
    }
}
