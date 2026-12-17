//! Editor-only constraints. 990xx are MCP diagnostics, never native Vijeo codes.
//! Sources: VD 6.3.1 Help §§9.2, 9.5.1–4, 9.5.10, 9.5.19, 10.2.1, 13.3.2, 14.2.1-2, 15.2.2, 16.2.6.1.
//! Keep these separate from compiler diagnostics so the two can be compared.
use std::collections::{BTreeMap, HashMap};

use super::catalog::Severity::{self, Error, Warning};
use super::expr::{ExprType, VarInfo};
use crate::actions::{self, native_kind as k};
use crate::objects::Node;
use crate::tagdb::TagDb;
use crate::widgets::{
    action::{Action, Op},
    alarm_summary::AlarmSummary,
    smartobj,
};

type Lists = (Vec<Action>, Vec<Action>, Vec<Action>);

/// The two offline reports share a single location for each target-level check.
pub(crate) fn diagnostic_owner(code: u32) -> &'static str {
    match code {
        99215..=99217 => "Alarm retention",
        99200..=99214 => "Communication freshness",
        99180..=99186 => "Units",
        99173..=99179 => "Timing",
        99162..=99172 => "HMI/PLC",
        99149..=99161 => "Data Logging",
        99136..=99148 => "Recipes",
        99125..=99135 | 99223 => "Security",
        99116..=99124 | 99220..=99221 => "Commands",
        99115 | 99074..=99082 => "Alarms",
        99083.. => "Navigation",
        _ => "Actions",
    }
}

#[derive(Default)]
pub(crate) struct TargetChecks<'a> {
    quality_tags: HashMap<String, String>,
    pub(crate) conflicts: super::conflicts::Audit,
    navigation: super::navigation::Audit,
    pub(crate) alarms: super::alarms::Audit,
    resource_stream: Option<&'a [u8]>,
    groups: Vec<(u32, String)>,
    resources: Option<HashMap<(u8, String), usize>>,
    fields: HashMap<u32, String>,
    component: Option<String>,
    styles: Option<crate::panel_ops::native_parts::NativeParts>,
}

impl<'a> TargetChecks<'a> {
    pub(crate) fn new(panels: &[crate::screens::ScreenFile], target: &str, db: &TagDb, streams: &'a BTreeMap<String, Vec<u8>>, config: Option<&vijeo_core::TargetConfig>) -> Self {
        let stream = |suffix: &str| streams.iter().find(|(p, _)| p.ends_with(suffix)).map(|(_, b)| b.as_slice());
        let groups = smartobj::alarm_group_name_ids_with_manager(db, stream("/Alarms/AlarmUnitManager"));
        let resource_stream = stream("/ResourceManagerStorage/ResourceManagerStream");
        let mut alarms = super::alarms::Audit::new(target, db, streams);
        let mut navigation = super::navigation::Audit::new(streams, panels);
        let conflicts = super::conflicts::Audit::new(db, streams, panels, &mut alarms, &mut navigation, config);
        let mut quality_tags = HashMap::new();
        for v in db.variables("", true, false) {
            if v.source == "Internal" && matches!(v.data_type.as_str(), "INT" | "BOOL" | "INTEGER") {
                if let Some((_, tag)) = v.name.split_once("_Q_") {
                    if super::communications::external(db, tag) {
                        quality_tags.insert(tag.to_ascii_lowercase(), v.name);
                    }
                }
            }
        }
        Self { quality_tags, groups, resource_stream, conflicts, alarms, navigation, ..Default::default() }
    }

    pub(crate) fn stored(&mut self, db: &TagDb, action: &actions::StoredAction) {
        self.conflicts.stored(db, action);
        if self.navigation.stored(action) { self.alarms.ops(&action.operations); }
    }

    pub(crate) fn panel(&mut self, panel: &crate::screens::ScreenFile) {
        self.conflicts.panel(panel);
        self.alarms.panel(panel.id);
        self.navigation.panel(panel.id);
    }

    pub(crate) fn report(self, mut emit: impl FnMut(u32, String)) {
        let reachable = self.navigation.report(&mut emit);
        self.alarms.report(reachable.as_ref(), &mut emit);
        self.conflicts.report(emit);
    }

    // Preflight only has an isolated node. Check references once the target's streams are available.
    pub(crate) fn select_component(&mut self, streams: &BTreeMap<String, Vec<u8>>, dir: &str) -> Option<String> {
        let component = crate::panel_ops::comp_dir_of(dir);
        if self.component.as_ref() == Some(&component) {
            return None;
        }
        let path = format!("{component}/NativePartStorage/NativePartStream");
        self.component = Some(component);
        self.styles = Some(Default::default());
        if let Some(raw) = streams.get(&path) {
            match crate::panel_ops::native_parts::NativeParts::parse(raw) {
                Ok(styles) => self.styles = Some(styles),
                Err(e) => {
                    self.styles = None;
                    return Some(format!("Could not verify native styles in {path}: {e}"));
                }
            }
        }
        None
    }

    fn check_style(&self, key: &str, kind: u32, emit: &mut impl FnMut(Severity, u32, String)) {
        if let Some(styles) = &self.styles {
            if let Err(msg) = styles.check(key, kind) {
                emit(Error, 99015, msg);
            }
        }
    }

    fn check_field(&mut self, id: u32, name: &str, emit: &mut impl FnMut(Severity, u32, String)) {
        if id == 0 {
            return;
        }
        if id > i32::MAX as u32 {
            emit(Error, 99011, format!("Field ID {id} exceeds 2147483647."));
        } else if let Some(first) = self.fields.get(&id) {
            emit(Warning, 99011, format!("Field ID {id} is also used by '{first}'. Check _TouchField selection."));
        } else {
            self.fields.insert(id, name.to_string());
        }
    }

    fn check_resource(&mut self, kind: u8, name: &str, count: u16, emit: &mut impl FnMut(Severity, u32, String)) {
        if name.is_empty() {
            return;
        }
        // Decode only once, and only for targets that reference list resources.
        if let Some(bytes) = self.resource_stream.take() {
            match crate::subsystems::resources::parse_resource_manager(bytes) {
                Ok(rm) => {
                    let text = rm.text_libraries.iter().map(|l| ((0, l.name.value.to_ascii_lowercase()), l.states.len()));
                    let image = rm.image_libraries.iter().map(|l| ((1, l.name.value.to_ascii_lowercase()), l.states.len()));
                    self.resources = Some(text.chain(image).collect());
                }
                Err(e) => emit(Warning, 99006, format!("List resources could not be checked ({e}).")),
            }
        }
        let Some(resources) = &self.resources else { return };
        match resources.get(&(kind, name.to_ascii_lowercase())) {
            Some(actual) if usize::from(count) > *actual => {
                emit(Error, 99009, format!("NativeList has {count} states but resource '{name}' has {actual}."))
            }
            None => emit(Warning, 99009, format!("NativeList resource '{name}' was not found. Verify the link in Designer.")),
            _ => {}
        }
    }
}

fn check_lamp(states: u16, control: u16, bit_width: Option<u8>) -> Result<(), String> {
    use crate::widgets::lamp::control as c;
    let max = match control {
        c::BITS => 32,
        c::WORD_BY_VALUE => 31,
        c::WORD_BY_BIT if bit_width == Some(16) => 17,
        c::WORD_BY_BIT => 32,
        _ => return Err(format!("Unknown N-state lamp control {control}.")),
    };
    if !(3..=max).contains(&states) {
        return Err(format!("N-state lamp has {states} states. Control {control} allows 3..={max}."));
    }
    Ok(())
}

/// Language names permit interior underscores. Resource names do not.
/// Both dialogs count UTF-16 code units and classify letters and digits.
pub(crate) fn check_identifier(name: &str, allow_underscore: bool) -> Result<(), String> {
    let mut chars = name.chars();
    if !(1..=32).contains(&name.encode_utf16().count()) {
        return Err("name must contain 1 to 32 UTF-16 code units".into());
    }
    if !chars.next().is_some_and(char::is_alphabetic) {
        return Err("name must start with a letter".into());
    }
    if chars.any(|c| !(c.is_alphanumeric() || (allow_underscore && c == '_'))) {
        return Err(if allow_underscore {
            "only letters, digits and underscores may follow the first character"
        } else {
            "resource names may contain only letters and digits"
        }
        .into());
    }
    Ok(())
}

pub(crate) fn check_target(
    db: &TagDb,
    target: &vijeo_core::TargetConfig,
    panels: &[crate::screens::ScreenFile],
    streams: &BTreeMap<String, Vec<u8>>,
    project_doc: Option<&[u8]>,
    mut emit: impl FnMut(Severity, u32, &str, String),
) -> Vec<String> {
    super::access::accounts(streams, project_doc, |code, msg| emit(Warning, code, "Security", msg));
    check_popup_windows(target, streams, &mut emit);
    let mut performance = super::performance::Audit::default();
    let history_notes = super::communications::check(db, target, streams, &mut performance, &mut |code, name, msg| emit(Warning, code, name, msg));
    for (path, bytes) in streams.iter().filter(|(p, _)| p.ends_with("/FunctionKeyManagerStream")) {
        match crate::peripherals::function_keys::parse_function_key_stream(bytes) {
            Ok(keys) => {
                for (group, entries) in [("Primary", keys.primary_keys), ("Secondary", keys.secondary_keys)] {
                    for key in entries {
                        for state in key.states {
                            let location = format!("{group} key {} state {}", key.key_def, state.condition_raw);
                            super::java::check_actions(&state.actions, &location, &super::writes::resolver(db), &mut |s, c, m| emit(s, c, path, m));
                        }
                    }
                }
            }
            Err(e) => emit(Warning, 99006, path, format!("Function key scripts could not be checked ({e}).")),
        }
    }
    if let Some(groups) = db.groups.get("scan") {
        for (internal, equipment) in crate::swx::single_scan_equipment(streams) {
            if !internal.eq_ignore_ascii_case(&equipment)
                && groups.values().any(|label| label.eq_ignore_ascii_case(&internal))
                && !groups.values().any(|label| label.eq_ignore_ascii_case(&equipment))
            {
                emit(Warning, 99030, &equipment, format!(
                    "TagDatabase uses the internal group '{internal}' for single-group equipment '{equipment}'. Check the group ID and save a copy in Designer before exporting CSV."
                ));
            }
        }
    }
    for var in db.vars.iter().filter(|v| !v.system) {
        if let Err(e) = db.check_numeric_storage(var) {
            emit(Error, 99029, &var.name, e);
        } else {
            super::scaling::check(db, var, |code, msg| emit(Warning, code, &var.name, msg));
            super::numeric::initial(db, var, &mut |s,c,m| emit(s,c,&var.name,m));
        }
    }
    const LANG: &str = "/LangManager/LangManagerData";
    const RM: &str = "/ResourceManagerStorage/ResourceManagerStream";
    let mut components = BTreeMap::<String, Vec<_>>::new();
    for path in streams.keys().filter_map(|path| path.strip_suffix(LANG).or_else(|| path.strip_suffix(RM))) {
        components.entry(path.to_owned()).or_default();
    }
    for panel in panels {
        components.entry(crate::panel_ops::comp_dir_of(&panel.dir)).or_default().push(panel);
    }
    let mut checked_alarms = false;
    for (component, screens) in &components {
        let lang = streams.get(&format!("{component}{LANG}")).and_then(|raw| match crate::langdb::LangTable::parse(raw.clone()) {
            Ok(table) => {
                if table.languages as usize == 1 + table.extra_languages.len() {
                    table.check_languages(|name, message| emit(Error, 99016, name, message));
                } else {
                    emit(Warning, 99006, component, "Could not decode all language blocks. Language and label checks are partial.".into());
                }
                Some(table)
            }
            Err(e) => {
                emit(Warning, 99006, component, format!("Could not verify languages: {e}"));
                None
            }
        });
        if !checked_alarms && lang.is_some() {
            super::alarms::configuration(db, lang.as_ref(), &mut emit);
            checked_alarms = true;
        }
        let resources = streams.get(&format!("{component}{RM}")).and_then(|raw| {
            crate::subsystems::resources::parse_resource_manager(raw)
                .map_err(|e| emit(Warning, 99006, component, format!("Could not verify the resource libraries: {e}"))).ok()
        });
        if let Some(rm) = &resources {
            rm.check_editor(target.model.as_deref(), lang.as_ref(), Some(db), |code, name, msg| emit(Error, code, name, msg));
        }
        super::visual::component(screens, streams, target.resolution.as_deref(), lang.as_ref(), resources.as_ref(), &mut performance,
            &mut |code, name, msg| emit(Warning, code, name, msg));
    }
    if !checked_alarms {
        super::alarms::configuration(db, None, &mut emit);
    }
    let mut notes = performance.finish(target, panels, streams, &mut |code, name, msg| emit(Warning, code, name, msg));
    notes.extend(history_notes);
    notes.extend(super::recovery::check(db, target, panels, streams, &mut |code, name, msg| emit(Warning, code, name, msg)));
    notes
}

fn check_popup_windows(
    target: &vijeo_core::TargetConfig,
    streams: &BTreeMap<String, Vec<u8>>,
    mut emit: impl FnMut(Severity, u32, &str, String),
) {
    let mut seen = std::collections::BTreeSet::new();
    for (path, data) in streams {
        if !path.contains("/PopupWindowList/") || !path.ends_with("/PageListProperties") {
            continue;
        }
        let Some(p) = crate::screens::PageListProps::parse(data) else {
            emit(Warning, 99006, path, "Could not check popup window properties.".into());
            continue;
        };
        if !(1..=8999).contains(&p.window_id) || !seen.insert(p.window_id) {
            emit(Error, 99014, &p.name, format!("Popup window ID {} must be unique and in 1..=8999.", p.window_id));
        }
        if let Err(e) =
            crate::screens::validate_popup_size(target.model.as_deref(), target.resolution.as_deref(), Some(p.width), Some(p.height))
        {
            emit(Error, 99014, &p.name, e);
        }
    }
}

/// An earlier offline editor could leave the allocation counter behind
/// the highest ID. Report the discrepancy without rewriting a loaded panel.
pub(crate) fn counter_warning(streams: &BTreeMap<String, Vec<u8>>, dir: &str, panel: &crate::objects::PanelObjects) -> Option<String> {
    let bytes = streams.get(&format!("{dir}/WindowObject"))?;
    let (_, stored) = crate::screens::panel_object_counter(bytes)?;
    let used = crate::panel_ops::max_object_id(panel);
    (stored < used)
        .then(|| format!("WindowObject counter {stored} is below graphical object ID {used}. Check the panel before adding objects."))
}

/// Reuse the decoded actions for the compiler checks. The caller walks groups.
pub(crate) fn check_node(
    node: &Node,
    db: Option<&TagDb>,
    vars: &HashMap<String, VarInfo>,
    ctx: &mut TargetChecks<'_>,
    mut emit: impl FnMut(Severity, u32, String),
) -> Option<Lists> {
    use crate::widgets::{
        lamp::{control, Lamp, LampSource},
        nativelist,
    };
    if let Some(db) = db {
        if !ctx.quality_tags.is_empty() {
            super::visual::quality(node, &ctx.quality_tags, |msg| emit(Warning, 99222, msg));
        }
        ctx.alarms.node(node, &ctx.groups);
        ctx.conflicts.touch(db, node, &mut ctx.alarms, &mut ctx.navigation);
    }
    if node.is_group() {
        ctx.conflicts.smart_security(node);
    }
    match node.kind().as_str() {
        "Switch" => match actions::parse_switch_events(node.class_data()) {
            Ok((hold, lists)) => {
                let mut usable = true;
                if ctx.styles.is_some() {
                    use crate::widgets::switch::{Style, Switch};
                    match Switch::parse(node.class_data()) {
                        Ok(s) => {
                            usable = ctx.navigation.switch(&node.name(), &s);
                            if let Some(db) = db { ctx.conflicts.command_switch(db, node, &s); }
                            if let Style::Name(key) = s.style {
                                ctx.check_style(&key, 1, &mut emit);
                            }
                        }
                        Err(e) => emit(Warning, 99006, format!("Could not check Switch style ({e}).")),
                    }
                }
                if let Some(seconds) = hold {
                    if let Err(e) = crate::widgets::switch::validate_hold_delay(seconds) {
                        emit(Error, 99008, e);
                    }
                }
                let resolve = |name: &str| db.and_then(|d| super::writes::resolver(d)(name))
                    .or_else(|| vars.get(name).map(|v| v.data_type).filter(|t| !matches!(t, ExprType::Unknown | ExprType::Array)).map(Into::into));
                if let Some(db) = db {
                    if usable {
                        ctx.conflicts.switch(db, node, [&lists.0, &lists.1, &lists.2]);
                        for list in [&lists.0, &lists.1, &lists.2] {
                            ctx.alarms.ops(list);
                            ctx.navigation.ops(list, false);
                        }
                    }
                }
                check_lists((&lists.0, &lists.1, &lists.2), &resolve, &mut emit);
                return Some(lists);
            }
            Err(e) => emit(Warning, 99006, format!("Switch actions could not be checked ({e}).")),
        },
        "DataDisplay" => match crate::widgets::display::DataDisplay::parse(node.class_data()) {
            Ok(d) => {
                ctx.navigation.security(&node.name(), &d.security_group);
                if let crate::widgets::display::Style::Name(key) = &d.style {
                    ctx.check_style(key, 4, &mut emit);
                }
                if let Some(dest) = d.variable.as_ref().filter(|_| d.input_enabled != 0) {
                    super::writes::input(&actions::expr_text(dest), &mut emit);
                }
                if let Some(input) = d.input.as_ref().filter(|i| i.field_ver == 1) {
                    ctx.check_field(input.field, &node.name(), &mut emit);
                }
                if let Err(e) = d.validate_editor() {
                    emit(Error, 99007, e);
                }
            }
            Err(e) => emit(Warning, 99006, format!("DataDisplay could not be checked ({e}).")),
        },
        "NativeList" => match nativelist::NativeList::parse(node.class_data()) {
            Ok(n) => {
                ctx.navigation.security(&node.name(), &n.security_group);
                if n.save_flags & 1 == 0 {
                    ctx.check_style(&n.part.style_name, if n.list_kind == 1 { 0x80 } else { 0x100 }, &mut emit);
                }
                if let Err(e) = nativelist::validate_settings(
                    n.num_states,
                    n.h_align,
                    n.v_align,
                    n.input_mode,
                    n.hold_delay,
                    &actions::expr_text(&n.variable),
                ) {
                    emit(Error, 99009, e);
                }
                if n.input_mode != 0 {
                    super::writes::input(&actions::expr_text(&n.variable), &mut emit);
                }
                if let Some((1, id)) = n.input_data {
                    ctx.check_field(id, &node.name(), &mut emit);
                }
                let resource = if n.list_kind == 1 { &n.image_resource_id } else { &n.text_resource_id };
                ctx.check_resource(n.list_kind, resource, n.num_states, &mut emit);
            }
            Err(e) => emit(Warning, 99006, format!("NativeList could not be checked ({e}).")),
        },
        "BarGraph" => match crate::widgets::bargraph::BarGraph::parse(node.class_data()) {
            Ok(b) => {
                ctx.navigation.security(&node.name(), &b.security_group);
                if let Err(e) = b.validate_editor() {
                    emit(Error, 99027, e);
                }
                ctx.check_style(&b.style_name, 0x40, &mut emit);
            }
            Err(e) => emit(Warning, 99006, format!("Could not check BarGraph style ({e}).")),
        },
        "Meter" => match crate::widgets::meter::Meter::parse(node.class_data()) {
            Ok(m) => {
                ctx.navigation.security(&node.name(), &m.security_group);
                if let Err(e) = m.validate_editor() {
                    emit(Error, 99027, e);
                }
                ctx.check_style(&m.style_name, 0x20, &mut emit);
            }
            Err(e) => emit(Warning, 99006, format!("Could not check Meter style ({e}).")),
        },
        "TrendGraph" => match crate::widgets::trend::TrendGraph::parse(node.class_data()) {
            Ok(tg) => {
                ctx.conflicts.trend(node, &tg);
                if let Err(e) = tg.validate_node(node) {
                    emit(Error, 99012, e);
                }
            }
            Err(e) => emit(Warning, 99006, format!("TrendGraph could not be checked ({e}).")),
        },
        "Lamp" => match Lamp::parse(node.class_data()) {
            Ok(l) => {
                if let crate::widgets::lamp::Style::Name(key) = &l.style {
                    ctx.check_style(key, 2, &mut emit);
                }
                if !l.n_state {
                    return None;
                }
                let (control, width) = match &l.source {
                    LampSource::Bits(_) => (control::BITS, None),
                    LampSource::Word { control, expr } => {
                        (*control, vars.get(&actions::expr_text(expr)).filter(|v| v.data_type == ExprType::Int).map(|v| v.bit_width))
                    }
                };
                if let Err(e) = check_lamp(l.states, control, width) {
                    emit(Error, 99010, e);
                }
            }
            Err(e) => emit(Warning, 99006, format!("Lamp could not be checked ({e}).")),
        },
        "AlarmSummary" if !ctx.groups.is_empty() => match AlarmSummary::parse(node.class_data()) {
            Ok(a) => {
                ctx.alarms.summary(&node.name(), &a, &ctx.groups);
                check_alarm(a.group_name_id(), &a.alarm_group_name, &ctx.groups, &mut emit)
            }
            Err(e) => emit(Warning, 99006, format!("AlarmSummary could not be checked ({e}).")),
        },
        _ => {}
    }
    None
}

fn check_alarm(id: u32, name: &str, groups: &[(u32, String)], emit: &mut impl FnMut(Severity, u32, String)) {
    let by_id = groups.iter().find(|(n, _)| *n == id);
    let by_name = groups.iter().find(|(_, s)| s.eq_ignore_ascii_case(name));
    match (by_id, by_name) {
        (Some(_), Some((n, _))) if *n == id => {}
        (Some((_, actual)), Some((other, _))) => emit(
            Error,
            99005,
            format!("AlarmSummary ID {id} selects '{actual}' but '{name}' selects {other}. Re-select the intended alarm group."),
        ),
        (Some((_, actual)), None) => emit(
            Warning,
            99005,
            format!("AlarmSummary ID {id} selects '{actual}' but the stored name is '{name}'. Verify the group in Designer."),
        ),
        (None, Some((actual, _))) => {
            emit(Warning, 99005, format!("AlarmSummary '{name}' has ID {actual} but stores unknown ID {id}. Verify the group in Designer."))
        }
        (None, None) => emit(Error, 99005, format!("AlarmSummary has no matching alarm group for ID {id} or name '{name}'.")),
    }
}

/// Validate before serializing clipboard and disk objects. In particular,
/// oversized lists might be unreadable by the next validation pass.
pub(crate) fn preflight_switch(s: &crate::widgets::switch::Switch) -> Result<(), String> {
    if s.mask & crate::widgets::switch::mask::HOLD_DELAY != 0 {
        crate::widgets::switch::validate_hold_delay(s.hold_delay).map_err(|e| format!("[MCP] Error 99008: {e}"))?;
    }
    let mut errors = Vec::new();
    check_lists((&s.on_touch, &s.while_pressed, &s.on_release), &|_| None, &mut |sev, code, msg| {
        if sev == Error {
            errors.push(format!("[MCP] Error {code}: {msg}"));
        }
    });
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

fn check_lists(
    (touch, held, release): (&[Action], &[Action], &[Action]),
    resolve: &super::writes::Resolve,
    emit: &mut impl FnMut(Severity, u32, String),
) {
    let count = touch.len() + held.len() + release.len();
    if count > 32 {
        emit(Error, 99001, format!("Switch has {count} operations across its three events. Designer allows 32."));
    }
    for (event, ops) in [(SwitchEvent::Touch, touch), (SwitchEvent::Held, held), (SwitchEvent::Release, release)] {
        super::java::check_actions(ops, event.label(), resolve, emit);
        let mut unique = std::collections::BTreeSet::new();
        for (i, action) in ops.iter().enumerate() {
            let kind = action.op.kind();
            let at = format!("{} #{} ({})", event.label(), i + 1, actions::native_op_name(kind));
            if !event.supports(kind) {
                emit(Error, 99003, format!("{at} is unavailable for this switch event."));
            }
            // The editor keeps bottom actions last, including a decision
            // that contains one. Uniqueness is scoped to the current event.
            if i + 1 != ops.len() && must_be_last(&action.op) {
                emit(Error, 99002, format!("{at} must be the last operation in its event."));
            }
            let mut in_action = std::collections::BTreeSet::new();
            collect_unique(&action.op, &mut in_action);
            for k in in_action {
                if !unique.insert(k) {
                    emit(Error, 99002, format!("{at} repeats {} in the same event.", actions::native_op_name(k)));
                }
            }
        }
    }
}

// Switch.dll 6.3.1.32 0x618a3e80 adds states 0x0c, 0x0d, 0x0e.
// HMIManagers.dll expands the groups at 0x63189950 (6.3.0.103: 0x63189a30).
// Only apply these sets to direct switch entries. Other action owners and
// decision branches have their own operation selectors.
#[derive(Clone, Copy)]
enum SwitchEvent {
    Touch,
    Held,
    Release,
}

impl SwitchEvent {
    fn label(self) -> &'static str {
        match self {
            Self::Touch => "WhenTouch",
            Self::Held => "WhileTouch",
            Self::Release => "WhenRelease",
        }
    }

    fn supports(self, k: u32) -> bool {
        if matches!(self, Self::Held) {
            return matches!(k, 0x0b..=0x0c | 0x2a..=0x2d | 0x5a | 0xce | 0xcf | 0xd1 | 0xe1 | 0xe2);
        }
        // The release state removes panel/system, both momentary operations,
        // network configuration and self-download from the common groups.
        let common = matches!(k, 0 | 1 | 4 | 0x0a..=0x0f | 0x1e..=0x23 | 0x28..=0x37
            | 0x3c..=0x3e | 0x46..=0x47 | 0x5a | 0x64 | 0x6e..=0x6f | 0xc8..=0xd1
            | 0xdc..=0xdf | 0xe1..=0xe3 | 0xeb..=0xf0 | 0xf2 | 0xf4..=0xf7);
        common
            || (matches!(self, Self::Touch)
                && matches!(k, 2 | 3 | 0x14..=0x15 | 0x50..=0x57
            | 0x70..=0x7c | 0x81..=0x86 | 0x88 | 0x8a..=0x8c | 0xe0 | 0xf3 | 0xf8 | 0xf9 | 0xfc))
    }
}

// CNativeActionCtrl::IsAtBottomAction. Logout (0x55) is deliberately absent.
fn must_be_last(op: &Op) -> bool {
    match op {
        Op::Decision { if_true, if_false, .. } => if_true.iter().chain(if_false).any(|a| must_be_last(&a.op)),
        Op::Other { kind: 0xf9, strings, .. } => strings.first().and_then(|s| s.encode_utf16().nth(1)) == Some(u16::from(b'1')),
        _ => matches!(op.kind(), 0x14 | 0x15 | 0x50..=0x54 | 0xfa | 0xfb),
    }
}

fn collect_unique(op: &Op, found: &mut std::collections::BTreeSet<u32>) {
    match op {
        Op::Decision { if_true, if_false, .. } => {
            for a in if_true.iter().chain(if_false) {
                collect_unique(&a.op, found);
            }
        }
        _ if matches!(op.kind(), 0xe0 | k::CONTROLLER_START | k::CONTROLLER_STOP) => {
            found.insert(op.kind());
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::{action::ACTION_VERSION, expr::Expr};

    fn act(op: Op) -> Action {
        Action { version: ACTION_VERSION, reserved: 0, internal_id: 1, op }
    }

    fn findings(lists: Lists) -> Vec<(Severity, u32)> {
        let mut found = vec![];
        let mut vars: HashMap<String, VarInfo> = HashMap::new();
        for (name, ty) in [("i", ExprType::Int), ("b", ExprType::Bool)] {
            vars.insert(name.into(), VarInfo { name: name.into(), data_type: ty, array_len: None, is_read_only: false, bit_width: 16 });
        }
        check_lists((&lists.0, &lists.1, &lists.2), &|name| vars.get(name).map(|v| v.data_type.into()), &mut |sev, c, _| found.push((sev, c)));
        found
    }

    #[test]
    fn popup_dimensions_follow_target_limits() {
        use crate::screens::validate_popup_size as check;
        assert!(check(None, Some("320x240"), Some(8), Some(8)).is_ok());
        assert!(check(None, Some("320x240"), Some(320), Some(240)).is_ok());
        assert!(check(None, Some("320x240"), Some(321), None).is_err());
        assert!(check(None, Some("320x240"), None, Some(241)).is_err());
        assert!(check(None, None, Some(7), None).is_err());
        assert!(check(None, None, None, Some(7)).is_err());
        assert!(check(Some("Model_XBTGH2460"), Some("640x480"), Some(41), None).is_err());
        assert!(check(Some("GP2401-T"), Some("640x480"), Some(40), Some(41)).is_ok());
        assert!(check(Some("Model_HMIGTO5310"), Some("640x480"), Some(41), Some(41)).is_ok());
    }

    #[test]
    fn switch_script_integrity_in_each_event() {
        for i in 0..3 {
            let mut lists = [vec![], vec![], vec![]];
            lists[i].push(act(Op::Script { source: "A.write(1);".into(), compiled: "end:{TagDB.B.write(1);}".into() }));
            let [touch,held,release] = lists;
            assert_eq!(findings((touch,held,release)), [(Error,99044)]);
        }
    }

    #[test]
    fn checks_switch_events_and_limits_across_lists() {
        let set = act(Op::BitSet(Expr::bit_dest("b")));
        let add = act(Op::WordAdd { dest: Expr::word_dest("i"), value: Expr::word_dest("i") });
        let panel = act(Op::ChangePanel("1".into()));
        assert!(findings((vec![set.clone(); 30], vec![add.clone()], vec![set.clone()])).is_empty());
        assert_eq!(findings((vec![set.clone(); 31], vec![add], vec![set.clone()])), [(Error, 99001)]);
        assert_eq!(findings((vec![panel.clone(), panel.clone()], vec![], vec![])), [(Error, 99002)]);
        assert_eq!(findings((vec![], vec![], vec![panel.clone()])), [(Error, 99003)]);
        assert_eq!(findings((vec![panel.clone(), set.clone()], vec![], vec![])), [(Error, 99002)]);
        assert_eq!(findings((vec![], vec![set, act(Op::PopupClose("-1".into()))], vec![])), [(Error, 99003); 2]);
        assert_eq!(findings((vec![], vec![panel], vec![])), [(Error, 99003)]);
    }

    #[test]
    fn checks_known_scalar_destinations_and_word_events() {
        let bit = act(Op::BitSet(Expr::bit_dest("i")));
        let word = act(Op::WordSet { dest: Expr::word_dest("b"), value: Expr::bit_dest("b") });
        assert_eq!(findings((vec![bit, word], vec![], vec![])), [(Error, 99004); 2]);
        let add = act(Op::WordAdd { dest: Expr::word_dest("i"), value: Expr::word_dest("i") });
        let set = act(Op::WordSet { dest: Expr::word_dest("i"), value: Expr::word_dest("i") });
        assert_eq!(findings((vec![], vec![add, set], vec![])), [(Error, 99003)]);
    }

    #[test]
    fn distinguishes_missing_stale_and_conflicting_alarm_links() {
        let groups = [(50, "Main".into()), (777, "Other".into())];
        let mut v = Vec::new();
        for (id, name) in [(50, "MAIN"), (50, "Old"), (99, "Other"), (777, "Main"), (0, "Unknown")] {
            check_alarm(id, name, &groups, &mut |sev, _, _| v.push(sev));
        }
        assert_eq!(v, [Warning, Warning, Error, Error]);
    }

    fn other(kind: u32) -> Action {
        act(Op::Other { kind, exprs: vec![], strings: vec![] })
    }

    #[test]
    fn switch_events_use_designer_groups() {
        assert_eq!((0..=255).filter(|&k| SwitchEvent::Touch.supports(k)).count(), 108);
        assert_eq!((0..=255).filter(|&k| SwitchEvent::Release.supports(k)).count(), 68);
        let held: Vec<_> = (0..=255).filter(|&k| SwitchEvent::Held.supports(k)).collect();
        assert_eq!(held, [11, 12, 42, 43, 44, 45, 90, 206, 207, 209, 225, 226]);
        for k in [2, 3, 20, 21, 80, 81, 82, 83, 84, 85, 86, 87, 0xe0, 0xf3, 0xf8, 0xf9, 0xfc] {
            assert!(SwitchEvent::Touch.supports(k));
            assert!(!SwitchEvent::Held.supports(k));
            assert!(!SwitchEvent::Release.supports(k));
        }
        for k in [0, 1, 4, 10, 34, 52, 90, 0xf7] {
            assert!(SwitchEvent::Release.supports(k));
        }
        assert!(findings((vec![other(k::LOGOUT), act(Op::PreviousPanel)], vec![], vec![])).is_empty());
        assert_eq!(findings((vec![other(k::LOGIN_SCREEN), act(Op::PreviousPanel)], vec![], vec![])), [(Error, 99002)]);
        assert_eq!(findings((vec![other(0xe0), other(0xe0)], vec![], vec![])), [(Error, 99002)]);
        assert_eq!(
            findings((
                vec![act(Op::Decision { cond: Expr::bit_dest("b"), if_true: vec![act(Op::PreviousPanel)], if_false: vec![] }), other(0x55)],
                vec![],
                vec![]
            )),
            [(Error, 99002)]
        );
    }

    #[test]
    fn numeric_properties_use_combined_limits() {
        use crate::widgets::display::{fmt, Bound, DataDisplay, DisplaySpec};
        let mut spec = DisplaySpec::new("i");
        for (float, format, whole, decimal, ok) in [
            (false, fmt::DEC, 1, 9, true),
            (false, fmt::DEC, 9, 2, false),
            (false, fmt::DEC, 0, 0, false),
            (false, fmt::HEX, 8, 0, true),
            (false, fmt::HEX, 9, 0, false),
            (false, fmt::BIN, 32, 0, true),
            (false, fmt::BIN, 33, 0, false),
            (false, fmt::OCT, 11, 0, true),
            (false, fmt::OCT, 12, 0, false),
            (true, fmt::FIXED, 1, 16, true),
            (true, fmt::FIXED, 2, 16, false),
            (true, fmt::AUTO, 17, 0, true),
            (true, fmt::AUTO, 17, 1, false),
            (true, fmt::SCIENTIFIC, 1, 0, false),
            (true, fmt::SCIENTIFIC, 1, 5, true),
            (true, fmt::SCIENTIFIC, 1, 6, false),
        ] {
            let mut dd = DataDisplay::numeric(&spec, float, whole, decimal);
            dd.format = format;
            assert_eq!(dd.checked_bytes().is_ok(), ok, "{float} {format} {whole} {decimal}");
        }
        for (length, ok) in [(0, false), (1, true), (100, true), (101, true), (300, true), (301, false)] {
            assert_eq!(DataDisplay::string(&spec, length).checked_bytes().is_ok(), ok);
        }
        spec.input = true;
        for (min, max, ok) in [("-1", "0", true), ("0", "0", true), ("2", "1", false), ("NaN", "3", false)] {
            spec.range = Some((Bound::Const(min), Bound::Const(max)));
            assert_eq!(DataDisplay::numeric(&spec, false, 5, 0).checked_bytes().is_ok(), ok);
        }
        spec.range = Some((Bound::Var("Low"), Bound::Const("1")));
        assert!(DataDisplay::numeric(&spec, false, 5, 0).checked_bytes().is_ok());
    }

    #[test]
    fn check_input_and_lamp_limits() {
        use crate::widgets::{lamp::control as c, nativelist::validate_settings as list, switch::validate_hold_delay};
        for (delay, ok) in [(0, false), (1, true), (60, true), (61, false)] {
            assert_eq!(validate_hold_delay(delay).is_ok(), ok);
            assert_eq!(list(255, 1, 2, 6, Some(delay), "Tag").is_ok(), ok);
        }
        assert!(list(1, 0, 0, 7, None, "Tag").is_err());
        assert!(list(256, 0, 0, 0, None, "Tag").is_err());
        assert!(list(1, 0, 0, 1, None, "A+B").is_err());
        assert!(list(1, 0, 0, 0, None, "A+B").is_ok());
        assert!(list(1, 0, 0, 1, None, "A[B+1]").is_ok());
        for (control, width, max) in
            [(c::BITS, None, 32), (c::WORD_BY_VALUE, None, 31), (c::WORD_BY_BIT, Some(16), 17), (c::WORD_BY_BIT, Some(32), 32)]
        {
            assert!(check_lamp(2, control, width).is_err());
            assert!(check_lamp(3, control, width).is_ok());
            assert!(check_lamp(max, control, width).is_ok());
            assert!(check_lamp(max + 1, control, width).is_err());
        }
    }
    #[test]
    fn field_and_resource_checks_respect_scope_and_kind() {
        let mut ctx =
            TargetChecks { resources: Some(HashMap::from([((0, "lib".into()), 2), ((1, "lib".into()), 3)])), ..Default::default() };
        let mut found = vec![];
        let mut emit = |sev, code, _| found.push((sev, code));
        for id in [0, 0, 0x7fffffff, 42, 42, 0x80000000] {
            ctx.check_field(id, "Input", &mut emit);
        }
        TargetChecks::default().check_field(42, "Other", &mut emit);
        ctx.check_resource(1, "Lib", 3, &mut emit);
        ctx.check_resource(0, "LIB", 3, &mut emit);
        ctx.check_resource(0, "Missing", 1, &mut emit);
        assert_eq!(found, [(Warning, 99011), (Error, 99011), (Error, 99009), (Warning, 99009)]);
    }
}
