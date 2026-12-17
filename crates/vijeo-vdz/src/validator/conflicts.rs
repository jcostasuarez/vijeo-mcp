//! Target-local potential write conflicts. A trigger overlap is not a runtime trace.
use super::{java, synchronization::timing::period, writes};
use crate::{
    actions::{self, native_kind as k, StoredAction, Trigger},
    objects::Node,
    screens::{self, ScreenFile},
    tagdb::TagDb,
    widgets::{
        action::{
            touch::{TouchAnimation, TouchOp, TouchWordSource},
            Action, Op,
        },
        expr::is_valid_var_path,
    },
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Scope {
    #[default]
    Global,
    Base(u32),
    Master(u32),
    Popup(u32, u32),
}
impl Scope {
    fn overlaps(self, other: Self) -> bool {
        use Scope::*;
        match (self, other) {
            (Base(a), Base(b)) | (Master(a), Master(b)) => a == b,
            (Popup(w, a), Popup(v, b)) => w != v || a == b,
            _ => true,
        }
    }
}

struct Actor {
    scope: Scope,
    location: String,
    trigger: Option<Trigger>, // None for operator events
    guard: Option<String>,
    effects: Vec<Effect>,
}
#[derive(Default, PartialEq, Eq, PartialOrd, Ord)]
struct Effect {
    name: String,
    bit: Option<u8>,
    literal: Option<String>,
    reads: BTreeSet<String>,
    modifies: bool,
}

fn canonical(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

fn guard(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase()
}

fn exclusive(a: &Actor, b: &Actor) -> bool {
    if !a.scope.overlaps(b.scope) {
        return true;
    }
    if let (Some(x), Some(y)) = (&a.guard, &b.guard) {
        if x.strip_prefix('!') == Some(y) && is_valid_var_path(y) || y.strip_prefix('!') == Some(x) && is_valid_var_path(x) {
            return true;
        }
    }
    false
}

fn periodic(t: &Option<Trigger>) -> bool {
    matches!(t, Some(Trigger::Periodic { .. }))
}

fn overlap(a: &Actor, b: &Actor) -> bool {
    if exclusive(a, b) {
        return false;
    }
    if periodic(&a.trigger) || periodic(&b.trigger) {
        let other = if periodic(&a.trigger) { &b.trigger } else { &a.trigger };
        return !matches!(other,Some(Trigger::Event{event}) if matches!(event.as_str(),"OnStartup"|"OnShutdown"|"OnOpen"|"OnClose"));
    }
    use Trigger::*;
    match (&a.trigger, &b.trigger) {
        (
            Some(Scheduled { kind: k, hour: h, minute: m, repeat_minutes: r, days_mask: d }),
            Some(Scheduled { kind: l, hour: i, minute: n, repeat_minutes: s, days_mask: e }),
        ) => {
            if k == "Weekly" && l == "Weekly" && d & e == 0 {
                return false;
            }
            let (mut x, mut y) = (u32::from(*h) * 60 + u32::from(*m), u32::from(*i) * 60 + u32::from(*n));
            while x < 1440 && y < 1440 {
                if x == y {
                    return true;
                }
                if x < y && *r > 0 {
                    x += u32::from(*r)
                } else if y < x && *s > 0 {
                    y += u32::from(*s)
                } else {
                    break;
                }
            }
            false
        }
        (Some(Conditional { variable: x, condition: p }), Some(Conditional { variable: y, condition: q })) => {
            !x.is_empty() && x.eq_ignore_ascii_case(y) && (p == q || p == "OnDataChange" || q == "OnDataChange")
        }
        (Some(Event { event }), None) | (None, Some(Event { event })) => event == "WhenTouch",
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

// Only compare static receivers. A dynamic subscript may refer to a different element.
pub(super) fn path(t: &[&str]) -> Option<String> {
    let mut end = t.len();
    let mut parts = vec![];
    loop {
        let mut index = None;
        if t[..end].ends_with(&["]"]) {
            let [.., "[", n, "]"] = &t[..end] else { return None };
            index = Some(n.parse::<u32>().ok()?);
            end -= 3;
        }
        let name = *t.get(end.checked_sub(1)?)?;
        if !is_valid_var_path(name) {
            return None;
        }
        parts.push(if let Some(n) = index { format!("{name}[{n}]") } else { name.to_owned() });
        end -= 1;
        if end == 0 || t[end - 1] != "." {
            break;
        }
        end -= 1;
    }
    parts.reverse();
    Some(parts.join("."))
}

fn key(db: &TagDb, name: &str) -> Option<String> {
    let (base, suffix) = name.split_once('[').map_or((name, None), |(a, b)| (a, Some(b)));
    if !is_valid_var_path(base) || writes::read_only(base) {
        return None;
    }
    let ty = db.declared_type(base)?;
    if let Some(s) = suffix {
        let idx = s.strip_suffix(']')?.parse::<u32>().ok()?;
        let array = db.data_type(ty)?.array?;
        if idx >= array.length {
            return None;
        }
        return Some(format!("{}[{idx}]", canonical(base)));
    }
    if db.data_type(ty).is_some_and(|t| t.array.is_some()) {
        return None;
    }
    Some(canonical(base))
}

pub(super) fn literal(t: &[&str]) -> Option<String> {
    match t {
        ["true"] => Some("1".into()),
        ["false"] => Some("0".into()),
        [s] if s.starts_with('"') => Some(s.to_string()),
        [s] if s.starts_with(|c: char| c.is_ascii_digit() || c == '.') => {
            s.trim_end_matches(['f', 'F', 'd', 'D']).parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v.to_string())
        }
        _ => super::numeric::integer_constant(t).map(|n| n.to_string()),
    }
}

fn native(db: &TagDb, dest: &str, src: Option<&str>, modifies: bool, out: &mut Vec<Effect>) {
    let Some(name) = key(db, dest) else { return };
    let mut w = Effect { name, modifies, ..Default::default() };
    if let Some(s) = src {
        if let Some(input) = key(db, s) {
            w.reads.insert(input);
        } else if !modifies && s.len() < 4096 {
            if let Some(raw) = crate::lint::comparison_tokens(s) {
                w.literal = literal(&java::normalize(&raw, false))
            }
        }
    }
    out.push(w);
}

fn script(db: &TagDb, source: &str, compiled: &str, out: &mut Vec<Effect>) {
    // Prefer the executable body. Source/compiled integrity is checked separately.
    let built = compiled.trim_start().starts_with("end:");
    let src = if built { compiled } else { source };
    if src.len() > 256 * 1024 {
        return;
    }
    let Some((raw, pos)) = crate::lint::positioned_tokens(src) else { return };
    // Keep the lexical fallback for unsupported Java and ternaries. For
    // structured scripts use source coordinates so repeated writes to the
    // same tag on different paths are not confused after normalization.
    let is_write = |s: &str| matches!(s, "write" | "XW" | "add");
    let live = if raw.iter().any(|s| s == "?") {
        None
    } else {
        super::flow::calls_from_tokens(&raw, &pos, built, &writes::resolver(db))
            .map(|calls| calls.into_iter().filter(|c| is_write(&c.method)).map(|c| (c.line, c.column)).collect::<BTreeSet<_>>())
    };
    let mut sites = raw.windows(3).enumerate().filter(|(_, w)| w[0] == "." && is_write(&w[1]) && w[2] == "(").map(|(idx, _)| pos[idx]);
    let t = java::normalize(&raw, built);
    for (i, w) in t.windows(3).enumerate() {
        if w[0] != "." || w[2] != "(" || !matches!(w[1], "write" | "XW" | "add") {
            continue;
        }
        if let (Some(known), Some(site)) = (&live, sites.next()) {
            if !known.contains(&site) {
                continue;
            }
        }
        let Some(name) = path(&t[..i]).and_then(|s| key(db, &s)) else { continue };
        let mut effect = Effect { name, modifies: w[1] == "add", ..Default::default() };
        let mut depth = 0;
        let first_arg = i + 3;
        let mut start = first_arg;
        for j in first_arg..t.len().min(first_arg + 2048) {
            match t[j] {
                "(" | "[" => depth += 1,
                "," if depth == 0 && w[1] == "XW" && start == i + 3 => {
                    effect.bit = super::numeric::integer_constant(&t[start..j]).and_then(|n| n.try_into().ok());
                    start = j + 1;
                }
                "," if depth == 0 => break, // indexed block write
                ")" if depth == 0 => {
                    if w[1] == "XW" && effect.bit.is_none() {
                        break;
                    }
                    if !effect.modifies {
                        effect.literal = literal(&t[start..j]);
                    }
                    for (k, read) in t[start..j].windows(3).enumerate() {
                        if read[0] == "." && matches!(read[1], "getIntValue" | "getFloatValue" | "getStringValue") && read[2] == "(" {
                            if let Some(input) = path(&t[start..start + k]).and_then(|s| key(db, &s)) {
                                effect.reads.insert(input);
                            }
                        }
                    }
                    effect.modifies |= effect.reads.contains(&effect.name);
                    out.push(effect);
                    break;
                }
                ")" | "]" => depth -= 1,
                _ => {}
            }
        }
    }
}

fn ops(db: &TagDb, list: &[Action], out: &mut Vec<Effect>) {
    use actions::expr_text as text;
    for a in list {
        match &a.op {
            Op::Script { source, compiled } => script(db, source, compiled, out),
            Op::Decision { cond, if_true, if_false } => {
                let known = super::flow::constant_condition(&text(cond));
                if known != Some(false) {
                    ops(db, if_true, out)
                }
                if known != Some(true) {
                    ops(db, if_false, out)
                }
            }
            Op::BitSet(e) => native(db, &text(e), Some("1"), false, out),
            Op::BitReset(e) => native(db, &text(e), Some("0"), false, out),
            Op::BitToggle(e) | Op::BitMomentaryOn(e) | Op::BitMomentaryOff(e) => native(db, &text(e), None, true, out),
            Op::WordSet { dest, value } => native(db, &text(dest), Some(&text(value)), false, out),
            Op::WordAdd { dest, value } | Op::WordSubtract { dest, value } => native(db, &text(dest), Some(&text(value)), true, out),
            Op::Other { kind: k::STRING_ADD | k::STRING_OVERWRITE, exprs, .. } if exprs.len() == 2 => {
                native(db, &text(&exprs[0]), Some(&text(&exprs[1])), a.op.kind() == k::STRING_ADD, out)
            }
            _ => {}
        }
    }
}

#[derive(Default)]
pub(crate) struct Audit {
    commands: super::commands::Audit,
    recipes: super::recipes::Audit,
    history: super::history::Audit,
    actors: Vec<Actor>,
    current: Option<(Scope, String)>,
}
impl Audit {
    pub(crate) fn new(
        db: &TagDb,
        streams: &BTreeMap<String, Vec<u8>>,
        panels: &[ScreenFile],
        alarms: &mut super::alarms::Audit,
        navigation: &mut super::navigation::Audit,
        config: Option<&vijeo_core::TargetConfig>,
    ) -> Self {
        let mut audit =
            Self { history: super::history::Audit::new(db, streams), recipes: super::recipes::Audit::new(db, streams), ..Self::default() };
        audit.commands.sync = super::synchronization::Audit::configured(db, config);
        audit.commands.freshness = super::freshness::Audit::new(db, config);
        audit.commands.access = super::access::Audit::new(streams, panels);
        for (_, bytes) in streams.iter().filter(|(p, _)| p.ends_with("/FunctionKeyManagerStream")) {
            if let Ok(keys) = crate::peripherals::function_keys::parse_function_key_stream(bytes) {
                for (group, keys) in [("Primary", keys.primary_keys), ("Secondary", keys.secondary_keys)] {
                    for key in keys {
                        audit.commands.key(db, &format!("{group} key {}", key.key_def), &key);
                        navigation.security(&format!("{group} key {}", key.key_def), &key.security_group_id);
                        for state in key.states {
                            let mut effects = vec![];
                            if !key.interlock_enabled
                                || !key.interlock_expr.as_ref().is_some_and(|e| super::flow::constant_condition(&e.raw) == Some(false))
                            {
                                audit.history.ops(
                                    db,
                                    &format!("{group} key {} state {}", key.key_def, state.condition_raw),
                                    &state.actions,
                                    false,
                                );
                                audit.recipes.ops(
                                    db,
                                    &format!("{group} key {} state {}", key.key_def, state.condition_raw),
                                    &state.actions,
                                );
                            }
                            navigation.ops(&state.actions, false);
                            alarms.ops(&state.actions);
                            ops(db, &state.actions, &mut effects);
                            audit.add(format!("{group} key {} state {}", key.key_def, state.condition_raw), None, None, effects);
                        }
                    }
                }
            }
        }
        audit
    }
    fn add(&mut self, location: String, trigger: Option<Trigger>, guard: Option<String>, mut effects: Vec<Effect>) {
        if effects.is_empty() {
            return;
        }
        effects.sort();
        effects.dedup();
        if periodic(&trigger) {
            for e in &effects {
                self.recipes.periodic(&e.name, &location)
            }
        }
        let scope = self.current.as_ref().map_or(Scope::Global, |p| p.0);
        self.actors.push(Actor { scope, location, trigger, guard, effects })
    }
    pub(crate) fn panel(&mut self, s: &ScreenFile) {
        self.commands.access.panel(s);
        let scope = match (s.group, &s.window) {
            (screens::MASTER, _) => Scope::Master(s.id),
            (_, Some((_, w))) => Scope::Popup(*w, s.id),
            _ => Scope::Base(s.id),
        };
        self.current = Some((scope, format!("{} (P{})", s.label(), s.id)));
    }
    pub(crate) fn stored(&mut self, db: &TagDb, a: &StoredAction) {
        let interlock = a.interlock.as_deref().map(guard);
        if matches!(interlock.as_deref(), Some("false" | "0")) {
            return;
        }
        let owner = self.current.as_ref().map_or("Global", |p| p.1.as_str());
        let mut effects = vec![];
        let id = self.current.as_ref().and_then(|(s, _)| match s {
            Scope::Base(id) | Scope::Master(id) | Scope::Popup(_, id) => Some(*id),
            _ => None,
        });
        let lifecycle = self.history.lifecycle(id, &a.trigger);
        self.history.ops(db, &format!("{owner} action #{}", a.index), &a.operations, lifecycle);
        self.recipes.ops(db, &format!("{owner} action #{}", a.index), &a.operations);
        self.commands.stored(db, &format!("{owner} action #{}", a.index), a, self.current.is_none());
        ops(db, &a.operations, &mut effects);
        self.add(format!("{owner} action #{} ({})", a.index, a.trigger.display()), Some(a.trigger.clone()), interlock, effects);
    }
    pub(crate) fn trend(&mut self, node: &Node, t: &crate::widgets::trend::TrendGraph) {
        if let Some((_, panel)) = &self.current {
            self.history.trend(&format!("{panel} / {}", node.name()), t)
        }
    }
    pub(crate) fn smart_security(&mut self, node: &Node) {
        if let Some((_, panel)) = &self.current {
            if let Some(id) = crate::widgets::smartobj::item_id(node) {
                self.commands.access.user_manager(&id, panel);
            }
        }
    }
    pub(crate) fn command_switch(&mut self, db: &TagDb, node: &Node, s: &crate::widgets::switch::Switch) {
        if let Some((_, panel)) = &self.current {
            if ![&s.interlock, &s.visibility].into_iter().flatten().any(|e| super::flow::constant_condition(&e.raw) == Some(false)) {
                for (phase, list) in [("WhenTouch", &s.on_touch), ("WhileTouch", &s.while_pressed), ("WhenRelease", &s.on_release)] {
                    self.history.ops(db, &format!("{panel} / {} / {phase}", node.name()), list, false);
                    self.recipes.ops(db, &format!("{panel} / {} / {phase}", node.name()), list);
                }
            }
            self.commands.switch(db, &format!("{panel} / {}", node.name()), s);
        }
    }
    pub(crate) fn switch(&mut self, db: &TagDb, node: &Node, lists: [&[Action]; 3]) {
        let Some((_, panel)) = self.current.clone() else { return };
        for (phase, list) in ["WhenTouch", "WhileTouch", "WhenRelease"].into_iter().zip(lists) {
            if list.is_empty() {
                continue;
            }
            let mut effects = vec![];
            ops(db, list, &mut effects);
            self.add(format!("{panel} / {} / {phase}", node.name()), None, None, effects)
        }
    }
    pub(crate) fn touch(&mut self, db: &TagDb, node: &Node, alarms: &mut super::alarms::Audit, navigation: &mut super::navigation::Audit) {
        let Some((_, panel)) = &self.current else { return };
        let Some(Ok(t)) = TouchAnimation::from_node(node) else { return };
        if !t.enable_touch {
            return;
        }
        let label = format!("{panel} / {}", node.name());
        self.recipes.touch(db, &label, &t);
        self.commands.touch(db, &label, &t);
        for (i, row) in t.rows.into_iter().enumerate() {
            let mut effects = vec![];
            if row.condition.as_ref().is_some_and(|e| super::flow::constant_condition(&e.raw) == Some(false)) {
                navigation.blocked_touch(&label, i + 1);
                continue;
            }
            navigation.touch(&row.op);
            if let TouchOp::Bit { dest, .. } | TouchOp::Word { dest, .. } = &row.op {
                self.history.writer(&dest.ui_string(), &format!("{label} / Touch row {}", i + 1));
            }
            match row.op {
                TouchOp::Script { source, .. } => {
                    self.history.script(db, &format!("{label} / Touch row {}", i + 1), &source, "", false);
                    alarms.script(&source, "");
                    script(db, &source, "", &mut effects);
                }
                TouchOp::Bit { op, dest } => native(
                    db,
                    &dest.ui_string(),
                    match op {
                        0 => Some("1"),
                        1 => Some("0"),
                        _ => None,
                    },
                    op > 1,
                    &mut effects,
                ),
                TouchOp::Word { dest, source, .. } => {
                    let s = match source {
                        TouchWordSource::Constant(v) => Some(v),
                        TouchWordSource::Expr(e) => Some(e.ui_string()),
                        _ => None,
                    };
                    native(db, &dest.ui_string(), s.as_deref(), false, &mut effects)
                }
                _ => continue,
            }
            self.add(format!("{label} / Touch row {}", i + 1), None, None, effects)
        }
    }

    pub(crate) fn report(self, mut emit: impl FnMut(u32, String)) {
        let mut writers: BTreeMap<&str, Vec<(usize, &Effect)>> = BTreeMap::new();
        let mut events = Graph::new();
        let mut data = Graph::new();
        for (id, a) in self.actors.iter().enumerate() {
            for w in &a.effects {
                writers.entry(&w.name).or_default().push((id, w));
                if let Some(Trigger::Conditional { variable, condition }) = &a.trigger {
                    let source = canonical(variable);
                    if is_valid_var_path(&source) && (source != w.name || w.modifies && condition == "OnDataChange") {
                        events.entry(source).or_default().insert((w.name.clone(), id));
                    }
                }
                if a.trigger.is_some() {
                    for input in &w.reads {
                        if input != &w.name {
                            data.entry(input.clone()).or_default().insert((w.name.clone(), id));
                        }
                    }
                }
            }
        }
        let mut budget = 200_000;
        let mut count = 0;
        let mut seen = BTreeSet::new();
        // Only infer the producer period for an unambiguous single writer.
        let mut checked = 0;
        'dependencies: for (input, consumers) in &data {
            let Some(&[(producer, source)]) = writers.get(input.as_str()).map(Vec::as_slice) else { continue };
            if source.bit.is_some() {
                continue;
            }
            let a = &self.actors[producer];
            let Some(slow) = period(a.trigger.as_ref()) else { continue };
            for (output, consumer) in consumers {
                if checked >= 200_000 || count >= 100 {
                    break 'dependencies;
                }
                checked += 1;
                let b = &self.actors[*consumer];
                if let Some(fast) = period(b.trigger.as_ref()).filter(|ms| *ms < slow) {
                    if !exclusive(a, b) {
                        emit(99179,format!("{} computes '{output}' every {fast} ms using '{input}' written by {} every {slow} ms. Verify reuse of the previous sample.",b.location,a.location));
                        count += 1;
                    }
                }
            }
        }
        'outer: for (name, entries) in writers {
            for (i, &(left, x)) in entries.iter().enumerate() {
                for &(right, y) in &entries[i + 1..] {
                    if budget == 0 || count >= 200 {
                        break 'outer;
                    }
                    budget -= 1;
                    if left == right || x.bit.is_some() && y.bit.is_some() && x.bit != y.bit {
                        continue;
                    }
                    if x.bit == y.bit && x.literal.is_some() && x.literal == y.literal {
                        continue;
                    }
                    let (a, b) = (&self.actors[left], &self.actors[right]);
                    if !overlap(a, b) || !seen.insert((name, left, right)) {
                        continue;
                    }
                    let (code, kind) = if periodic(&a.trigger) && periodic(&b.trigger) && (x.reads.contains(name) || y.reads.contains(name))
                    {
                        (99178, "Periodic read-modify-write may lose a concurrent update")
                    } else if a.trigger.is_none() || b.trigger.is_none() {
                        (99063, "Operator and automatic writes may overlap")
                    } else if x.bit == y.bit && x.literal.is_some() && y.literal.is_some() {
                        (99061, "Conflicting constant writes")
                    } else {
                        (99062, "Multiple writers may overwrite each other")
                    };
                    let part = if x.bit == y.bit { x.bit.map(|n| format!(" bit {n}")).unwrap_or_default() } else { String::new() };
                    emit(code, format!("{kind} on '{name}'{part}: {} / {}.", a.location, b.location));
                    count += 1;
                }
            }
        }
        for (code, graph, kind) in [(99064, events, "Conditional trigger feedback"), (99065, data, "Circular read/write dependency")] {
            for start in graph.keys() {
                if budget == 0 || count >= 200 {
                    break;
                }
                let mut path = Vec::new();
                if cycle(&graph, &self.actors, start, start, &mut path, code == 99065, &mut budget) {
                    let mut names = vec![start.as_str()];
                    let mut owners = vec![];
                    for (next, id) in path {
                        names.push(next);
                        owners.push(self.actors[id].location.as_str());
                    }
                    emit(code, format!("{kind}: {}. Review {}.", names.join(" -> "), owners.join(" / ")));
                    count += 1;
                }
            }
        }
        if budget == 0 || count >= 200 {
            emit(99006, "Action conflict review reached its analysis limit. Additional conflicts may exist.".into())
        }
        self.history.report(&mut emit);
        self.recipes.report(&mut emit);
        self.commands.report(emit);
    }
}

type Graph = BTreeMap<String, BTreeSet<(String, usize)>>;
// Visit a cycle only from its smallest variable. Preserve the participating
// actors so two mutually exclusive panels cannot be joined through a global.
fn cycle<'a>(
    g: &'a Graph,
    actors: &[Actor],
    start: &str,
    current: &str,
    path: &mut Vec<(&'a str, usize)>,
    data: bool,
    budget: &mut usize,
) -> bool {
    if path.len() >= 8 {
        return false;
    }
    let Some(edges) = g.get(current) else { return false };
    for (next, id) in edges {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        if next.as_str() < start
            || path.iter().any(|&(n, prior)| {
                n == next
                    || prior == *id
                    || if data { !overlap(&actors[prior], &actors[*id]) } else { exclusive(&actors[prior], &actors[*id]) }
            })
        {
            continue;
        }
        path.push((next, *id));
        if next == start || cycle(g, actors, start, next, path, data, budget) {
            return true;
        }
        path.pop();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{swx, validator, vdz_validate, widgets::expr::Expr};
    use std::path::Path;

    fn seed() -> (swx::Cfb, TagDb) {
        let mut c = swx::open_vdz(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let mut db =
            TagDb::parse(swx::stream(&mut c, "/Services/TagDatabase").unwrap(), swx::stream(&mut c, "/Services/NameServer").unwrap())
                .unwrap();
        db.select(0).unwrap();
        for name in ["Speed", "Level", "Value"] {
            db.add_variable(name, "INT", &Default::default()).unwrap();
        }
        swx::write_stream(&mut c, "/Services/TagDatabase", &db.b).unwrap();
        swx::write_stream(&mut c, "/Services/NameServer", &db.ns).unwrap();
        (c, db)
    }
    fn every() -> Trigger {
        Trigger::Periodic { frequency: 1.0, scheduling: "Normal".into() }
    }
    fn stored(i: u32, trigger: Trigger, op: Op) -> StoredAction {
        StoredAction {
            index: i,
            trigger_id: i as u16,
            publish_to: 1,
            trigger,
            interlock: None,
            description: None,
            operations: vec![Action::new(op, 1)],
            interlock_expr: None,
            trigger_expr: None,
            description_null: true,
            description_raw: None,
            group_name_null: false,
        }
    }
    fn js(s: &str) -> Op {
        Op::Script { source: s.into(), compiled: String::new() }
    }
    fn findings(a: Audit) -> Vec<u32> {
        let mut codes = vec![];
        a.report(|code, _| codes.push(code));
        codes
    }

    #[test]
    fn both_validators_compare_executable_java_and_native_actions() {
        let (mut c, _) = seed();
        let component = swx::all_streams(&mut c)
            .into_iter()
            .find_map(|(p, _)| p.replace('\\', "/").split_once("/WindowList/BasePanelsList/").map(|(s, _)| s.to_owned()))
            .unwrap();
        let dir = format!("{component}/ActionsManagerStorage");
        c.create_storage_all(&dir).unwrap();
        for n in [1, 2] {
            let list = [
                stored(1, every(), Op::WordSet { dest: Expr::word_dest("Speed"), value: Expr::constant("1", "TagDB.Speed") }),
                stored(2, every(), Op::Script { source: "Speed.write(1);".into(), compiled: format!("end:{{TagDB.Speed.write({n},0);}}") }),
                stored(3, every(), Op::Other { kind: k::DELAY, exprs: vec![Expr::constant("1000", "")], strings: vec![] }),
            ];
            let bytes = actions::write_stream(&list, 2).unwrap();
            swx::write_stream(&mut c, &format!("{dir}/ActionsManagerStream"), &bytes).unwrap();
            let a = validator::collect_cfb(&mut c, None, None).unwrap();
            let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
            assert_eq!(a.diagnostics.iter().filter(|d| d.code == 99177).count(), 1);
            assert_eq!(b.diagnostics.iter().filter(|d| d.rule == "timing_integrity" && d.code == Some(99177)).count(), 1);
            let found: Vec<_> = a.diagnostics.iter().filter(|d| d.code == 99061).collect();
            assert_eq!(found.len(), usize::from(n == 2));
            assert_eq!(b.diagnostics.iter().filter(|d| d.rule == "action_conflict" && d.code == Some(99061)).count(), found.len());
            if n == 2 {
                assert!(found[0].line.contains("action #1") && found[0].line.contains("action #2"))
            }
        }
    }

    #[test]
    fn disabled_switch_does_not_compete_with_a_periodic_write() {
        use crate::{
            objects::{PanelObjects, EMPTY_EXTENSION},
            widgets::{
                anim,
                hmi::{ColorBlock, StateColors},
                switch::{ButtonSpec, Switch},
            },
        };
        let (mut c, _) = seed();
        let streams = swx::all_streams(&mut c).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        let p = screens::screens(&streams).into_iter().find(|p| p.group == screens::BASE).unwrap();
        let dir = format!("{}/ActionsManagerStorage", crate::panel_ops::comp_dir_of(&p.dir));
        c.create_storage_all(&dir).unwrap();
        let actions = actions::write_stream(&[stored(1, every(), js("Speed.write(1);"))], 2).unwrap();
        swx::write_stream(&mut c, &format!("{dir}/ActionsManagerStream"), &actions).unwrap();
        for disabled in [false, true] {
            let mut button = Switch::button(&ButtonSpec {
                label: None,
                font: None,
                on_touch: vec![Op::WordSet { dest: Expr::word_dest("Speed"), value: Expr::constant("2", "TagDB.Speed") }],
                on_release: vec![],
                while_pressed: vec![],
                lamp: None,
                interlock: disabled.then_some("Speed"),
                visibility: None,
                colors: ColorBlock::own(StateColors::standard(0), StateColors::standard(0)),
                style: "Square03",
                buzzer: false,
            });
            if disabled {
                button.interlock = Some(Expr::constant("false", ""));
            }
            let n = Node::new_leaf(
                anim::guid("{347CCED5-5E26-497A-A140-EA017D0272BA}"),
                "Manual",
                [0, 0, 40, 32],
                &EMPTY_EXTENSION,
                &button.to_bytes(),
            )
            .unwrap();
            let po = PanelObjects { version: 1, objects: vec![([0; 16], n)], footer: vec![] };
            swx::write_stream(&mut c, &format!("{}/GraphicalObject", p.dir), &po.stream()).unwrap();
            let a = validator::collect_cfb(&mut c, None, None).unwrap();
            let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
            for (code, expected) in [(99063, !disabled), (99086, disabled)] {
                assert_eq!(a.diagnostics.iter().any(|d| d.code == code), expected, "{code}: {:?}", a.diagnostics);
                assert_eq!(b.diagnostics.iter().any(|d| d.code == Some(code)), expected);
            }
        }
    }
    #[test]
    fn unreachable_writes_do_not_compete() {
        let (_, db) = seed();
        let conflicts = |op| {
            let mut a = Audit::default();
            a.stored(&db, &stored(1, every(), js("Speed.write(1);")));
            a.stored(&db, &stored(2, every(), op));
            findings(a)
        };
        for src in ["if(false){Speed.write(2);} Speed.write(1);", "Speed.write(1);return; Speed.write(2);"] {
            assert!(conflicts(js(src)).is_empty(), "{src}");
        }
        assert!(conflicts(Op::Script {
            source: "Speed.write(2);".into(),
            compiled: "end:{if(false){TagDB.Speed.write(2,0);}TagDB.Speed.write(1,0);}".into()
        })
        .is_empty());
        assert_eq!(conflicts(js("if(flag){Speed.write(2);} Speed.write(1);")), [99061]);
        assert_eq!(conflicts(js("try{Speed.write(2);}catch(Exception e){}")), [99061]);
        let decision = |cond: &str| Op::Decision {
            cond: Expr::constant(cond, ""),
            if_true: vec![Action::new(js("Speed.write(2);"), 1)],
            if_false: vec![],
        };
        assert!(conflicts(decision("false")).is_empty());
        assert_eq!(conflicts(decision("true")), [99061]);
    }
    #[test]
    fn scopes_interlocks_and_operator_events() {
        let (_, db) = seed();
        for (other, expected) in [(Scope::Base(2), vec![]), (Scope::Popup(2, 7), vec![99063]), (Scope::Base(1), vec![99063])] {
            let mut a = Audit { current: Some((Scope::Base(1), "First".into())), ..Default::default() };
            a.stored(&db, &stored(1, every(), js("Speed.write(2);")));
            a.current = Some((other, "Second".into()));
            let mut effects = vec![];
            ops(
                &db,
                &[Action::new(
                    Op::Decision { cond: Expr::cond("Enabled"), if_true: vec![Action::new(js("Speed.add(1);"), 1)], if_false: vec![] },
                    1,
                )],
                &mut effects,
            );
            a.add("Button".into(), None, None, effects);
            assert_eq!(findings(a), expected);
        }
        let mut a = Audit::default();
        for (i, guard) in [(1, "Run"), (2, "! Run"), (3, "false")] {
            let mut s = stored(i, every(), js(&format!("Speed.write({i});")));
            s.interlock = Some(guard.into());
            a.stored(&db, &s);
        }
        assert!(findings(a).is_empty());
    }

    #[test]
    fn exact_bits_dynamic_indices_and_timing() {
        let (_, db) = seed();
        let mut a = Audit::default();
        for (i, s) in
            ["Speed.XW(2,true);", "Speed.XW(3,false);", "Speed.XW(2,false);", "Speed[i].write(1);", "// Speed.write(1);"].iter().enumerate()
        {
            a.stored(&db, &stored(i as u32, every(), js(s)));
        }
        assert_eq!(findings(a), [99061]);
        let schedule =
            |days_mask, minute, repeat_minutes| Trigger::Scheduled { kind: "Weekly".into(), hour: 9, minute, repeat_minutes, days_mask };
        for (trigger, yes) in [(schedule(1, 10, 0), true), (schedule(2, 10, 0), false), (schedule(1, 11, 0), false)] {
            let mut a = Audit::default();
            a.stored(&db, &stored(1, schedule(1, 0, 5), js("Speed.write(2);")));
            a.stored(&db, &stored(2, trigger, js("Speed.add(1);")));
            assert_eq!(findings(a), if yes { vec![99062] } else { vec![] });
        }
    }

    #[test]
    fn periodic_dependencies_and_lost_updates() {
        let (_, db) = seed();
        for (seconds, expected) in [(0.25, vec![99179]), (1., vec![]), (2., vec![])] {
            let mut a = Audit::default();
            a.stored(&db, &stored(1, every(), js("Speed.write(1);")));
            a.stored(
                &db,
                &stored(2, Trigger::Periodic { frequency: seconds, scheduling: "Normal".into() }, js("Level.write(Speed.getIntValue());")),
            );
            assert_eq!(findings(a), expected);
        }
        for (other, expected) in [(Scope::Base(2), vec![]), (Scope::Base(1), vec![99178])] {
            let mut a = Audit { current: Some((Scope::Base(1), "First".into())), ..Default::default() };
            a.stored(&db, &stored(1, every(), js("Speed.write(Speed.getIntValue()+1);")));
            a.current = Some((other, "Other".into()));
            a.stored(&db, &stored(2, every(), js("Speed.write(0);")));
            assert_eq!(findings(a), expected);
        }
    }
    #[test]
    fn trigger_feedback_and_data_cycles() {
        let (_, db) = seed();
        let mut a = Audit::default();
        for (i, from, to) in [(1, "Speed", "Level"), (2, "Level", "Value"), (3, "Value", "Speed")] {
            let t = Trigger::Conditional { variable: from.into(), condition: "OnDataChange".into() };
            a.stored(&db, &stored(i, t, js(&format!("{to}.write(1);"))));
        }
        assert_eq!(findings(a), [99064]);
        let mut a = Audit::default();
        a.stored(&db, &stored(1, every(), js("Speed.write(Level.getIntValue()+1);")));
        a.stored(&db, &stored(2, every(), Op::WordSet { dest: Expr::word_dest("Level"), value: Expr::int_value("Speed") }));
        assert_eq!(findings(a), [99065]);
        let mut a = Audit::default();
        a.stored(&db, &stored(1, Trigger::Conditional { variable: "Speed".into(), condition: "OnDataChange".into() }, js("Speed.add(1);")));
        assert_eq!(findings(a), [99064]);
    }
}
