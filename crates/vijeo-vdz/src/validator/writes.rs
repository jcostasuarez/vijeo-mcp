//! Static write checks shared by Java, native operations and TouchAnimation.
use super::catalog::Severity::{self, Error, Warning};
use super::expr::ExprType as Ty;
use super::numeric::{self, Target};
use crate::actions::{expr_text, native_kind as k};
use crate::tagdb::{simple_type, TagDb};
use crate::widgets::action::Op;
use std::collections::HashMap;

pub(crate) type Resolve<'a> = dyn Fn(&str) -> Option<Target> + 'a;
type Report<'a> = dyn FnMut(Severity, u32, String) + 'a;

// Designer 6.3 Help, InputAddress, "System Variable Attribute: Read only".
// Sharing=Read Only controls access from OTHER targets, not local writes.
pub(crate) fn read_only(name: &str) -> bool {
    name.starts_with('_')
        && matches!(
            name.to_ascii_lowercase().as_str(),
            "_airplus.connections"
                | "_backlight.status"
                | "_ipaddressstatus"
                | "_ipaddress2status"
                | "_day"
                | "_dayoftheweek"
                | "_filetransferstatus"
                | "_hour"
                | "_inputstatus"
                | "_lasterrorstring"
                | "_minutes"
                | "_month"
                | "_remoteviewer.connections"
                | "_remoteviewer.disableconnections"
                | "_seconds"
                | "_timezoneoffset"
                | "_userlevel"
                | "_username"
                | "_year2"
                | "_year4"
        )
}

pub(crate) fn scalar(name: &str) -> Option<Target> {
    match name.split('[').next()?.trim().to_ascii_uppercase().as_str() {
        "BOOL" | "DISCRETE" => Some(Ty::Bool.into()),
        "INT" => Some(Target::integer("INT")),
        "UINT" => Some(Target::integer("UINT")),
        "DINT" => Some(Target::integer("DINT")),
        "UDINT" => Some(Target::integer("UDINT")),
        "INTEGER" => Some(Target::integer("Integer")),
        "BITFIELD16" | "BITFIELD32" => Some(Ty::Int.into()),
        "REAL" | "FLOAT" => Some(Ty::Real.into()),
        "STRING" => Some(Ty::String.into()),
        _ => None,
    }
}

pub(crate) fn resolver(db: &TagDb) -> impl Fn(&str) -> Option<Target> + '_ {
    move |name| {
        let code = db.declared_type(name)?;
        let element = db.data_type(code).and_then(|t| t.array).map_or(code, |a| a.element);
        let mut target = scalar(simple_type(element)?)?;
        if let Some(var) = db.find_var(name) {
            target.range = db.input_limits(var, target.kind);
        }
        target.external = super::communications::external(db, name);
        Some(target)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Bit,
    Word,
    Delta,
    Text,
    Write,
    Add,
    Xw,
}

pub(super) fn input(name: &str, emit: &mut Report) -> bool {
    if !read_only(name) {
        return false;
    }
    emit(Error, 99048, format!("Cannot write to read-only system variable '{name}'."));
    true
}

fn check(name: &str, mode: Mode, value: Option<Ty>, binary: bool, resolve: &Resolve, emit: &mut Report) {
    if input(name, emit) {
        return;
    }
    let Some(dest) = resolve(name).map(|d| d.ty) else { return };
    let required = match mode {
        Mode::Bit if dest != Ty::Bool => Some("BOOL"),
        Mode::Word | Mode::Delta | Mode::Add if !matches!(dest, Ty::Int | Ty::Real) => Some("integer or REAL"),
        Mode::Text if dest != Ty::String => Some("STRING"),
        Mode::Xw if dest != Ty::Int => Some("integer"),
        _ => None,
    };
    if let Some(expected) = required {
        let code = if matches!(mode, Mode::Bit | Mode::Word | Mode::Delta) { 99004 } else { 99047 };
        emit(Error, code, format!("Invalid write to '{name}' ({dest:?}). Expected {expected}."));
        return;
    }
    let Some(src) = value else { return };
    let target = if matches!(mode, Mode::Xw) { Ty::Bool } else { dest };
    if src == target || (src == Ty::Int && (target == Ty::Real || target == Ty::Bool && binary)) {
        return;
    }
    if src == Ty::String || target == Ty::String || matches!(mode, Mode::Add | Mode::Xw) {
        emit(Error, 99047, format!("Incompatible {src:?} value for '{name}' (expected {target:?})."));
    } else {
        emit(Warning, 99049, format!("Review {src:?} to {target:?} conversion when writing '{name}'."));
    }
}

pub(super) fn native(name: &str, mode: Mode, source: Option<&str>, resolve: &Resolve, emit: &mut Report) {
    let value = source.and_then(|v| resolve(v).map(|d| d.ty).or_else(|| literal(v)));
    if matches!(mode, Mode::Word) && !read_only(name) {
        if let (Some(dest), Some(src)) = (resolve(name), source) {
            if numeric::native(name, dest, src, emit) {
                return;
            }
        }
    }
    check(name, mode, value, false, resolve, emit);
}

pub(super) fn operation(op: &Op, resolve: &Resolve, emit: &mut Report) {
    let (dest, mode, value) = match op {
        Op::BitSet(e) | Op::BitReset(e) | Op::BitToggle(e) | Op::BitMomentaryOn(e) | Op::BitMomentaryOff(e) => (e, Mode::Bit, None),
        Op::WordSet { dest, value } => (dest, Mode::Word, Some(value)),
        Op::WordAdd { dest, value } | Op::WordSubtract { dest, value } => (dest, Mode::Delta, Some(value)),
        Op::Other { kind: k::STRING_OVERWRITE | k::STRING_ADD, exprs, .. } if !exprs.is_empty() => (&exprs[0], Mode::Text, exprs.get(1)),
        Op::Script { source, compiled } => {
            let mut original = HashMap::<_, usize>::new();
            script(source, false, resolve, &mut |line, col, s, c, m| {
                *original.entry((c, m.clone())).or_default() += 1;
                emit(s, c, format!("Java {line}:{col} {m}"))
            });
            script(compiled, true, resolve, &mut |line, col, s, c, m| {
                if let Some(n) = original.get_mut(&(c, m.clone())).filter(|n| **n > 0) {
                    *n -= 1;
                } else {
                    emit(s, c, format!("Compiled Java {line}:{col} {m}"))
                }
            });
            return;
        }
        _ => return,
    };
    if dest.raw.contains('$') || !dest.placeholders.is_empty() {
        return;
    }
    native(&expr_text(dest), mode, value.map(expr_text).as_deref(), resolve, emit);
}

fn literal(s: &str) -> Option<Ty> {
    if s.starts_with('"') && s.ends_with('"') {
        return Some(Ty::String);
    }
    if matches!(s, "true" | "false") {
        return Some(Ty::Bool);
    }
    if s.parse::<i64>().is_ok() || s.strip_prefix("0x").is_some_and(|n| u64::from_str_radix(n, 16).is_ok()) {
        return Some(Ty::Int);
    }
    if s.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | '+' | '-'))
        && s.trim_end_matches(['f', 'F', 'd', 'D']).parse::<f64>().is_ok()
    {
        return Some(Ty::Real);
    }
    None
}

fn java_type(s: &str) -> Option<Ty> {
    match s {
        "String" => Some(Ty::String),
        "boolean" => Some(Ty::Bool),
        "int" | "short" | "long" | "byte" => Some(Ty::Int),
        "float" | "double" => Some(Ty::Real),
        _ => None,
    }
}

// Infer only supported expressions. Bound recursion even for pathological inputs.
fn infer(t: &[&str], locals: &HashMap<&str, Ty>, budget: u8) -> Option<Ty> {
    if budget == 0 {
        return None;
    }
    let sub = |part: &[&str]| infer(part, locals, budget - 1);
    if let [s] = t {
        return literal(s).or_else(|| locals.get(s).copied());
    }
    let mut depth = 0i32;
    let mut split = None;
    let mut boolean = false;
    let mut outer = true;
    for (i, &s) in t.iter().enumerate() {
        match s {
            "(" | "[" => depth += 1,
            ")" | "]" => {
                depth -= 1;
                if depth == 0 && i + 1 < t.len() {
                    outer = false
                }
            }
            "?" | ":" if depth == 0 => return None,
            "<" | ">" if depth == 0 && t.get(i + 1) == Some(&s) => return None,
            "&" | "|" if depth == 0 && t.get(i + 1) == Some(&s) => boolean = true,
            "=" if depth == 0 && i > 0 && matches!(t[i - 1], "!" | "=") => boolean = true,
            "<" | ">" if depth == 0 => boolean = true,
            "+" | "-" | "*" | "/" | "%" if depth == 0 && i > 0 => split = Some(i),
            _ => {}
        }
    }
    if boolean {
        return Some(Ty::Bool);
    }
    if let Some(i) = split {
        let a = sub(&t[..i])?;
        let b = sub(&t[i + 1..])?;
        if a == Ty::String || b == Ty::String {
            return (t[i] == "+").then_some(Ty::String);
        }
        return Some(if a == Ty::Real || b == Ty::Real { Ty::Real } else { Ty::Int });
    }
    match t {
        ["(", body @ .., ")"] if outer => sub(body),
        ["(", ty, ")", ..] => java_type(ty),
        ["!", ..] => Some(Ty::Bool),
        ["+" | "-", rest @ ..] => sub(rest),
        [.., ".", method, "(", ")"] | [.., ".", method, "(", _, ")"] => match *method {
            "getStringValue" => Some(Ty::String),
            "getIntValue" => Some(Ty::Int),
            "getFloatValue" => Some(Ty::Real),
            "X" => Some(Ty::Bool),
            _ => None,
        },
        _ => None,
    }
}

fn receiver(mut t: &[&str]) -> Option<String> {
    let mut parts = Vec::new();
    loop {
        if t.last() == Some(&"]") {
            let mut depth = 0;
            let i = t.iter().rposition(|&s| {
                if s == "]" {
                    depth += 1
                } else if s == "[" {
                    depth -= 1
                }
                depth == 0
            })?;
            t = &t[..i];
        }
        let (&name, rest) = t.split_last()?;
        if !name.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            return None;
        }
        parts.push(name);
        let Some(prefix) = rest.strip_suffix(&["."]) else { break };
        t = prefix;
    }
    parts.reverse();
    Some(parts.join("."))
}

pub(crate) fn script(src: &str, compiled: bool, resolve: &Resolve, emit: &mut dyn FnMut(u32, u32, Severity, u32, String)) {
    if src.len() > 256 * 1024 || src.trim().is_empty() {
        return;
    }
    let Some((raw, positions)) = crate::lint::positioned_tokens(src) else { return };
    super::flow::check(&raw, &positions, compiled, resolve, emit);
    numeric::divisors(&raw, true, &mut |i, s, c, m| emit(positions[i].0, positions[i].1, s, c, m));
    let is_method = |s: &str| matches!(s, "write" | "add" | "XW");
    let mut sites =
        raw.windows(3).enumerate().filter(|(_, w)| w[0] == "." && is_method(&w[1]) && w[2] == "(").map(|(i, _)| positions[i + 1]);
    let t = super::java::normalize(&raw, compiled);
    let mut locals = HashMap::new();
    for (i, w) in t.windows(3).enumerate() {
        if let Some(ty) = java_type(w[0]) {
            if matches!(w[2], "=" | ";" | ",") {
                locals.insert(w[1], ty);
            }
        }
        if w[0] != "." || !is_method(w[1]) || w[2] != "(" {
            continue;
        }
        let (line, col) = sites.next().unwrap_or((1, 1));
        let Some(name) = receiver(&t[..i]) else { continue };
        let mode = match w[1] {
            "XW" => Mode::Xw,
            "add" => Mode::Add,
            _ => Mode::Write,
        };
        let args = &t[i + 3..];
        let mut depth = 0;
        let mut start = 0;
        let mut value = &args[..0];
        for (j, &s) in args.iter().enumerate() {
            match s {
                "(" | "[" | "{" => depth += 1,
                "," if depth == 0 && matches!(mode, Mode::Xw) && start == 0 => start = j + 1,
                ")" | "," if depth == 0 => {
                    value = &args[start..j];
                    break;
                }
                ")" | "]" | "}" => depth -= 1,
                _ => {}
            }
        }
        if !read_only(&name) {
            if let Some(dest) = resolve(&name) {
                let mut report = |s, c, m| emit(line, col, s, c, m);
                match mode {
                    Mode::Write if numeric::java(&name, dest, value, &mut report) => continue,
                    Mode::Xw if start > 0 => numeric::bit(&name, dest, &args[..start - 1], &mut report),
                    _ => {}
                }
            }
        }
        check(&name, mode, infer(value, &locals, 24), matches!(value, ["0" | "1"]), resolve, &mut |s, c, m| emit(line, col, s, c, m));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::expr::Expr;
    fn resolve(name: &str) -> Option<Target> {
        match name {
            "Run" => Some(Ty::Bool),
            "Text" => Some(Ty::String),
            "Speed" => Some(Ty::Real),
            "Count" | "Drive.Rpm" | "Values" => Some(Ty::Int),
            _ => None,
        }
        .map(Into::into)
    }
    fn findings(src: &str) -> Vec<(Severity, u32)> {
        let mut out = Vec::new();
        script(src, false, &resolve, &mut |_, _, s, c, _| {
            if c <= 99049 {
                out.push((s, c))
            }
        });
        out
    }
    #[test]
    fn known_types_and_getters() {
        let src = r#"String s="1";
        Count.write(s); Run.write(Text.getStringValue()); Text.write(Count.getIntValue());
        Values[i].write("abc",0); {T,2:1.5,Drive}.{T,3:1.5.2,Rpm}.write("0");
        Run.add(2); Count.add(1.5); Speed.XW(1,true); Count.XW(pos(1,2),"yes");"#;
        assert_eq!(findings(src), [(Error, 99047); 9]);
        assert_eq!(findings("Count.write((float)2.5); Run.write(2); Speed.write(false);"), [(Warning, 99049); 3]);
    }
    #[test]
    fn allowed_conversions_unknowns_and_comments() {
        assert!(findings(
            r#"Run.write(1); Run.write(0); Run.write(Count.getIntValue()>2);
        Speed.add(2); Count.XW(3,true); Count.write((int)Speed.getFloatValue());
        Count.write(f(1,2)); Count.write(1 << 4); Count.write(3 & 2);
        Text.write("_Hour.write(1);" + 4); /* _Day.write(1); */ _CurPanelID.write(1);
        _BackLight.Control.write(1); _Unknown.write(1);"#
        )
        .is_empty());
    }
    #[test]
    fn permissions_independent_of_type_and_compiled_only() {
        assert_eq!(findings("_Hour.write(f()); _BackLight.Status.add(1); _userlevel.XW(0,false);"), [(Error, 99048); 3]);
        let op = Op::Script { source: "Count.write(1);".into(), compiled: "end:{TagDB._Hour.write(1);}".into() };
        operation(&op, &resolve, &mut |_, c, m| {
            assert_eq!(c, 99048);
            assert!(m.contains("Compiled Java"))
        });
        let mut codes = vec![];
        for op in [
            op,
            Op::WordSet { dest: Expr::word_dest("Count"), value: Expr::int_value("Text") },
            Op::BitReset(Expr::bit_dest("_InputStatus")),
            Op::Other { kind: k::STRING_ADD, exprs: vec![Expr::word_dest("Count")], strings: vec![] },
        ] {
            operation(&op, &resolve, &mut |_, c, _| codes.push(c))
        }
        assert_eq!(codes, [99048, 99047, 99048, 99047]);
    }
    #[test]
    fn standalone_lint_preserves_location() {
        let mut ctx = crate::lint::Context::default();
        ctx.add_variable("Count", "INT");
        let issues = crate::lint::lint("// write\nCount.write(\"bad\");", &ctx);
        assert_eq!(issues.len(), 1);
        assert_eq!((issues[0].line, issues[0].column), (2, 7));
        assert!(issues[0].message.contains("99047"));
    }
}
