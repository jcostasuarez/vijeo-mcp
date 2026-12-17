//! Static navigation evidence per target. Node zero represents target-wide actions.
use super::flow::constant_condition;
use crate::{
    actions::{self, native_kind as k, parse_panel_id_str as id, Trigger},
    screens::{self, ScreenFile},
    widgets::{
        action::{
            touch::{popup_action, TouchOp, TouchPopupTarget, TouchSpecial},
            Action, Op,
        },
        switch::Switch,
    },
};
use std::collections::{BTreeMap as Map, BTreeSet as Set};

// Only credit inherited controls and feedback when the assignment is unambiguous.
pub(super) fn master_links(
    manager: screens::MasterPanelManager,
    panels: impl Iterator<Item = (u32, &'static str)>,
    mut warn: impl FnMut(String),
) -> Map<u32, u32> {
    let mut groups = Map::new();
    for (id, group) in panels {
        groups.entry(id).and_modify(|v| *v = "").or_insert(group);
    }
    let mut links = Map::<u32, Set<u32>>::new();
    for link in manager.links {
        // Legacy registries retain links for deleted panels. They cannot
        // contribute controls to any existing screen in this component.
        if !groups.contains_key(&link.base_id) {
            continue;
        }
        links.entry(link.base_id).or_default().insert(link.master_id);
    }
    let mut valid = Map::new();
    for (base, targets) in links {
        let master = *targets.first().unwrap();
        if groups.get(&base) != Some(&screens::BASE) {
            warn(format!("Master assignment references invalid base P{base}."));
        } else if targets.len() != 1 {
            warn(format!("P{base} has conflicting master panels {targets:?}."));
        } else if groups.get(&master) != Some(&screens::MASTER) {
            warn(format!("P{base} references missing or invalid master P{master}."));
        } else {
            valid.insert(base, master);
        }
    }
    valid
}

#[derive(Default)]
pub(crate) struct Audit {
    start: Option<u32>,
    current: u32,
    pages: Map<u32, String>,
    windows: Map<String, Set<u32>>,
    popup: Map<u32, String>,
    masters: Set<u32>,
    edges: Map<u32, Set<u32>>,
    automatic: Map<u32, Set<u32>>,
    closes: Map<u32, Set<u32>>,
    dynamic_base: Set<u32>,
    groups: Option<Vec<String>>,
    issues: Vec<(u32, String)>,
}

impl Audit {
    pub(super) fn new(streams: &Map<String, Vec<u8>>, panels: &[ScreenFile]) -> Self {
        let stream = |suffix: &str| streams.iter().find(|(k, _)| k.ends_with(suffix)).map(|(_, v)| v.as_slice());
        let mut a = Self {
            start: stream("/PrimaryTarget/Document").and_then(actions::initial_panel_id),
            groups: stream("/SecurityManagerStream").and_then(crate::subsystems::security_group_names),
            ..Self::default()
        };
        for p in panels {
            if a.pages.insert(p.id, p.name.clone()).is_some() || p.id == 0 {
                a.start = None;
            }
            if let Some((w, _)) = &p.window {
                let key = w.to_ascii_lowercase();
                a.windows.entry(key.clone()).or_default().insert(p.id);
                a.popup.insert(p.id, key);
            }
            if p.group == screens::MASTER {
                a.masters.insert(p.id);
            }
            if let Some(props) = streams.get(&format!("{}/WindowObject", p.dir)).and_then(|v| screens::WindowObjectProps::parse(v)) {
                a.security(&format!("P{} {}", p.id, p.name), &props.security_group);
            }
        }
        if let Some(raw) = stream("/MasterPanelManagerStream") {
            match screens::MasterPanelManager::parse(raw) {
                Ok(m) => {
                    for (base, master) in master_links(m, panels.iter().map(|p| (p.id, p.group)), |msg| a.issues.push((99219, msg))) {
                        a.edges.entry(base).or_default().insert(master);
                    }
                }
                Err(err) => {
                    a.issues.push((99219, format!("Cannot verify master panel assignments: {err}.")));
                    a.start = None;
                }
            }
        }
        a
    }
    pub(super) fn panel(&mut self, p: u32) {
        self.current = p;
    }
    pub(super) fn security(&mut self, owner: &str, group: &str) {
        if !group.is_empty() && self.groups.as_ref().is_some_and(|g| !g.iter().any(|s| s.eq_ignore_ascii_case(group))) {
            self.issues.push((99087, format!("{owner}: security group '{group}' is absent from the target. Check operator access.")));
        }
    }
    pub(super) fn switch(&mut self, name: &str, s: &Switch) -> bool {
        let owner = format!("P{} / {name}", self.current);
        self.security(&owner, &s.security_group);
        for (kind, expr) in [("visibility", &s.visibility), ("interlock", &s.interlock)] {
            if expr.as_ref().is_some_and(|e| constant_condition(&e.raw) == Some(false)) {
                self.issues.push((99086, format!("{owner}: constant false {kind} prevents operation.")));
                return false;
            }
        }
        true
    }
    pub(super) fn blocked_touch(&mut self, label: &str, row: usize) {
        self.issues.push((99086, format!("{label} touch row {row}: constant false condition prevents operation.")));
    }
    fn open(&mut self, p: u32) {
        self.edges.entry(self.current).or_default().insert(p);
    }
    fn close(&mut self, p: u32) {
        let p = if p == u32::MAX { self.current } else { p };
        self.closes.entry(self.current).or_default().insert(p);
    }
    fn window(&mut self, name: &str, open: bool) {
        if let Some(ids) = self.windows.get(&name.to_ascii_lowercase()) {
            let edges = if open { &mut self.edges } else { &mut self.closes };
            edges.entry(self.current).or_default().extend(ids);
        }
    }
    fn change(&mut self, target: &str, automatic: bool) {
        if let Some(p) = id(target) {
            self.open(p);
            if automatic {
                self.automatic.entry(self.current).or_default().insert(p);
            }
        } else {
            self.dynamic_base.insert(self.current);
        }
    }
    pub(super) fn stored(&mut self, a: &actions::StoredAction) -> bool {
        let guard = a.interlock.as_deref().and_then(constant_condition);
        if guard == Some(false) {
            self.issues.push((
                99086,
                format!(
                    "{} action #{}: constant false interlock.",
                    if self.current == 0 { "Global".into() } else { format!("P{}", self.current) },
                    a.index
                ),
            ));
            return false;
        }
        if matches!(&a.trigger,Trigger::Event{event} if event=="OnShutdown") {
            return false;
        }
        let auto = matches!(&a.trigger,Trigger::Event{event} if event=="OnOpen") && (a.interlock.is_none() || guard == Some(true));
        self.ops(&a.operations, auto);
        true
    }
    pub(super) fn ops(&mut self, list: &[Action], auto: bool) {
        for action in list {
            match &action.op {
                Op::ChangePanel(s) => self.change(s, auto),
                Op::PopupOpen { target: s, .. } | Op::PopupOpenCentered(s) => {
                    if let Some(p) = id(s) {
                        self.open(p)
                    }
                }
                Op::PopupClose(s) => {
                    if let Some(p) = id(s) {
                        self.close(p)
                    }
                }
                Op::Other { kind, strings, .. }
                    if matches!(*kind, k::POPUP_OPEN_WINDOW | k::POPUP_OPEN_WINDOW_CENTERED | k::POPUP_CLOSE_WINDOW) =>
                {
                    if let Some(w) = strings.first() {
                        self.window(w, *kind != k::POPUP_CLOSE_WINDOW)
                    }
                }
                Op::Decision { cond, if_true, if_false } => {
                    let truth = constant_condition(&cond.raw);
                    if truth != Some(false) {
                        self.ops(if_true, auto && truth.is_some())
                    }
                    if truth != Some(true) {
                        self.ops(if_false, auto && truth.is_some())
                    }
                }
                Op::Script { source, compiled } => self.script(source, compiled),
                Op::WordSet { dest, value } if dest.ui_string() == "_CurPanelID" => self.change(&value.ui_string(), false),
                _ => {}
            }
        }
    }
    fn script(&mut self, source: &str, compiled: &str) {
        let built = compiled.trim_start().starts_with("end:");
        let src = if built { compiled } else { source };
        if src.len() > 256 * 1024 {
            return;
        }
        let Some(raw) = crate::lint::comparison_tokens(src) else { return };
        let t = super::java::normalize(&raw, built);
        for (i, w) in t.windows(4).enumerate() {
            match w {
                ["_CurPanelID", ".", "write", "("] => {
                    if let Some([p, ")", ..]) = t.get(i + 4..) {
                        self.change(p, false)
                    } else {
                        self.dynamic_base.insert(self.current);
                    }
                }
                [name, ".", op @ ("open" | "close"), "("] => self.window(name, *op == "open"),
                _ => {}
            }
        }
    }
    pub(super) fn touch(&mut self, op: &TouchOp) {
        match op {
            TouchOp::Special(TouchSpecial::ChangePanel(p)) => self.open((*p).into()),
            TouchOp::Script { source, .. } => self.script(source, ""),
            TouchOp::PopupPanel { action, target, .. } => {
                let open = *action == popup_action::OPEN;
                let p = match target {
                    TouchPopupTarget::ByPanelId(p) => Some(if *p == u16::MAX { u32::MAX } else { (*p).into() }),
                    TouchPopupTarget::ByPanelNameLegacy(s) => id(s),
                    TouchPopupTarget::ByWindowName { window_name, .. } => {
                        self.window(window_name, open);
                        None
                    }
                };
                if let Some(p) = p {
                    if open {
                        self.open(p)
                    } else {
                        self.close(p)
                    }
                }
            }
            _ => {}
        }
    }

    fn base(&self, p: u32) -> bool {
        self.pages.contains_key(&p) && !self.popup.contains_key(&p) && !self.masters.contains(&p)
    }
    fn reachable(&self, start: u32) -> Set<u32> {
        let mut seen = Set::new();
        let mut todo = vec![0, start];
        let mut expanded = false;
        while let Some(p) = todo.pop() {
            if !seen.insert(p) {
                continue;
            }
            if !expanded && self.dynamic_base.contains(&p) {
                expanded = true;
                todo.extend(self.pages.keys().copied().filter(|&q| self.base(q)));
            }
            if let Some(next) = self.edges.get(&p) {
                todo.extend(next);
            }
        }
        seen
    }
    // Only follow a unique unconditional OnOpen destination. Manual return paths
    // and branches whose conditions depend on live values are not forced cycles.
    fn cycles(&self, seen: &Set<u32>, emit: &mut impl FnMut(u32, String)) {
        let mut done = Set::new();
        for &p in self.automatic.keys().filter(|p| seen.contains(p)) {
            let mut path = vec![];
            let mut q = p;
            while self.base(q) && done.insert(q) {
                path.push(q);
                let Some(next) = self.automatic.get(&q).filter(|s| s.len() == 1) else { break };
                q = *next.first().unwrap();
            }
            if self.automatic.get(&q).is_some_and(|s| s.len() == 1) {
                if let Some(i) = path.iter().position(|&v| v == q) {
                    path.push(q);
                    emit(
                        99085,
                        format!(
                            "Automatic OnOpen navigation cycle: {}.",
                            path[i..].iter().map(|v| format!("P{v}")).collect::<Vec<_>>().join(" -> ")
                        ),
                    );
                }
            }
        }
    }
    pub(super) fn report(&self, emit: &mut impl FnMut(u32, String)) -> Option<Set<u32>> {
        for (c, msg) in &self.issues {
            emit(*c, msg.clone())
        }
        let start = self.start.filter(|&p| self.base(p))?;
        let seen = self.reachable(start);
        let closed: Set<_> = self.closes.iter().filter(|(p, _)| seen.contains(p)).flat_map(|(_, ids)| ids.iter().copied()).collect();
        for (&p, name) in &self.pages {
            if self.masters.contains(&p) {
                continue;
            }
            if !seen.contains(&p) {
                emit(
                    99083,
                    format!("P{p} '{name}': no static route identified from P{start} or global controls. Check dynamic navigation."),
                );
            } else if self.popup.contains_key(&p) && !closed.contains(&p) {
                emit(99084, format!("Popup P{p} '{name}': no explicit close operation identified on reachable panels or global controls."));
            }
        }
        self.cycles(&seen, emit);
        Some(seen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{swx, validator, vdz_validate};
    use std::path::Path;
    fn graph() -> Audit {
        Audit { start: Some(1), pages: Map::from([(1, "Home".into()), (2, "Menu".into())]), ..Default::default() }
    }
    fn codes(a: &Audit) -> Vec<u32> {
        let mut out = vec![];
        a.report(&mut |c, _| out.push(c));
        out
    }
    #[test]
    fn inherited_navigation_requires_one_valid_master() {
        let mut manager = screens::MasterPanelManager { version: 1, nodes: vec![], links: vec![], trailer: vec![] };
        for (base_id, master_id) in [(1, 101), (1, 101), (2, 101), (2, 102), (3, 1), (4, 999), (99, 101), (101, 102)] {
            manager.links.push(screens::MasterPanelLink { base_id, master_id, tail: [0; 5] });
        }
        let panels = (1..=4).map(|id| (id, screens::BASE)).chain([101, 102].map(|id| (id, screens::MASTER)));
        let mut warnings = vec![];
        assert_eq!(master_links(manager, panels, |m| warnings.push(m)), Map::from([(1, 101)]));
        assert_eq!(warnings.len(), 4);
        assert!(warnings.iter().all(|m| !m.contains("P99.")));
    }
    #[test]
    fn unreadable_master_table_reports_without_speculating_about_routes() {
        let a = Audit::new(&Map::from([("/MasterPanelManagerStream".into(), vec![1])]), &[]);
        assert_eq!(codes(&a), [99219]);
    }
    #[test]
    fn master_touch_and_popup_close_require_reachable_source() {
        let mut a = graph();
        a.pages.insert(10001, "Details".into());
        a.popup.insert(10001, "details".into());
        a.windows.insert("details".into(), Set::from([10001]));
        a.masters.insert(1000001);
        a.panel(1);
        a.open(1000001);
        a.panel(1000001);
        a.touch(&TouchOp::Special(TouchSpecial::ChangePanel(2)));
        a.panel(2);
        a.script("Details.open(); // Details.close();", "");
        a.panel(9);
        a.close(10001);
        assert_eq!(codes(&a), [99084]);
        a.panel(10001);
        a.ops(&[Action::new(Op::PopupClose("-1".into()), 1)], false);
        assert!(codes(&a).is_empty());
    }
    #[test]
    fn on_open_cycle_excludes_manual_returns_and_unknown_start() {
        let mut a = graph();
        a.panel(1);
        a.change("2", true);
        a.panel(2);
        a.change("P1", false);
        assert!(codes(&a).is_empty());
        a.change("1", true);
        assert_eq!(codes(&a), [99085]);
        a.start = Some(999);
        assert!(codes(&a).is_empty());
    }
    #[test]
    fn disabled_branch_and_dynamic_navigation() {
        let mut a = graph();
        let mut cond = crate::widgets::expr::Expr::cond("Run");
        cond.raw = "(4 < 2)".into();
        a.ops(
            &[Action::new(Op::Decision { cond, if_true: vec![Action::new(Op::ChangePanel("2".into()), 2)], if_false: vec![] }, 1)],
            false,
        );
        assert_eq!(codes(&a), [99083]);
        a.script("_CurPanelID.write(next);", "");
        assert!(codes(&a).is_empty());
        a.groups = Some(vec!["operators".into()]);
        a.security("P1", "Operators");
        a.security("P2", "Missing");
        assert_eq!(codes(&a), [99087]);
    }
    #[test]
    fn false_switch_is_not_an_entry_point() {
        use crate::widgets::{
            expr::Expr,
            hmi::{ColorBlock, StateColors},
            switch::ButtonSpec,
        };
        let mut button = Switch::button(&ButtonSpec {
            label: None,
            font: None,
            on_touch: vec![Op::ChangePanel("2".into())],
            on_release: vec![],
            while_pressed: vec![],
            lamp: None,
            interlock: None,
            visibility: None,
            colors: ColorBlock::own(StateColors::standard(0), StateColors::standard(0)),
            style: "Square03",
            buzzer: false,
        });
        let mut a = graph();
        a.panel(1);
        button.interlock = Some(Expr::cond("Running"));
        assert!(a.switch("Menu", &button));
        button.visibility = Some(Expr::constant("false", ""));
        assert!(!a.switch("Menu", &button));
        assert_eq!(codes(&a), [99086, 99083]);
    }
    #[test]
    fn disconnected_panel_reaches_both_validators() {
        let mut c = swx::open_vdz(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        screens::create_panel(&mut c, 0, "Isolated", None).unwrap();
        let a = validator::collect_cfb(&mut c, None, None).unwrap();
        let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
        assert_eq!(a.diagnostics.iter().filter(|d| d.code == 99083 && d.line.contains("Isolated")).count(), 1);
        assert_eq!(
            b.diagnostics
                .iter()
                .filter(|d| d.code == Some(99083) && d.rule == "navigation_integrity" && d.message.contains("Isolated"))
                .count(),
            1
        );
    }
}
