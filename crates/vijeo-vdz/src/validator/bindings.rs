//! Cross-check serialized CExpression bindings independently of source type checking.
use super::catalog::Severity::{self, Error, Warning};
use crate::actions::StoredAction;
use crate::tagdb::{simple_type, TagDb};
use crate::widgets::action::{Action, Op};
use crate::widgets::expr::comparison::Formula;
use crate::widgets::expr::{is_valid_var_path, Expr};
use std::collections::BTreeSet;

type Names = BTreeSet<String>;

// Only accept the Java forms emitted by the expression writer. Don't interpret
// quoted strings, scripts or dynamic indices as static references.
fn compiled_names(text: &str) -> Option<Names> {
    if text.contains(['"', '\'', '[', ']', '{', '}', ';']) || text.contains("//") || text.contains("/*") {
        return None;
    }
    let mut names = Names::new();
    for (offset, _) in text.match_indices("TagDB.") {
        if text[..offset].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '$')) {
            return None;
        }
        let rest = &text[offset + 6..];
        let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_' && c != '.').unwrap_or(rest.len());
        let mut name = &rest[..end];
        if rest[end..].starts_with('(') {
            let (path, method) = name.rsplit_once('.')?;
            if !matches!(method, "getIntValue" | "getFloatValue" | "getStringValue") {
                return None;
            }
            name = path;
        }
        if !is_valid_var_path(name) || rest[end..].starts_with('$') {
            return None;
        }
        names.insert(name.to_ascii_lowercase());
    }
    (!names.is_empty()).then_some(names)
}

fn dependencies(e: &Expr, names: &Names, emit: &mut impl FnMut(Severity, u32, String)) {
    // Native Time_Display_3D_01 links can omit all three lists together.
    if names.is_empty() || !matches!(e.l2c, 2 | 8) || [0, 1, 3].iter().all(|&i| e.lists[i].trim().is_empty()) {
        return;
    }
    let mut issues = Vec::new();
    for i in [0, 1, 3] {
        let actual: Option<Names> = e.lists[i]
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                let name = if i == 0 { s } else { s.strip_prefix("TagDB.")? };
                is_valid_var_path(name).then(|| name.to_ascii_lowercase())
            })
            .collect();
        if let Some(actual) = actual {
            if actual != *names {
                issues.push(format!("lists[{i}] = {actual:?}"));
            }
        }
    }
    if !issues.is_empty() {
        emit(Warning, 99035, format!("Verify stored dependencies: raw {names:?}, {}.", issues.join(", ")));
    }
}

fn check_accesses(
    db: &TagDb,
    expr: &Expr,
    source: &Formula,
    compiled: Option<&Formula>,
    primary: bool,
    emit: &mut impl FnMut(Severity, u32, String),
) {
    let severity = if primary { Error } else { Warning };
    let field = if primary { "compiled" } else { "compiled2" };
    for (i, raw) in source.accesses.iter().enumerate() {
        let name = &raw.name;
        let Some(code) = db.declared_type(name) else { continue };
        let array = db.data_type(code).and_then(|ty| ty.array);
        let element = array.map_or(code, |a| a.element);
        let scalar = simple_type(code).is_some();
        let invalid = |index: i64| index < 0 || array.is_some_and(|a| index >= i64::from(a.length));
        if primary {
            if let Some(index) = raw.index {
                if scalar || invalid(index) {
                    emit(Error, 99037, format!("Invalid raw index {index} for '{name}' (length {}).", array.map_or(1, |a| a.length)));
                }
            }
        }
        let Some(read) = compiled.and_then(|f| f.accesses.get(i)).filter(|r| &r.name == name) else { continue };
        if let Some(index) = read.index {
            if invalid(index) || scalar && (index != 0 || read.method.is_none()) {
                if raw.index != Some(index) {
                    emit(
                        severity,
                        99037,
                        format!("Invalid {field} index {index} for '{name}' (length {}).", array.map_or(1, |a| a.length)),
                    );
                }
            } else if let Some(expected) = raw.index.filter(|&n| !invalid(n) && n != index && !scalar) {
                emit(severity, 99038, format!("Index mismatch for '{name}': raw [{expected}], {field} [{index}]."));
            }
        }
        let (Some(method), Some(ty)) = (read.method, simple_type(element)) else { continue };
        let expected = match ty {
            "REAL" => "getFloatValue",
            "STRING" => "getStringValue",
            _ => "getIntValue",
        };
        if method != expected {
            // Native Float displays can read a scaled integer with getFloatValue.
            let promotion = method == "getFloatValue" && expected == "getIntValue" && ty != "BOOL";
            if promotion && expr.l30 == 0x80 && expr.l24 == 0x80 && source.accesses.len() == 1 && expr.l2c == 2 {
                continue;
            }
            let level = if promotion { Warning } else { severity };
            emit(level, 99036, format!("'{name}' is {ty}, but {field} uses {method}. Review the conversion or use {expected}."));
        }
    }
}

fn check_formula(e: &Expr, db: &TagDb, source: Option<&Formula>, names: &Names, emit: &mut impl FnMut(Severity, u32, String)) {
    if source.is_some() {
        dependencies(e, names, emit);
    }
    for (primary, text) in [(true, &e.compiled), (false, &e.compiled2)] {
        if !primary && (names.is_empty() || text == &e.compiled || text.is_empty()) {
            continue;
        }
        let parsed = source.and_then(|_| Formula::compiled(text));
        if let Some(source) = source {
            check_accesses(db, e, source, parsed.as_ref(), primary, emit);
        }
        let fallback;
        let actual = match &parsed {
            Some(formula) => &formula.names,
            None => {
                let Some(found) = compiled_names(text) else { continue };
                fallback = found;
                &fallback
            }
        };
        if actual != names {
            if primary {
                emit(Error, 99032, format!("Variable mismatch: raw {names:?}, compiled {actual:?}."));
            } else {
                emit(Warning, 99033, format!("Verify secondary expression: raw {names:?}, compiled2 {actual:?}."));
            }
        } else if let Some(diff) = parsed.and_then(|p| source?.difference(&p, e.l30 == 0x20)) {
            if primary {
                emit(Error, 99034, format!("Expression structure mismatch in compiled: {diff}."));
            } else {
                emit(Warning, 99033, format!("Verify secondary expression in compiled2: {diff}."));
            }
        }
    }
}

pub(crate) fn check(e: &Expr, db: &TagDb, mut emit: impl FnMut(Severity, u32, String)) {
    let raw = e.raw.trim();
    if raw.is_empty() || !e.placeholders.is_empty() || raw.contains(['"', '\'', '$', ';']) {
        return;
    }
    if raw.contains(['/', '%']) {
        super::numeric::expression(raw, &mut emit);
    }
    let formula = Formula::source(raw);
    let mut fallback = Names::new();
    let mut complete = true;
    let mut rest = raw;
    while let Some((prefix, tokens)) = rest.split_once('{') {
        complete &= !prefix.contains(|c: char| c.is_alphabetic() || c == '_');
        let mut path = String::new();
        let mut instance = None;
        let mut chain = tokens;
        loop {
            let Some((token, tail)) = chain.split_once('}') else { return };
            let mut parts = token.split(',');
            let (Some(kind), Some(oid), Some(name), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return };
            if !matches!(kind, "F" | "T") || !is_valid_var_path(name) {
                return;
            }
            if !path.is_empty() {
                if let ("T", Some(ids), Some(parent)) = (kind, oid.strip_prefix("3:1."), instance) {
                    let parent_type = db.declared_type(&path);
                    if let Some(scalar) = parent_type.and_then(simple_type) {
                        emit(Error, 99039, format!("'{path}' is {scalar} and has no member '{name}'."));
                    } else if let Some(ty) = parent_type.and_then(|code| db.data_type(code)).filter(|t| t.array.is_none()) {
                        let stored = ids.split_once('.').and_then(|(p, m)| Some((p.parse::<u32>().ok()?, m.parse::<u32>().ok()?)));
                        match ty.members.iter().find(|m| m.1.eq_ignore_ascii_case(name)) {
                            Some((index, _, _)) if stored != Some((parent, *index)) => {
                                emit(
                                    Error,
                                    99039,
                                    format!("Member '{path}.{name}' stores {oid}, expected 3:1.{parent}.{index} in '{}'.", ty.name),
                                );
                            }
                            None => emit(Error, 99039, format!("Member '{path}.{name}' is absent from type '{}'.", ty.name)),
                            _ => {}
                        }
                    }
                }
                path.push('.');
            }
            path.push_str(name);
            if kind == "T" {
                // Only 2:1 is a persisted local variable ID. 2:2 can be
                // a clipboard placeholder, and 3:1 denotes a member.
                if let Some(id) = oid.strip_prefix("2:1.").and_then(|s| s.parse::<u32>().ok()) {
                    if let Some(var) = db.find_var(&path) {
                        instance = Some(var.id);
                        if var.id != id {
                            emit(
                                Error,
                                99031,
                                format!("Raw link '{path}' has ID {id}, but this target's TagDatabase assigns ID {}.", var.id),
                            );
                        }
                    }
                }
            }
            if let Some(next) = tail.strip_prefix(".{") {
                chain = next;
            } else {
                if kind != "T" {
                    return;
                }
                rest = tail;
                break;
            }
        }
        if formula.is_none() {
            fallback.insert(path.to_ascii_lowercase());
        }
    }
    if let Some(source) = &formula {
        check_formula(e, db, Some(source), &source.names, &mut emit);
    } else if complete && !fallback.is_empty() && !rest.contains(|c: char| c.is_alphabetic() || c == '_') {
        // Long expressions can still be checked for mismatched sets of linked names.
        check_formula(e, db, None, &fallback, &mut emit);
    }
}

pub(crate) fn stored(action: &StoredAction, db: &TagDb, mut emit: impl FnMut(Severity, u32, String)) {
    if matches!(&action.trigger, crate::actions::Trigger::Conditional { condition, .. } if condition == "OnDataChange")
        && action.trigger_expr.as_ref().is_some_and(|e| e.compiled.contains(".getIntValue(") || e.compiled.contains(".getFloatValue("))
    {
        emit(Error, 99034, format!("[Action{}] OnDataChange requires a tag reference. Rebuild the trigger to remove the compiled value read.", action.index));
    }
    super::java::check_actions(&action.operations, &format!("Action{}", action.index), &super::writes::resolver(db), &mut emit);
    fn walk(ops: &[Action], parent: &str, visit: &mut impl FnMut(&str, &Expr)) {
        for (i, action) in ops.iter().enumerate() {
            let path = format!("{parent}/op{}", i + 1);
            for (j, e) in action.op.parts().0.iter().enumerate() {
                visit(&format!("{path}/expr{}", j + 1), e);
            }
            if let Op::Decision { if_true, if_false, .. } = &action.op {
                walk(if_true, &format!("{path}/true"), visit);
                walk(if_false, &format!("{path}/false"), visit);
            }
        }
    }
    let mut visit = |field: &str, e: &Expr| {
        check(e, db, |sev, code, msg| emit(sev, code, format!("[Action{}] [{field}] {msg}", action.index)));
    };
    if let Some(e) = &action.trigger_expr {
        visit("Trigger", e);
    }
    if let Some(e) = &action.interlock_expr {
        visit("Interlock", e);
    }
    walk(&action.operations, "Operations", &mut visit);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{swx, validator, vdz_validate};
    use std::path::Path;

    fn db() -> TagDb {
        let mut c = swx::open_vdz(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let mut db =
            TagDb::parse(swx::stream(&mut c, "/Services/TagDatabase").unwrap(), swx::stream(&mut c, "/Services/NameServer").unwrap())
                .unwrap();
        db.select(0).unwrap();
        for name in ["Motor_01", "Motor_02"] {
            db.add_variable(name, "BOOL", &Default::default()).unwrap();
        }
        db
    }

    fn diagnostics(e: &Expr, db: &TagDb) -> Vec<(Severity, u32)> {
        let mut out = Vec::new();
        check(e, db, |s, c, _| out.push((s, c)));
        out
    }

    #[test]
    fn typed_reads_and_scalar_indices() {
        let mut db = db();
        db.add_variable("Temperature", "REAL", &Default::default()).unwrap();
        db.add_variable("Title", "STRING", &Default::default()).unwrap();
        db.add_variable("Count", "INT", &Default::default()).unwrap();
        assert!(diagnostics(&Expr::float_value("Count"), &db).is_empty());
        for (name, method, expected) in [
            ("Temperature", "getFloatValue", None),
            ("Temperature", "getIntValue", Some((Error, 99036))),
            ("Title", "getStringValue", None),
            ("Title", "getIntValue", Some((Error, 99036))),
            ("Count", "getStringValue", Some((Error, 99036))),
            ("Count", "getFloatValue", Some((Warning, 99036))),
            ("Motor_01", "getIntValue", None),
        ] {
            let mut e = Expr::int_value(name);
            e.compiled = format!("(TagDB.{name}.{method}(0))");
            e.compiled2 = e.compiled.clone();
            assert_eq!(diagnostics(&e, &db), expected.as_slice(), "{name} {method}");
        }
        let mut e = Expr::float_value("Temperature");
        e.compiled2 = e.compiled.replace("getFloatValue", "getIntValue");
        assert_eq!(diagnostics(&e, &db), [(Warning, 99036)]);
        e.compiled = "TagDB.Temperature.getFloatValue(1)".into();
        e.compiled2 = e.compiled.clone();
        assert_eq!(diagnostics(&e, &db), [(Error, 99037)]);
    }

    #[test]
    fn local_member_requires_matching_instance_index_and_getter() {
        use crate::tagdb::MemberSpec;
        let mut db = db();
        let members = [("Run", "BOOL"), ("Speed", "REAL")].map(|(name, ty)| MemberSpec {
            name: name.into(),
            data_type: ty.into(),
            string_bytes: None,
        });
        let key = db.add_data_type("DriveType", &members).unwrap();
        for name in ["Drive", "OtherDrive"] {
            db.add_structure_variable(name, "DriveType", &Default::default(), &Default::default()).unwrap();
        }
        let db = TagDb::parse(db.b, db.ns).unwrap();
        let parent = db.find_var("Drive").unwrap().id;
        let other = db.find_var("OtherDrive").unwrap().id;
        let members = &db.data_type(key).unwrap().members;
        let (run, speed) = (members[0].0, members[1].0);
        for (id, idx, name, expected) in [
            (parent, speed, "Speed", None),
            (other, speed, "Speed", Some((Error, 99039))),
            (parent, run, "Speed", Some((Error, 99039))),
            (parent, speed, "Missing", Some((Error, 99039))),
            (parent, run, "Run", Some((Error, 99036))),
        ] {
            let mut e = Expr::float_value(&format!("Drive.{name}"));
            e.raw = format!("{{T,2:1.{parent},Drive}}.{{T,3:1.{id}.{idx},{name}}}");
            assert_eq!(diagnostics(&e, &db), expected.as_slice(), "{name} {id} {idx}");
        }
        let mut e = Expr::int_value("Drive.Speed");
        e.raw = format!("{{T,2:1.{parent},Drive}}.{{T,3:1.{parent}.{speed},Speed}}");
        assert_eq!(diagnostics(&e, &db), [(Error, 99036)]);
    }

    #[test]
    fn two_valid_destinations_and_stale_id() {
        let db = db();
        let mut e = Expr::bit_dest("Motor_01");
        let id = db.find_var("Motor_01").unwrap().id;
        let other = db.find_var("Motor_02").unwrap().id;
        e.raw = format!("{{T,2:1.{id},Motor_01}}");
        assert!(diagnostics(&e, &db).is_empty());
        e.compiled = "TagDB.Motor_02".into();
        assert_eq!(diagnostics(&e, &db), [(Error, 99032)]);
        e.compiled = e.compiled2.clone();
        e.raw = format!("{{T,2:1.{other},Motor_01}}");
        assert_eq!(diagnostics(&e, &db), [(Error, 99031)]);
        e.raw = "Motor_01".into();
        e.compiled2 = "TagDB.Motor_02".into();
        assert_eq!(diagnostics(&e, &db), [(Warning, 99033)]);
    }

    #[test]
    fn compound_and_context() {
        let db = db();
        let mut e = Expr::parse_cond("Area.Motor_01 && Motor_02").unwrap();
        assert!(diagnostics(&e, &db).is_empty());
        e.compiled = e.compiled.replace("Motor_02", "Motor_03");
        assert_eq!(diagnostics(&e, &db), [(Error, 99032)]);
        assert!(diagnostics(&Expr::constant("42", "TagDB.Motor_02"), &db).is_empty());
        assert!(compiled_names("\"TagDB.Motor_02\"").is_none());
        assert!(compiled_names("TagDB.Motor_02[0]").is_none());
    }

    #[test]
    fn structural_changes_with_identical_variable_sets() {
        let db = db();
        for (before, after) in [
            ("Temperatura > 80", "Temperatura < 80"),
            ("Temperatura > 80", "Temperatura > 81"),
            ("A - B > 0", "B - A > 0"),
            ("A + B * 2 > 1", "(A + B) * 2 > 1"),
            ("A && !B", "A || !B"),
            ("!A", "A"),
            ("A + A > B", "A > B"),
            ("A && B", "A && !B"),
        ] {
            let mut e = Expr::parse_cond(before).unwrap();
            assert!(diagnostics(&e, &db).is_empty(), "{before}");
            e.compiled = Expr::parse_cond(after).unwrap().compiled;
            assert_eq!(diagnostics(&e, &db), [(Error, 99034)], "{before} vs {after}");
        }
        let mut e = Expr::constant("42", "TagDB.Motor_01");
        e.compiled = "43".into();
        assert_eq!(diagnostics(&e, &db), [(Error, 99034)]);
        let mut e = Expr::parse_cond("A > 80").unwrap();
        e.compiled2 = e.compiled.replace('>', "<");
        assert_eq!(diagnostics(&e, &db), [(Warning, 99033)]);
    }

    #[test]
    fn dependencies_are_sets_and_stale_entries_are_reported_once() {
        let db = db();
        let mut e = Expr::parse_cond("A && !B").unwrap();
        e.lists[0] = "b\r\nA\r\na\n".into();
        assert!(diagnostics(&e, &db).is_empty());
        for i in [0, 1, 3] {
            let mut changed = e.clone();
            changed.lists[i].clear();
            assert_eq!(diagnostics(&changed, &db), [(Warning, 99035)]);
        }
        e.lists[0] = "A\nC\n".into();
        e.lists[3] = "TagDB.C\n".into();
        assert_eq!(diagnostics(&e, &db), [(Warning, 99035)]);
        e.lists = Default::default();
        assert!(diagnostics(&e, &db).is_empty());
    }

    #[test]
    fn formatting_boolean_expansion_and_unsupported_forms() {
        let db = db();
        let mut e = Expr::parse_cond("Area.Temp >= 0x50").unwrap();
        e.compiled = " ((TagDB.area.temp.getFloatValue(0))) >= (80.00) ".into();
        assert!(diagnostics(&e, &db).is_empty());
        e.compiled = "TagDB.Area.Temp.getIntValue(3) < 70".into();
        assert_eq!(diagnostics(&e, &db), [(Error, 99034)]);
        assert!(Formula::source(&format!("{}A{}", "(".repeat(200), ")".repeat(200))).is_none());
        assert!(Formula::compiled("TagDB.A.getIntValue(TagDB.B)").is_none());
        let mut e = Expr::cond("A");
        e.compiled = e.compiled.replace("!=", "==");
        assert_eq!(diagnostics(&e, &db), [(Error, 99034)]);
    }

    #[test]
    fn malformed_initial_value_and_reversed_input_range() {
        use crate::tagdb::{prop, Prop};
        let mut db = db();
        db.add_variable("Small", "INT", &Default::default()).unwrap();
        let mut var = db.find_var("Small").unwrap().clone();
        var.props.retain(|p| !matches!(p.id, prop::INITIAL | prop::INPUT_RANGE | prop::MIN | prop::MAX));
        var.props.push(Prop::u32_value(prop::INITIAL, 3, 32768));
        let mut codes = vec![];
        validator::numeric::initial(&db, &var, &mut |_, c, _| codes.push(c));
        assert_eq!(codes, [99050]);
        var.props.extend([Prop::byte_value(prop::INPUT_RANGE, 1), Prop::u32_value(prop::MIN, 3, 10), Prop::u32_value(prop::MAX, 3, 1)]);
        assert!(db.check_numeric_storage(&var).unwrap_err().contains("min must not exceed max"));
    }

    #[test]
    fn serialized_action_checks_both_validators_and_preflight() {
        use crate::actions::{write_stream, Trigger};
        use validator::rules::hmi::preflight_stored_action;
        let mut db = db();
        db.add_variable("Counter", "INT", &Default::default()).unwrap();
        db.set_extra_settings(
            "Counter",
            &crate::tagdb::ExtraSettings {
                input_range: Some(crate::tagdb::InputRangeSpec { enabled: true, min: -10.0, max: 100.0 }),
                ..Default::default()
            },
        )
        .unwrap();
        db.add_variable("Ratio", "REAL", &Default::default()).unwrap();
        let ctx = crate::lint::Context::from_tagdb(&db);
        let issues = crate::lint::lint("Counter.write(-10); Ratio.write(1); Counter.write(100); Ratio.write(2); Counter.write(-11);", &ctx);
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(issues[0].message.contains("99051"));
        let mut c = swx::open_vdz(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        swx::write_stream(&mut c, "/Services/TagDatabase", &db.b).unwrap();
        swx::write_stream(&mut c, "/Services/NameServer", &db.ns).unwrap();
        let component = swx::all_streams(&mut c)
            .into_iter()
            .find_map(|(p, _)| p.replace('\\', "/").split_once("/WindowList/BasePanelsList/").map(|(s, _)| s.to_owned()))
            .unwrap();
        let storage = format!("{component}/ActionsManagerStorage");
        c.create_storage_all(&storage).unwrap();
        for expected in [
            None,
            Some(99032),
            Some(99034),
            Some(99035),
            Some(99036),
            Some(99037),
            Some(99044),
            Some(99047),
            Some(99048),
            Some(99050),
            Some(99051),
            Some(99052),
            Some(99053),
            Some(99054),
            Some(99055),
            Some(99059),
        ] {
            let source = match expected {
                Some(99047) => "Motor_01.write(\"bad\");",
                Some(99048) => "_Hour.write(1);",
                Some(99050) => "Counter.write(32768);",
                Some(99051) => "Counter.write(101);",
                Some(99052) => "Ratio.write(16777217);",
                Some(99053) => "Counter.write(50000*50000);",
                Some(99054) => "Counter.write(2/(1-1));",
                Some(99055) => "int x; Counter.write(x);",
                Some(99059) => "Counter.write(1); Counter.write(2);",
                _ => "Motor_01.write(1);",
            };
            let mut dest = Expr::bit_dest("Motor_01");
            dest.raw = format!("{{T,2:1.{},Motor_01}}", db.find_var("Motor_01").unwrap().id);
            let mut interlock = Expr::parse_cond("Motor_01 && !Motor_02").unwrap();
            match expected {
                Some(99032) => dest.compiled = "TagDB.Motor_02".into(),
                Some(99034) => interlock.compiled = interlock.compiled.replace("&&", "||"),
                Some(99035) => interlock.lists[1].clear(),
                Some(99036) => interlock.compiled = interlock.compiled.replacen("getIntValue", "getStringValue", 1),
                Some(99037) => interlock.compiled = interlock.compiled.replacen("getIntValue(0)", "getIntValue(1)", 1),
                _ => {}
            }
            let action = StoredAction {
                index: 1,
                trigger_id: 1,
                publish_to: 1,
                trigger: Trigger::Event { event: "OnStartup".into() },
                interlock: None,
                description: Some("Test".into()),
                operations: vec![
                    Action::new(Op::BitSet(dest.clone()), 1),
                    Action::new(
                        Op::Script {
                            source: source.into(),
                            compiled: match expected {
                                Some(99044) => "end:{TagDB.Motor_02.write(1);}".into(),
                                Some(99055) => "end:{int x; TagDB.Counter.write(x);}".into(),
                                Some(99059) => "end:{TagDB.Counter.write(1,0); TagDB.Counter.write(2,0);}".into(),
                                _ => format!("end:{{TagDB.{source}}}"),
                            },
                        },
                        2,
                    ),
                ],
                interlock_expr: Some(interlock),
                trigger_expr: None,
                description_null: false,
                description_raw: None,
                group_name_null: false,
            };
            let preflight = preflight_stored_action("Actions", &action, &db, &Default::default());
            if let Some(code @ (99032 | 99034 | 99036 | 99037 | 99044 | 99047 | 99048 | 99050 | 99051 | 99053 | 99054 | 99055)) = expected {
                assert!(preflight.unwrap_err().contains(&code.to_string()));
            } else {
                preflight.unwrap();
            }
            let bytes = write_stream(&[action], 2).unwrap();
            swx::write_stream(&mut c, &format!("{storage}/ActionsManagerStream"), &bytes).unwrap();
            let result = validator::collect_cfb(&mut c, None, None).unwrap();
            let codes: Vec<_> = result.diagnostics.iter().filter(|d| (99031..=99060).contains(&d.code)).map(|d| d.code).collect();
            assert_eq!(codes, expected.as_slice());
            let report = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
            let codes: Vec<_> = report
                .diagnostics
                .iter()
                .filter(|d| {
                    matches!(
                        d.rule.as_str(),
                        "expression_binding" | "java_integrity" | "write_integrity" | "numeric_integrity" | "script_flow"
                    )
                })
                .filter_map(|d| d.code)
                .collect();
            assert_eq!(codes, expected.as_slice());
        }
    }

    #[test]
    fn local_projects_no_binding_diagnostics() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        for file in [
            "assets/seed_project.vdz",
            "../../docs/reference/vd-6.3/corpus/McpAlarmas.vdz",
            "../../docs/reference/vd-6.3/corpus/McpDosTargets.vdz",
            "../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz",
            "../../docs/Laboratorio-631/Prueba_7_objetos.vdz",
            "../../docs/Laboratorio-631/DemoLab.vdz",
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Packaging_TempCtrl_HW_M221.vdz",
        ] {
            let path = root.join(file);
            if !path.is_file() {
                continue;
            }
            let mut c = swx::open_vdz(&path).unwrap();
            let result = validator::collect_cfb(&mut c, None, None).unwrap();
            for d in result.diagnostics {
                assert!(!(99031..=99039).contains(&d.code), "{file}: {d:?}");
            }
            let report = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
            for d in report.diagnostics {
                assert_ne!(d.rule, "expression_binding", "{file}: {d:?}");
            }
            eprintln!("Checked {file}");
        }
    }
}
