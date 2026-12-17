//! Compare stored 0x5A script pairs without executing scripts.
use super::catalog::Severity::{self, Error, Warning};
use crate::widgets::action::{Action, Op};

pub(crate) fn check_actions(
    ops: &[Action],
    location: &str,
    resolve: &super::writes::Resolve,
    emit: &mut impl FnMut(Severity, u32, String),
) {
    for (index, action) in ops.iter().enumerate() {
        let at = format!("{location}/op{}", index + 1);
        super::writes::operation(&action.op, resolve, &mut |s, c, m| emit(s, c, format!("[{at}] {m}")));
        match &action.op {
            Op::Script { source, compiled } => {
                if let Some((level, code, detail)) = compare(source, compiled) {
                    emit(level, code, format!("[{location}/op{}] Java: {detail}", index + 1));
                }
            }
            Op::Decision { if_true, if_false, .. } => {
                let path = format!("{location}/op{}", index + 1);
                check_actions(if_true, &format!("{path}/true"), resolve, emit);
                check_actions(if_false, &format!("{path}/false"), resolve, emit);
            }
            _ => {}
        }
    }
}

fn starts(tokens: &[String], seq: &[&str]) -> bool {
    tokens.get(..seq.len()).is_some_and(|prefix| prefix.iter().map(String::as_str).eq(seq.iter().copied()))
}

// Recognize complete serialized links only outside comments and quoted literals.
pub(super) fn link(tokens: &[String]) -> Option<&str> {
    let [open, kind, comma, arity, colon, ids, sep, name, close, ..] = tokens else { return None };
    if open != "{" || !matches!(kind.as_str(), "T" | "F") || comma != "," || colon != ":" || sep != "," || close != "}" {
        return None;
    }
    let n = match arity.as_str() {
        "2" => 2,
        "3" => 3,
        _ => return None,
    };
    if ids.split('.').count() != n || !ids.split('.').all(|v| v.parse::<u32>().is_ok()) {
        return None;
    }
    Some(name)
}

// ScriptEngine expands isDataQualityGood() into this exact comparison.
pub(super) fn quality_suffix(tokens: &[String]) -> bool {
    starts(tokens, &["=", "=", "CgpTag", ".", "TAG_QUALITY_GOOD"])
}

pub(super) fn normalize(tokens: &[String], compiled: bool) -> Vec<&str> {
    let mut input = tokens;
    let mut output = Vec::new();
    let mut braces = Vec::new();
    let mut args = Vec::new();
    while let Some((first, rest)) = input.split_first() {
        if !compiled {
            if let Some(name) = link(input) {
                output.push(name);
                input = &input[9..];
                continue;
            }
        }
        let at_root = output.last() != Some(&".");
        if compiled && !at_root && starts(input, &["getTagDataQuality", "(", ")"]) && quality_suffix(&input[3..]) {
            output.extend(["isDataQualityGood", "(", ")"]);
            input = &input[8..];
            continue;
        }
        if compiled && starts(input, &["CgpSystemConst", "."]) && input.get(3).is_some_and(|s| s == ")") {
            let constant = input[2].as_str();
            if (output.ends_with(&["Sys", ".", "getInfoString", "("]) && super::expr::SYS_INFO_STRING_CONSTS.contains(&constant))
                || (output.ends_with(&["Sys", ".", "getInfoInt", "("]) && super::expr::SYS_INFO_INT_CONSTS.contains(&constant))
            {
                input = &input[2..];
                continue;
            }
        }
        if compiled && at_root && starts(input, &["TagDB", "."]) {
            input = &input[2..];
            continue;
        }
        // ScriptEngine wraps a loop body in an extra block containing this call.
        if compiled && starts(input, &["{", "CgpScriptWatchdog", ".", "checkExecution", "(", ")", ";"]) {
            braces.push(true);
            input = &input[7..];
            continue;
        }
        input = rest;
        if first == "{" {
            braces.push(false);
        }
        if first == "}" && braces.pop() == Some(true) {
            continue;
        }
        if compiled && at_root && first == "CgpSystem" && starts(rest, &["."]) {
            output.push("Sys");
            continue;
        }
        // Some projects store write(value, 0) for write(value). Only drop a
        // literal zero in the second argument of the write call itself.
        match first.as_str() {
            "(" => args.push((output.ends_with(&[".", "write"]), 0usize)),
            "," => {
                if let Some((write, commas)) = args.last_mut() {
                    *commas += 1;
                    if *write && *commas == 1 && starts(rest, &["0", ")"]) {
                        input = &rest[1..];
                        continue;
                    }
                }
            }
            ")" => {
                args.pop();
            }
            _ => {}
        }
        output.push(first.as_str());
        if !at_root && matches!(first.as_str(), "getIntValue" | "getFloatValue" | "getStringValue") && starts(rest, &["(", "0", ")"]) {
            output.extend(["(", ")"]);
            input = &rest[3..];
        }
    }
    output
}

fn compare(source: &str, compiled: &str) -> Option<(Severity, u32, String)> {
    let incomplete = || Some((Warning, 99046, "Cannot compare this script pair completely. Review or recompile in Designer.".into()));
    if source.len().max(compiled.len()) > 256 * 1024 {
        return incomplete();
    }
    let Some(raw) = crate::lint::comparison_tokens(source) else { return incomplete() };
    if compiled.trim().is_empty() {
        return (!raw.is_empty()).then(|| (Error, 99043, "Executable source has no compiled Java.".into()));
    }
    let Some(java) = crate::lint::comparison_tokens(compiled) else { return incomplete() };
    if !starts(&java, &["end", ":", "{"]) || java.last().map(String::as_str) != Some("}") {
        return incomplete();
    }
    // ScriptEngine expands the quality predicate into an integer comparison.
    // Normalizing that expansion first would conceal an invalid unary negation.
    for (i, token) in java.iter().enumerate() {
        if token != "!" || !starts(&java[i + 1..], &["TagDB", "."]) {
            continue;
        }
        let mut j = i + 3;
        while java.get(j + 1).is_some_and(|s| s == ".") {
            j += 2;
        }
        if starts(&java[j..], &["getTagDataQuality", "(", ")"]) {
            return Some((Error, 99045, "Java negates integer tag quality. Group the predicate as !(Tag.isDataQualityGood()) and recompile.".into()));
        }
    }
    let a = normalize(&raw, false);
    let b = normalize(&java[3..java.len() - 1], true);
    if a == b {
        // A linked variable must still be qualified in generated Java. The
        // member token (arity 3) shares the prefix of its parent.
        let linked = raw.windows(9).filter(|w| w[1] == "T" && w[3] == "2" && link(w).is_some()).count();
        let qualified = java.windows(2).filter(|w| starts(w, &["TagDB", "."])).count();
        if qualified < linked {
            return Some((
                Error,
                99044,
                format!("Source contains {linked} variable links but Java has only {qualified} TagDB references."),
            ));
        }
        return None;
    }
    if a.is_empty() || b.is_empty() {
        return Some((
            Error,
            99043,
            if b.is_empty() { "Empty compiled body with executable source." } else { "Compiled body has no executable source." }.into(),
        ));
    }
    let i = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let expected = a.get(i).copied().unwrap_or("<end>");
    let actual = b.get(i).copied().unwrap_or("<end>");
    // Leave unfamiliar native rewrites for review instead of blocking a save.
    if b.iter().any(|s| s.starts_with("Cgp")) || a.iter().any(|s| s.contains('$') && !s.starts_with('"')) {
        return incomplete();
    }
    let receiver = |s: &[&str]| s.get(i + 1) == Some(&".") || (i > 0 && s.get(i - 1) == Some(&"."));
    let code = if receiver(&a) || receiver(&b) { 99044 } else { 99045 };
    let display = |s: &str| if s.starts_with(['"', '\'']) { "<literal>".into() } else { s.chars().take(60).collect::<String>() };
    let what = if expected.starts_with(['"', '\'']) && actual.starts_with(['"', '\'']) {
        "quoted literal differs".to_owned()
    } else {
        format!("source '{}', compiled '{}'", display(expected), display(actual))
    };
    Some((Error, code, format!("Mismatch at token {}: {what}. Verify the source and recompile.", i + 1)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script;
    use std::path::Path;

    #[test]
    fn native_system_constants_and_quality_guards() {
        let src = "String ip = Sys.getInfoString(IP_ADDRESS_1); int n = Sys.getInfoInt(STATION_NUMBER);";
        let java = "end:{String ip=CgpSystem.getInfoString(CgpSystemConst.IP_ADDRESS_1); int n=CgpSystem.getInfoInt(CgpSystemConst.STATION_NUMBER);}";
        assert_eq!(compare(src, java), None);
        assert_eq!(compare(src, &java.replace("IP_ADDRESS_1", "IP_ADDRESS_2")).unwrap().0, Error);
        assert!(compare(src, &java.replace("IP_ADDRESS_1", "CgpSystem.IP_ADDRESS_1")).is_some());
        let src = "if (Level.isDataQualityGood()) { int n = Level.getIntValue(); }";
        let java = "end:{if(TagDB.Level.getTagDataQuality() == CgpTag.TAG_QUALITY_GOOD){int n=TagDB.Level.getIntValue(0);}}";
        assert_eq!(compare(src, java), None);
        assert!(compare(src, &java.replace("==", "!=")).is_some());
        assert!(compare(src, &java.replace("GOOD", "BAD")).is_some());
        assert_eq!(compare("!Level.isDataQualityGood();", "end:{!TagDB.Level.getTagDataQuality() == CgpTag.TAG_QUALITY_GOOD;}").unwrap().1, 99045);
        assert_eq!(compare("!(Level.isDataQualityGood());", "end:{!(TagDB.Level.getTagDataQuality() == CgpTag.TAG_QUALITY_GOOD);}"), None);
    }

    #[test]
    fn compares_operators_literals_receivers_and_indices() {
        let src = "if ({F,2:1.9,Area}.{T,2:1.12,Level}.getIntValue() > 80) { {T,2:1.18,Motor}.write(1); }";
        let java = "end:{if(TagDB.Area.Level.getIntValue(0)>80){TagDB.Motor.write(1,0);}}";
        assert_eq!(compare(src, java), None);
        assert_eq!(compare(src, &java.replace("TagDB.Motor", "Motor")).unwrap().1, 99044);
        for (from, to, code) in [
            ("Motor", "OtherMotor", 99044),
            ("Level", "Pressure", 99044),
            ("getIntValue", "getFloatValue", 99044),
            (">", "<", 99045),
            ("80", "81", 99045),
            ("(0)", "(1)", 99045),
            ("(1,0)", "(1,1)", 99045),
            ("write(1", "write(0", 99045),
            ("TagDB.Motor.write(1,0);", "", 99044),
        ] {
            let (s, c, _) = compare(src, &java.replace(from, to)).unwrap();
            assert_eq!((s, c), (Error, code), "{from} -> {to}");
        }
        assert_eq!(compare("X.write(Math.max(5, 0));", "end:{TagDB.X.write(Math.max(5,0),0);}"), None);
        assert!(compare("X.write(Math.max(5, 0));", "end:{TagDB.X.write(Math.max(5),0);}").is_some());
    }

    #[test]
    fn preserves_quoted_text_and_handles_incomplete_pairs() {
        let src = r#"Label.write("/* TagDB.X */ {T,2:1.3,Name} \n"); // ignored"#;
        let java = r#"end:{TagDB.Label.write("/* TagDB.X */ {T,2:1.3,Name} \n");}"#;
        assert_eq!(compare(src, java), None);
        let changed = compare(src, &java.replace("\\n", "n")).unwrap();
        assert_eq!(changed.1, 99045);
        assert!(!changed.2.contains("TagDB.X"));
        assert_eq!(compare("// unused", ""), None);
        assert_eq!(compare(src, "").unwrap().1, 99043);
        assert_eq!(compare(src, "end:{}").unwrap().1, 99043);
        assert_eq!(compare("", java).unwrap().1, 99043);
        assert_eq!(compare(src, "end:{").unwrap().1, 99046);
        assert_eq!(compare("X.write(1);", "unexpected").unwrap().0, Warning);
        assert_eq!(compare("{T,2:1.5,Drive}.{T,3:1.5.2,Speed}.write(12);", "end:{TagDB.Drive.Speed.write(12);}"), None);
    }

    #[test]
    fn nested_decision_reports_the_branch_and_operation_once() {
        let bad = Action::new(Op::Script { source: "A.write(1);".into(), compiled: "end:{TagDB.B.write(1);}".into() }, 1);
        let op = Op::Decision { cond: crate::widgets::expr::Expr::cond("Ready"), if_true: vec![], if_false: vec![bad] };
        let mut out = Vec::new();
        check_actions(&[Action::new(op, 1)], "WhenRelease", &|_| None, &mut |s, c, m| out.push((s, c, m)));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1, 99044);
        assert!(out[0].2.contains("WhenRelease/op1/false/op1"));
    }

    #[test]
    fn function_key_pair_reaches_both_offline_validators() {
        use crate::peripherals::function_keys::{serialize_function_key_stream, FunctionKeyRaw, FunctionKeyStateRaw, FunctionKeyStreamRaw};
        use crate::{swx, validator, vdz_validate};
        let mut c = swx::open_vdz(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let target = &swx::read_targets(&mut c, None)[0].storage;
        let dir = format!("/Targets/{target}/FunctionKeyManagerStorage");
        c.create_storage_all(&dir).unwrap();
        let action = Action::new(Op::Script { source: "Sys.beep(false);".into(), compiled: "end:{CgpSystem.beep(true);}".into() }, 1);
        let key = FunctionKeyRaw {
            key_def: 1,
            states: vec![FunctionKeyStateRaw { condition_raw: 1, actions: vec![action] }],
            interlock_enabled: false,
            interlock_expr: None,
            security_group_id: String::new(),
            hold_delay_enabled: false,
            hold_delay: None,
        };
        let raw = FunctionKeyStreamRaw { primary_keys: vec![key], ..Default::default() };
        swx::write_stream(&mut c, &format!("{dir}/FunctionKeyManagerStream"), &serialize_function_key_stream(&raw)).unwrap();
        let full = validator::collect_cfb(&mut c, None, None).unwrap();
        assert_eq!(full.diagnostics.iter().filter(|d| d.code == 99045).count(), 1);
        let short = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
        assert_eq!(short.diagnostics.iter().filter(|d| d.rule == "java_integrity" && d.code == Some(99045)).count(), 1);
    }

    #[test]
    fn project_pairs() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        for dir in [
            root.join("../../docs/Laboratorio-631"),
            root.join("../../docs/reference/vd-6.3/corpus"),
            std::path::PathBuf::from(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples"),
        ] {
            let Ok(paths) = std::fs::read_dir(dir) else { continue };
            for file in paths.flatten().map(|p| p.path()).filter(|p| p.extension().is_some_and(|e| e == "vdz")) {
                let mut c = crate::swx::open_vdz(&file).unwrap();
                let scripts = script::list_target_scripts(&mut c, 0).unwrap();
                for pair in scripts {
                    assert_eq!(super::compare(&pair.source, &pair.compiled), None, "{file:?} {}", pair.location);
                }
            }
        }
    }

    #[test]
    fn native_pairs() {
        let frame = Path::new(r"C:\Program Files (x86)\Schneider Electric\Vijeo-Designer 6.3\Vijeo-Frame");
        if !script::is_available(frame) {
            return;
        }
        let symbols = [("Flag", "BOOL"), ("Level", "INTEGER"), ("Pump.Speed", "REAL"), ("Label", "STRING")]
            .map(|(n, t)| (n.to_owned(), t.to_owned()));
        let scripts = [
            "if (Level.getIntValue() > 80) { Flag.write(true); } else { Flag.write(false); }",
            "Sys.beep(false);",
            "int n = 0;\nfor (int i = 0; i < 3; i++) { n = n + i; }\nLabel.write(\"n\" + n);\nPump.Speed.write((float)Math.sqrt(2.0));",
            "Level.write(Level.getIntValue() + 1);",
            "Flag.write(1);",
            "if (Flag.getIntValue() != 0) Level.write(42);",
            "Label.write(\"TagDB.Flag /*literal*/\");",
        ]
        .map(str::to_owned);
        let results = script::compile(frame, &symbols, &scripts).unwrap();
        assert_eq!(results.len(), scripts.len());
        for (src, result) in scripts.iter().zip(results) {
            let compiled = result.compiled.unwrap();
            assert_eq!(super::compare(src, &compiled), None, "{src} -> {compiled}");
            if src.contains("> 80") {
                assert_eq!(compare(src, &compiled.replace(">80", "<80")).unwrap().1, 99045);
                assert_eq!(compare(src, &compiled.replace("TagDB.Flag", "TagDB.Level")).unwrap().1, 99044);
            }
        }
    }
}
