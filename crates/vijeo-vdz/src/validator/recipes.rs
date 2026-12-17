//! Static recipe consistency and command ordering. No runtime transfer is performed.
use super::{communications, flow, writes};
use crate::{
    actions::{expr_text, native_kind as k},
    subsystems::recipes::{
        decode_recipe_group, parse_recipe_manager_full, parse_var_id_str, RecipeGroupDetails, RecipeLayout, RecipeSendMode,
    },
    tagdb::{self, TagDb, Var},
    widgets::action::{
        touch::{TouchAnimation, TouchOp, TouchWordSource},
        Action, Op,
    },
};
use std::collections::{BTreeMap as Map, BTreeSet as Set};

#[derive(Default)]
struct Sequence {
    pending: Set<String>,
    selected: Map<String, (Option<u32>, Option<u32>)>,
}
impl Sequence {
    fn clear(&mut self) {
        self.pending.clear();
        self.selected.clear()
    }
}

#[derive(Default)]
pub(super) struct Audit {
    catalog: Map<u32, Set<u32>>,
    issues: Set<(u32, String)>,
    omitted: bool,
    controls: Map<u32, (String, bool)>,
    destinations: Map<String, Set<String>>,
    triggered: Map<String, String>,
    feedback: Set<String>,
}
fn resolve<'a>(db: &TagDb, vars: &Map<u32, &'a Var>, raw: &str) -> Option<&'a Var> {
    let (target, id) = parse_var_id_str(raw)?;
    if target != db.active + 1 {
        return None;
    }
    vars.get(&id).copied()
}

fn number(raw: &str, kind: &str) -> Option<f64> {
    let s = raw.trim();
    if kind == "BOOL" {
        return match s.to_ascii_lowercase().as_str() {
            "true" | "1" => Some(1.),
            "false" | "0" => Some(0.),
            _ => None,
        };
    }
    let n = s.parse::<f64>().ok()?;
    if !n.is_finite() {
        return None;
    }
    if kind == "REAL" {
        let f = n as f32;
        return (f.is_finite() && (n == 0. || f != 0.)).then_some(f as f64);
    }
    let (lo, hi) = tagdb::int_bounds_f64(kind)?;
    (n.fract() == 0. && n >= lo && n <= hi).then_some(n)
}

impl Audit {
    fn warn(&mut self, code: u32, msg: String) {
        if self.issues.len() < 200 {
            self.issues.insert((code, msg));
        } else {
            self.omitted = true
        }
    }
    pub(super) fn new(db: &TagDb, streams: &Map<String, Vec<u8>>) -> Self {
        let mut a = Self::default();
        let Some((path, raw)) = streams.iter().find(|(p, _)| p.ends_with("/RecipeGroups/RecipeGroupManager")) else {
            if streams.keys().any(|p| p.contains("/RecipeGroups/UniqueName")) {
                a.warn(99136, "Recipe group streams exist without a manager.".into())
            }
            return a;
        };
        let Ok(manager) = parse_recipe_manager_full(raw) else {
            a.warn(99136, "Recipe manager could not be decoded. Group checks are incomplete.".into());
            return a;
        };
        if manager.declared_groups.is_some_and(|n| n as usize != manager.group_streams.len()) {
            a.warn(99136, "Recipe manager group count differs from its stream references.".into())
        }
        let vars = db.vars.iter().map(|v| (v.id, v)).collect();
        for ctrl in manager.controls {
            let id = ctrl.control_index;
            let Some(v) = resolve(db, &vars, &ctrl.name) else {
                a.warn(99138, format!("Control #{id} does not resolve to a variable in this target."));
                continue;
            };
            if a.controls.insert(id, (v.name.to_ascii_lowercase(), ctrl.is_parison)).is_some() {
                a.warn(99138, format!("Duplicate recipe control index {id}."))
            }
        }
        let base = path.strip_suffix("RecipeGroupManager").unwrap();
        let mut seen = Set::new();
        let mut ids = Set::new();
        for name in manager.group_streams {
            if !seen.insert(name.to_ascii_lowercase()) {
                a.warn(99136, format!("Repeated recipe stream '{name}'."));
                continue;
            }
            let Some(raw) = streams.get(&format!("{base}{name}")) else {
                a.warn(99136, format!("Missing recipe stream '{name}'."));
                continue;
            };
            let mut layout = RecipeLayout::default();
            let Ok(group) = decode_recipe_group(&name, raw, &Default::default(), None, &mut layout) else {
                a.warn(99137, format!("Recipe stream '{name}' cannot be decoded completely."));
                continue;
            };
            if !(1..=65535).contains(&group.id) {
                a.warn(99136, format!("Recipe group ID {} outside 1..65535 at '{name}'.", group.id))
            }
            if !ids.insert(group.id) {
                a.warn(99136, format!("Duplicate recipe group ID {} at '{name}'.", group.id))
            }
            a.group(db, &vars, &group, &layout);
        }
        for p in streams.keys().filter_map(|p| p.strip_prefix(base)) {
            if p.starts_with("UniqueName") && !seen.contains(&p.to_ascii_lowercase()) {
                a.warn(99136, format!("Recipe stream '{p}' is absent from the manager."))
            }
        }
        a
    }
    fn group(&mut self, db: &TagDb, vars: &Map<u32, &Var>, g: &RecipeGroupDetails, layout: &RecipeLayout) {
        let label = format!("{} (#{} / {})", g.name, g.id, g.stream_name);
        let count = g.ingredients.len();
        if layout.chunks != [1, 1, 1] || layout.columns != Some(count) || count == 0 {
            self.warn(
                99137,
                format!("{label}: inconsistent recipe sections or ingredient count ({count} decoded, {:?} declared).", layout.columns),
            );
        }
        let mut rows = Set::new();
        for row in &g.recipes {
            if !(1..=65535).contains(&row.id) {
                self.warn(99137, format!("{label}: recipe ID {} outside 1..65535.", row.id))
            }
            if !rows.insert(row.id) {
                self.warn(99137, format!("{label}: repeated recipe ID {}.", row.id))
            }
            if row.values.len() != count {
                self.warn(
                    99137,
                    format!("{label} / {}: {} values for {count} ingredients. Verify column alignment.", row.name, row.values.len()),
                )
            }
        }
        self.catalog.entry(g.id).or_default().extend(rows);
        if let Some(id) = g.recipe_control_id {
            if !self.controls.get(&(id as u32)).is_some_and(|(_, p)| *p == g.is_parison) {
                self.warn(99138, format!("{label}: missing or incompatible recipe control #{id}."))
            }
        }
        let mut seen = Map::new();
        let mut external = false;
        for ing in &g.ingredients {
            let col = ing.index + 1;
            let Some(var) = ing.variable_id_str.as_deref().and_then(|s| resolve(db, vars, s)) else {
                self.warn(99139, format!("{label}: ingredient {col} has no resolvable target-local destination."));
                continue;
            };
            let name = &var.name;
            let site = format!("{label} / ingredient {col} '{name}'");
            if writes::read_only(name) {
                self.warn(99139, format!("{site}: read-only destination."));
                continue;
            }
            let Some(code) = db.declared_type(name) else {
                self.warn(99139, format!("{site}: unresolved data type."));
                continue;
            };
            let (kind, dest) = if let Some(arr) = db.data_type(code).and_then(|t| t.array) {
                let Some(index) = ing.sub_index.filter(|i| *i < arr.length) else {
                    self.warn(99139, format!("{site}: missing or out-of-bounds array element."));
                    continue;
                };
                (tagdb::simple_type(arr.element), format!("{name}[{index}]"))
            } else {
                (tagdb::simple_type(code), name.clone())
            };
            let Some(kind) = kind else {
                self.warn(99139, format!("{site}: scalar binding could not be verified. Check structured members."));
                continue;
            };
            external |= communications::external(db, name);
            if let Some(first) = seen.insert(dest.to_ascii_lowercase(), col) {
                self.warn(99140, format!("{site}: columns {first} and {col} share destination '{dest}'."))
            }
            self.destinations.entry(dest.to_ascii_lowercase()).or_default().insert(label.clone());
            if kind == "STRING" {
                if let Some(limit) = var.props.iter().find(|p| p.id == tagdb::prop::BYTES).and_then(|p| p.int()) {
                    for r in &g.recipes {
                        if r.values.len() == count && r.values[ing.index].chars().count() > limit as usize {
                            self.warn(99141, format!("{site} / {}: string exceeds configured capacity ({limit} bytes).", r.name));
                        }
                    }
                }
                continue;
            }
            let min = ing.min.as_deref().and_then(|s| number(s, kind));
            let max = ing.max.as_deref().and_then(|s| number(s, kind));
            let bad =
                ing.min.is_some() != min.is_some() || ing.max.is_some() != max.is_some() || matches!((min,max),(Some(l),Some(h)) if l>h);
            if bad {
                self.warn(99142, format!("{site}: invalid or inverted {kind} ingredient bounds."))
            }
            let input = db.input_limits(var, kind);
            for r in &g.recipes {
                if r.values.len() != count {
                    continue;
                }
                let Some(n) = number(&r.values[ing.index], kind) else {
                    self.warn(99141, format!("{site} / {}: value is not representable as {kind}.", r.name));
                    continue;
                };
                if !bad && (min.is_some_and(|l| n < l) || max.is_some_and(|h| n > h)) {
                    self.warn(99142, format!("{site} / {}: value exceeds ingredient bounds.", r.name))
                } else if input.is_some_and(|(l, h)| l <= h && (n < l || n > h)) {
                    self.warn(99142, format!("{site} / {}: value outside configured input limits. Verify transfer limits.", r.name))
                }
            }
        }
        if external && g.send_mode == RecipeSendMode::Unconditional {
            self.warn(
                99143,
                format!(
                    "{label}: unconditional send to external variables. Check partial updates and recovery after communication errors."
                ),
            )
        }
    }

    fn control<'a>(&self, name: &'a str) -> Option<(&'a str, &'a str)> {
        let (base, field) = name.rsplit_once('.')?;
        (base.starts_with("_recipecontrol") || base.starts_with("_parisoncontrol") || self.controls.values().any(|(n, _)| n == base))
            .then_some((base, field))
    }
    fn read(&mut self, name: &str) {
        let key = name.to_ascii_lowercase();
        if let Some((base, "status" | "error")) = self.control(&key) {
            self.feedback.insert(base.into());
        }
    }
    fn write(&mut self, site: &str, name: &str, value: Option<&str>, pending: &mut Sequence) {
        let key = name.to_ascii_lowercase();
        let Some((base, field)) = self.control(&key) else {
            if !pending.pending.is_empty() && self.destinations.contains_key(&key) {
                self.warn(
                    99145,
                    format!("{site}: ingredient '{name}' written after a recipe request. Check completion before changing parameters."),
                )
            }
            return;
        };
        if matches!(field, "recipegroupnumber" | "recipenumber") && pending.pending.contains(base) {
            self.warn(99145, format!("{site}: '{name}' changes after the request. Verify selection order and completion."));
        }
        let literal = value.and_then(|v| v.trim().parse::<f64>().ok());
        if matches!(field, "recipegroupnumber" | "recipenumber") {
            let pair = pending.selected.entry(base.into()).or_default();
            let dest = if field == "recipegroupnumber" { &mut pair.0 } else { &mut pair.1 };
            *dest = literal.and_then(|n| {
                if n.fract() != 0. || !(0.0..=65535.0).contains(&n) {
                    self.warn(99148, format!("{site}: invalid selection {n} for '{name}'."));
                    None
                } else {
                    Some(n as u32)
                }
            });
        }
        if field != "operation" {
            return;
        }
        let Some(n) = literal else { return };
        if n == 0. {
            return;
        }
        // Snapshot + Save is the sole supported two-bit combination (Designer 6.3, 17.3.5.1).
        if !matches!(n, 1. | 2. | 4. | 8. | 10. | 16. | 32.) {
            self.warn(99144, format!("{site}: invalid operation {n} on '{name}'. Check the recipe operation bit mask."));
            return;
        }
        if let Some(&(group, row)) = pending.selected.get(base) {
            if let Some(g) = group {
                if g == 0 || !self.catalog.is_empty() && !self.catalog.contains_key(&g) {
                    self.warn(99148, format!("{site}: '{base}' requests group {g}, absent from the decoded catalog."));
                }
            }
            // Save can create a new recipe. Only Load and Delete require an existing row.
            if matches!(n, 4. | 16.) {
                if let Some(id) = row {
                    if id == 0 || group.and_then(|g| self.catalog.get(&g)).is_some_and(|rows| !rows.contains(&id)) {
                        self.warn(
                            99148,
                            format!("{site}: '{base}' loads or deletes unselected or missing recipe {id}. Verify runtime additions."),
                        );
                    }
                }
            }
        }
        if !pending.pending.insert(base.into()) {
            self.warn(99145, format!("{site}: consecutive requests on '{base}' without a recognized completion boundary."))
        }
        self.triggered.entry(base.into()).or_insert_with(|| site.into());
    }
    fn script(&mut self, db: &TagDb, label: &str, source: &str, compiled: &str, pending: &mut Sequence) {
        let built = compiled.trim_start().starts_with("end:");
        let src = if built { compiled } else { source };
        if self.controls.is_empty() && self.destinations.is_empty() && !src.to_ascii_lowercase().contains("control") {
            return;
        }
        let Some(calls) = flow::live_calls(src, built, &writes::resolver(db)) else {
            pending.clear();
            return;
        };
        // The flow walker prunes dead paths but returns both arms of unknown branches.
        let branching = src
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|t| matches!(t, "if" | "else" | "for" | "while" | "switch" | "return" | "try"))
            || src.contains('?');
        for c in calls {
            if branching {
                pending.clear()
            }
            match communications::access_kind(&c.method) {
                Some(false) => self.read(&c.name),
                Some(true) if c.method == "write" => self.write(&format!("{label} line {}", c.line), &c.name, c.value.as_deref(), pending),
                _ => {}
            }
        }
        if branching {
            pending.clear()
        }
    }
    pub(super) fn ops(&mut self, db: &TagDb, label: &str, list: &[Action]) {
        let mut pending = Sequence::default();
        self.walk(db, label, list, &mut pending)
    }
    fn walk(&mut self, db: &TagDb, label: &str, list: &[Action], pending: &mut Sequence) {
        for a in list {
            match &a.op {
                Op::WordSet { dest, value } => {
                    let value = expr_text(value);
                    self.read(&value);
                    self.write(label, &expr_text(dest), Some(&value), pending);
                }
                Op::BitSet(e)
                | Op::BitReset(e)
                | Op::BitToggle(e)
                | Op::BitMomentaryOn(e)
                | Op::BitMomentaryOff(e)
                | Op::WordAdd { dest: e, .. }
                | Op::WordSubtract { dest: e, .. } => self.write(label, &expr_text(e), None, pending),
                Op::Script { source, compiled } => self.script(db, label, source, compiled, pending),
                Op::Decision { cond, if_true, if_false } => {
                    for name in cond.referenced_vars() {
                        self.read(&name)
                    }
                    if let Some(b) = flow::constant_condition(&expr_text(cond)) {
                        self.walk(db, label, if b { if_true } else { if_false }, pending)
                    } else {
                        self.ops(db, label, if_true);
                        self.ops(db, label, if_false);
                        pending.clear()
                    }
                }
                Op::Other { kind: k::DELAY, .. } => pending.clear(),
                _ => {}
            }
        }
    }
    pub(super) fn touch(&mut self, db: &TagDb, label: &str, t: &TouchAnimation) {
        let mut phases: [Sequence; 3] = Default::default();
        for row in &t.rows {
            let condition = row.condition.as_ref().map(|e| flow::constant_condition(&e.raw));
            if condition == Some(Some(false)) {
                continue;
            }
            let mut isolated = Default::default();
            let p = if condition == Some(None) { &mut isolated } else { &mut phases };
            match &row.op {
                TouchOp::Script { script_type, source } => {
                    if let Some(seq) = p.get_mut(*script_type as usize) {
                        self.script(db, label, source, "", seq)
                    }
                }
                TouchOp::Word { dest, source, .. } => {
                    let value = match source {
                        TouchWordSource::Constant(v) => Some(v.clone()),
                        TouchWordSource::Expr(e) => Some(e.ui_string()),
                        _ => None,
                    };
                    if let Some(v) = &value {
                        self.read(v)
                    }
                    self.write(label, &dest.ui_string(), value.as_deref(), &mut p[0]);
                }
                _ => {}
            }
        }
    }
    pub(super) fn periodic(&mut self, name: &str, label: &str) {
        if let Some(groups) = self.destinations.get(name) {
            if let Some(group) = groups.first() {
                self.warn(
                    99147,
                    format!("{label}: periodic writes to '{name}' may overlap recipe transfers ({group}). Check busy interlocking."),
                )
            }
        }
    }
    pub(super) fn report(mut self, mut emit: impl FnMut(u32, String)) {
        for (ctrl, site) in std::mem::take(&mut self.triggered) {
            if !self.feedback.contains(&ctrl) {
                self.warn(99146,format!("{site}: '{ctrl}' is triggered without a recognized Status or Error read in analyzed actions. Verify completion, timeout and error handling in displays or PLC."))
            }
        }
        for (dest, groups) in &self.destinations {
            if groups.len() > 1 {
                emit(
                    99140,
                    format!(
                        "'{dest}' shared by {} recipe groups. Verify transfer serialization. Examples: {}",
                        groups.len(),
                        groups.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
                    ),
                )
            }
        }
        for (code, msg) in self.issues {
            emit(code, msg)
        }
        if self.omitted {
            emit(99006, "Recipe review reached the diagnostic limit.".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        subsystems::{self, RecipeDetails, RecipeGroupType, RecipeIngredientDetails},
        swx,
        tagdb::Settings,
        validator, vdz_validate,
        widgets::expr::Expr,
    };
    fn seed() -> (swx::Cfb, TagDb) {
        let mut c = swx::open_vdz(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let mut db =
            TagDb::parse(swx::stream(&mut c, "/Services/TagDatabase").unwrap(), swx::stream(&mut c, "/Services/NameServer").unwrap())
                .unwrap();
        db.select(0).unwrap();
        db.add_scan_group(9800, "PLC").unwrap();
        db.add_variable(
            "Temp",
            "INT",
            &Settings {
                source: Some("External".into()),
                scan_group: Some("PLC".into()),
                address: Some("%MW1".into()),
                ..Default::default()
            },
        )
        .unwrap();
        (c, db)
    }
    fn group(db: &TagDb) -> RecipeGroupDetails {
        let id = db.find_var("Temp").unwrap().id;
        RecipeGroupDetails {
            stream_name: "UniqueName0".into(),
            name: "Batch".into(),
            id: 1,
            label: None,
            label_id: None,
            folder_id: 1,
            group_type: RecipeGroupType::Normal,
            is_parison: false,
            recipe_control_id: None,
            access_rights: 0,
            send_mode: RecipeSendMode::Conditional,
            ingredients: vec![RecipeIngredientDetails {
                index: 0,
                label: None,
                label_id: 1,
                variable_id_str: Some(format!("(1){id}")),
                variable: None,
                data_type: None,
                min: Some("1".into()),
                max: Some("9".into()),
                editable: true,
                sub_index: None,
            }],
            recipes: vec![RecipeDetails {
                name: "Mix".into(),
                id: 1,
                label: None,
                label_id: None,
                access_rights: 0,
                values: vec!["3".into()],
            }],
        }
    }
    fn scan(db: &TagDb, g: &RecipeGroupDetails) -> Audit {
        let mut a = Audit::default();
        a.group(db, &db.vars.iter().map(|v| (v.id, v)).collect(), g, &RecipeLayout { columns: Some(g.ingredients.len()), chunks: [1; 3] });
        a
    }
    fn codes(a: Audit) -> Vec<u32> {
        let mut out = vec![];
        a.report(|c, _| out.push(c));
        out.sort();
        out
    }
    #[test]
    fn type_and_range_boundaries() {
        for (kind, ok, bad) in [
            ("INT", "-32768", "32768"),
            ("UINT", "65535", "-1"),
            ("UDINT", "4294967295", "4294967296"),
            ("BOOL", "true", "2"),
            ("REAL", "0.1", "NaN"),
            ("DINT", "1.0", "1.1"),
        ] {
            assert!(number(ok, kind).is_some());
            assert_eq!(number(bad, kind), None);
        }
        let (_, db) = seed();
        let mut g = group(&db);
        assert!(codes(scan(&db, &g)).is_empty());
        g.recipes[0].values[0] = "0".into();
        assert_eq!(codes(scan(&db, &g)), [99142]);
        g.recipes[0].values[0] = "65536".into();
        assert_eq!(codes(scan(&db, &g)), [99141]);
        g.recipes[0].values.clear();
        assert_eq!(codes(scan(&db, &g)), [99137]);
    }
    #[test]
    fn binding_control_and_concurrent_writer() {
        let (_, db) = seed();
        let mut g = group(&db);
        g.ingredients[0].variable_id_str = Some(format!("(2){}", db.find_var("Temp").unwrap().id));
        g.recipe_control_id = Some(9);
        assert_eq!(codes(scan(&db, &g)), [99138, 99139]);
        let mut g = group(&db);
        g.ingredients.push(RecipeIngredientDetails { index: 1, ..g.ingredients[0].clone() });
        g.recipes[0].values.push("4".into());
        g.send_mode = RecipeSendMode::Unconditional;
        let mut a = scan(&db, &g);
        a.periodic("temp", "Clock");
        assert_eq!(codes(a), [99140, 99143, 99147]);
    }
    fn action(field: &str, v: &str) -> Action {
        Action::new(Op::WordSet { dest: Expr::word_dest(&format!("_RecipeControlDefault.{field}")), value: Expr::constant(v, "") }, 1)
    }
    #[test]
    fn operation_combinations_and_order() {
        let (_, db) = seed();
        let check = |list: &[Action]| {
            let mut a = Audit::default();
            a.ops(&db, "Test", list);
            codes(a)
        };
        for n in ["1", "2", "4", "8", "10", "16", "32"] {
            assert_eq!(check(&[action("Operation", n)]), [99146])
        }
        assert!(check(&[action("Operation", "0")]).is_empty());
        assert_eq!(check(&[action("Operation", "5")]), [99144]);
        assert_eq!(check(&[action("Operation", "4"), action("RecipeNumber", "3"), action("Operation", "1")]), [99145, 99145, 99146]);
        assert_eq!(check(&[action("RecipeNumber", "3"), action("Operation", "1")]), [99146]);
    }
    #[test]
    fn load_requires_an_existing_selection_while_save_can_create() {
        let (_, db) = seed();
        for (op, expected) in [("4", vec![99146, 99148]), ("16", vec![99146, 99148]), ("8", vec![99146])] {
            let mut a = scan(&db, &group(&db));
            a.ops(&db, "Test", &[action("RecipeGroupNumber", "1"), action("RecipeNumber", "42"), action("Operation", op)]);
            assert_eq!(codes(a), expected);
        }
    }
    #[test]
    fn real_recipe_and_parison_groups_in_both_reports() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/cosas/cosas.SwxCF");
        if !p.is_file() {
            return;
        }
        let mut c = swx::open_swx(&p).unwrap();
        let a = validator::collect_cfb(&mut c, None, None).unwrap();
        let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
        let left: Vec<_> = a.diagnostics.iter().filter(|d| (99136..=99148).contains(&d.code)).map(|d| d.code).collect();
        let right: Vec<_> = b.diagnostics.iter().filter(|d| d.rule == "recipe_integrity").filter_map(|d| d.code).collect();
        assert_eq!(left, right);
        assert_eq!(left, vec![99139; 7]);
    }
    #[test]
    fn java_feedback_dead_paths_and_compiled_precedence() {
        let (_, db) = seed();
        let mut a = Audit::default();
        a.script(
            &db,
            "Test",
            "_RecipeControlDefault.Operation.write(5);",
            "end:{TagDB._RecipeControlDefault.Operation.write(10);}",
            &mut Sequence::default(),
        );
        assert_eq!(a.triggered.len(), 1);
        a.script(
            &db,
            "Test",
            "if(false){_RecipeControlDefault.Operation.write(3);} int s=_RecipeControlDefault.Status.getIntValue();",
            "",
            &mut Sequence::default(),
        );
        assert!(codes(a).is_empty());
    }
    #[test]
    fn missing_stream_is_reported_and_both_validators_read_serialized_group() {
        let (mut c, db) = seed();
        let (tag, ns) = db.into_streams();
        swx::write_stream(&mut c, "/Services/TagDatabase", &tag).unwrap();
        swx::write_stream(&mut c, "/Services/NameServer", &ns).unwrap();
        let stream = subsystems::add_recipe_group(
            &mut c,
            0,
            "Batch",
            None,
            &[subsystems::NewRecipeIngredient { label: "TempLabel".into(), variable: Some("Temp".into()) }],
        )
        .unwrap();
        subsystems::edit_recipes_offline(
            &mut c,
            0,
            &[subsystems::RecipeEditOp::AddRecipe { group: "Batch".into(), name: "Mix".into(), label: None, values: vec!["40000".into()] }],
            false,
        )
        .unwrap();
        let a = validator::collect_cfb(&mut c, None, None).unwrap();
        let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
        assert_eq!(a.diagnostics.iter().filter(|d| d.code == 99141 && d.line.contains("Temp")).count(), 1);
        assert_eq!(b.diagnostics.iter().filter(|d| d.code == Some(99141) && d.rule == "recipe_integrity").count(), 1);
        let mut streams: Map<_, _> = swx::all_streams(&mut c).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        let db = TagDb::parse(streams["/Services/TagDatabase"].clone(), streams["/Services/NameServer"].clone()).unwrap();
        assert_eq!(codes(Audit::new(&db, &streams)), [99141]);
        streams.retain(|p, _| !p.ends_with(&format!("/RecipeGroups/{stream}")));
        assert_eq!(codes(Audit::new(&db, &streams)), [99136]);
    }
}
