//! Bounded, intraprocedural analysis of structured Vijeo Java scripts.
use super::{
    catalog::Severity::{self, Error, Warning},
    java, numeric,
    writes::Resolve,
};
use std::{collections::BTreeMap, ops::Range};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fact {
    Unset,
    Maybe,
    Unknown,
    Int(i32),
    Bool(bool),
    Nonzero,
}
#[derive(Default, Clone)]
struct Env<'a> {
    vars: BTreeMap<&'a str, Fact>,
    samples: samples::Samples<'a>,
    quality: super::communications::Quality,
}
mod samples;
use Fact::*;

fn merge<'a>(a: &mut Env<'a>, b: &Env<'a>) {
    a.quality.merge(&b.quality);
    a.samples.join(&b.samples);
    for (name, x) in &mut a.vars {
        let Some(&y) = b.vars.get(name) else { continue };
        if *x != y {
            *x = if matches!(*x, Unset | Maybe) || matches!(y, Unset | Maybe) {
                Maybe
            } else if nonzero(*x) && nonzero(y) {
                Nonzero
            } else {
                Unknown
            };
        }
    }
}
fn nonzero(f: Fact) -> bool {
    matches!(f, Nonzero) || matches!(f, Int(n) if n != 0)
}

fn trim<'a>(mut t: &'a [&'a str]) -> &'a [&'a str] {
    if t.len() > 512 {
        return t;
    }
    while let ["(", body @ .., ")"] = t {
        let mut depth = 0i32;
        if body.iter().any(|&s| {
            match s {
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => {}
            }
            depth < 0
        }) {
            break;
        }
        t = body;
    }
    t
}
fn value(t: &[&str], env: &Env) -> Fact {
    let t = trim(t);
    match t {
        ["true"] => Bool(true),
        ["false"] => Bool(false),
        [s] if env.vars.contains_key(s) => match env.vars[s] {
            Maybe | Unset => Unknown,
            v => v,
        },
        ["!", s] => match env.vars.get(s) {
            Some(Bool(v)) => Bool(!v),
            _ => Unknown,
        },
        _ => numeric::integer_constant(t).map_or(Unknown, Int),
    }
}
pub(super) fn constant_condition(raw: &str) -> Option<bool> {
    if raw.len() > 4096 {
        return None;
    }
    let words = crate::lint::comparison_tokens(raw)?;
    let tokens: Vec<_> = words.iter().map(String::as_str).collect();
    match trim(&tokens) {
        ["0"] => Some(false),
        ["1"] => Some(true),
        _ => truth(&tokens, &Env::default()),
    }
}

fn truth(t: &[&str], env: &Env) -> Option<bool> {
    let t = trim(t);
    if let Bool(v) = value(t, env) {
        return Some(v);
    }
    if let ["!", s] = t {
        if let Bool(v) = value(&[*s], env) {
            return Some(!v);
        }
    }
    let i = t.iter().position(|s| matches!(*s, "==" | "!=" | "<" | "<=" | ">" | ">="))?;
    let (x, y) = (value(&t[..i], env), value(&t[i + 1..], env));
    match (x, y, t[i]) {
        (Int(a), Int(b), op) => Some(match op {
            "==" => a == b,
            "!=" => a != b,
            "<" => a < b,
            "<=" => a <= b,
            ">" => a > b,
            _ => a >= b,
        }),
        (Bool(a), Bool(b), "==") => Some(a == b),
        (Bool(a), Bool(b), "!=") => Some(a != b),
        (Nonzero, Int(0), "==" | "!=") | (Int(0), Nonzero, "==" | "!=") => Some(t[i] == "!="),
        _ => None,
    }
}

fn narrow(t: &[&str], env: &mut Env, yes: bool) {
    let t = trim(t);
    env.quality.assume(t, yes);
    env.samples.refine(t, yes);
    let (name, op) = match t {
        [x, op, "0"] => (*x, *op),
        ["0", op, x] => (*x, *op),
        _ => return,
    };
    if let Some(f @ Unknown) = env.vars.get_mut(name) {
        match op {
            "==" | "!=" => *f = if yes == (op == "==") { Int(0) } else { Nonzero },
            "<" | ">" if yes => *f = Nonzero,
            "<=" | ">=" if !yes => *f = Nonzero,
            _ => {}
        }
    }
}

/// Method calls on live paths, in argument evaluation order.
pub(super) struct Call {
    pub name: String,
    pub method: String,
    pub value: Option<String>,
    pub line: u32,
    pub column: u32,
    pub unguarded: bool,
    pub good_heartbeat: Option<String>,
    // Straight-line region and loop evidence for the HMI/PLC audit.
    pub region: usize,
    pub polling: bool,
    pub repeating: bool,
    pub(super) end: usize,
    pub(super) copy_from: Option<String>,
}
struct Analysis<'a, 'b> {
    record: bool,
    region: usize,
    calls: Vec<Call>,
    t: Vec<&'a str>,
    pos: Vec<(u32, u32)>,
    close: Vec<usize>,
    i: usize,
    resolve: &'b Resolve<'b>,
    issues: Vec<(usize, Severity, u32, String)>,
}
impl<'a> Analysis<'a, '_> {
    fn report(&mut self, at: usize, s: Severity, c: u32, m: String) {
        if self.issues.len() < 512 {
            self.issues.push((at, s, c, m))
        }
    }
    fn split(&self, r: Range<usize>, sep: &str) -> Vec<Range<usize>> {
        let mut parts = Vec::new();
        let mut first = r.start;
        let mut i = first;
        while i < r.end {
            if self.t[i] == sep {
                parts.push(first..i);
                first = i + 1;
            }
            i = self.close[i] + 1;
        }
        parts.push(first..r.end);
        parts
    }

    fn refine(&self, r: Range<usize>, env: &mut Env<'a>, yes: bool) {
        // Only split a true conjunction or a false disjunction. Parentheses
        // and negation can wrap the whole guard, including a compound one.
        let mut pending = vec![(r, yes, 0u8)];
        while let Some((mut part, positive, depth)) = pending.pop() {
            if depth >= 16 {
                continue;
            }
            while part.len() >= 2 && self.t[part.start] == "(" && self.close[part.start] + 1 == part.end {
                part = part.start + 1..part.end - 1;
            }
            if part.is_empty() {
                continue;
            }
            if self.t[part.start] == "!" && part.len() >= 4 && self.t[part.start + 1] == "(" && self.close[part.start + 1] + 1 == part.end {
                pending.push((part.start + 2..part.end - 1, !positive, depth + 1));
                continue;
            }
            let mut compound = false;
            for sep in ["||", "&&"] {
                let parts = self.split(part.clone(), sep);
                if parts.len() > 1 {
                    if positive == (sep == "&&") {
                        pending.extend(parts.into_iter().map(|p| (p, positive, depth + 1)));
                    }
                    compound = true;
                    break;
                }
            }
            if !compound {
                narrow(&self.t[part], env, positive)
            }
        }
    }

    fn reads(&mut self, r: Range<usize>, env: &mut Env<'a>) {
        // Conditional expressions and nested assignments require their own
        // control flow. Discard stale facts instead of assuming a path.
        if self.t[r.clone()].contains(&"?") {
            for name in &self.t[r] {
                if let Some(v) = env.vars.get_mut(name) {
                    if matches!(*v, Unset) {
                        *v = Maybe
                    } else if !matches!(*v, Maybe) {
                        *v = Unknown
                    }
                }
            }
            return;
        }
        self.nan_comparison(r.clone(), env);
        for i in r.clone() {
            if self.t[i] == "." && i + 2 < r.end && self.t[i + 2] == "(" {
                let end = self.close[i + 2];
                if end >= i + 3 && end < r.end {
                    self.write_quality(r.start, i, end, env)
                }
                let access = env.quality.access(&self.t[r.start..i], self.t[i + 1], self.resolve);
                if self.record {
                    if let Some(name) = super::conflicts::path(&self.t[r.start..i]) {
                        let end = self.close[i + 2];
                        if end >= i + 3 && end < r.end {
                            let args = &self.t[i + 3..end];
                            // The compiler can append an index of zero to a scalar
                            // write. Keep other indices and multi-argument calls intact.
                            let value = if self.t[i + 1] == "write" && args.iter().filter(|&&s| s == ",").count() == 1 {
                                args.strip_suffix(&[",", "0"]).unwrap_or(args)
                            } else {
                                args
                            };
                            self.calls.push(Call {
                                good_heartbeat: if self.t[i + 1] == "write" { env.quality.good_heartbeat() } else { None },
                                unguarded: !env.quality.good(&name),
                                region: self.region,
                                polling: false,
                                repeating: false,
                                name,
                                method: self.t[i + 1].into(),
                                copy_from: if self.t[i + 1] == "write" { super::scaling::getter(&self.t[i + 3..end]) } else { None },
                                value: super::conflicts::literal(value),
                                line: self.pos[i].0,
                                column: self.pos[i].1,
                                end,
                            });
                        }
                    }
                }
                if let Some((code, msg)) = access {
                    self.report(i + 1, Warning, code, msg);
                }
            }
            let name = self.t[i];
            if i > 0 && self.t[i - 1] == "." {
                continue;
            }
            if matches!(name, "/" | "%") {
                let mut k = i + 1;
                while k + 3 < r.end && self.t[k + 1] == "." {
                    if matches!(self.t[k + 2], "getIntValue" | "getFloatValue") && self.t[k + 3] == "(" {
                        let path = self.t[i + 1..=k].join("");
                        if (self.resolve)(&path).is_some() {
                            self.report(
                                i,
                                Warning,
                                99060,
                                format!("Divisor read from '{path}' may be zero. Check a local copy before division."),
                            );
                        }
                        break;
                    }
                    k += 2;
                }
            }
            let Some(&fact) = env.vars.get(name) else { continue };
            if self.t.get(i + 1) == Some(&"=") {
                env.vars.insert(name, Unknown);
                continue;
            }
            if matches!(fact, Unset | Maybe) {
                let (level, reason) =
                    if fact == Unset { (Error, "is read before initialization") } else { (Warning, "may be uninitialized on some paths") };
                self.report(i, level, 99055, format!("Local '{name}' {reason}."));
            }
            let mut j = i;
            while j > r.start && self.t[j - 1] == "(" {
                j -= 1
            }
            if j > r.start && matches!(self.t[j - 1], "/" | "%") && !nonzero(fact) && !matches!(fact, Unset | Maybe | Bool(_))
                && (j == i || self.close[j] == i + (i - j))
            {
                let (s, m) = if fact == Int(0) { (Error, "is zero") } else { (Warning, "may be zero. Check it before division") };
                self.report(i, s, 99060, format!("Divisor '{name}' {m}."));
            }
            if matches!(self.t.get(i + 1), Some(&("++" | "--"))) || i > 0 && matches!(self.t[i - 1], "++" | "--") {
                env.vars.insert(name, Unknown);
            }
        }
    }

    // Refine the right operand of short-circuit conditions only along the
    // path that evaluates it. Never infer that an HMI getter stays constant.
    fn condition(&mut self, r: Range<usize>, env: &mut Env<'a>, depth: u8) -> Option<bool> {
        if depth == 0 {
            return None;
        }
        let mut r = r;
        while r.len() >= 2 && self.t[r.start] == "(" && self.close[r.start] + 1 == r.end {
            r = r.start + 1..r.end - 1
        }
        for sep in ["||", "&&"] {
            let parts = self.split(r.clone(), sep);
            if parts.len() > 1 {
                if self.t[r.clone()].iter().any(|s| matches!(*s, "++" | "--" | "=")) {
                    self.reads(r, env);
                    return None;
                }
                let mut scratch = env.clone();
                let stop = sep == "||";
                let mut known = true;
                for part in parts {
                    match self.condition(part.clone(), &mut scratch, depth - 1) {
                        Some(v) if v == stop => return Some(stop),
                        None => known = false,
                        _ => {}
                    }
                    self.refine(part, &mut scratch, !stop);
                }
                return known.then_some(!stop);
            }
        }
        self.decision_quality(r.clone(), env);
        self.reads(r.clone(), env);
        truth(&self.t[r], env)
    }
    fn simple(&mut self, mut r: Range<usize>, env: &mut Env<'a>) -> Option<String> {
        if r.is_empty() {
            return None;
        }
        if self.t[r.start] == "final" {
            r.start += 1;
        }
        if r.is_empty() {
            return None;
        }
        let decl = matches!(
            self.t[r.start],
            "int" | "short" | "byte" | "long" | "float" | "double" | "boolean" | "char" | "String" | "Object" | "StringBuffer"
        );
        if decl {
            r.start += 1
        }
        let mut write = None;
        for part in self.split(r, ",") {
            if part.is_empty() {
                continue;
            }
            let name = self.t[part.start];
            if decl && name != "[" {
                env.samples.set(name, None);
                env.vars.insert(name, Unset);
            }
            if env.vars.contains_key(name) && part.len() > 1 && self.t[part.start + 1] == "=" {
                let rhs = part.start + 2..part.end;
                self.reads(rhs.clone(), env);
                let origin = self.origin(rhs.clone(), env);
                env.samples.set(name, origin);
                env.quality.assign(name, trim(&self.t[rhs.clone()]));
                env.vars.insert(name, value(&self.t[rhs], env));
            } else if !decl {
                self.reads(part.clone(), env);
                if env.vars.contains_key(name) && part.len() > 2 && self.t[part.start + 2] == "=" {
                    if let Some(origin) = self.origin(part.start + 3..part.end, env) {
                        env.samples.set(name, Some(origin));
                    }
                    env.vars.insert(name, Unknown);
                }
                let t = &self.t[part];
                if let Some(k) = t.windows(3).position(|w| w == [".", "write", "("]) {
                    let path = &t[..k];
                    let Some(args) = t[k + 3..].strip_suffix(&[")"]) else { continue };
                    // Only adjacent scalar writes with side-effect-free RHS.
                    let args = args.strip_suffix(&[",", "0"]).unwrap_or(args);
                    if !path.is_empty()
                        && !path.iter().any(|s| matches!(*s, "[" | "(" | ")"))
                        && !args.iter().any(|s| matches!(*s, "," | "(" | ")" | "++" | "--" | "="))
                    {
                        let key = path.join("");
                        if (self.resolve)(&key).is_some() {
                            write = Some(key)
                        }
                    }
                }
            }
        }
        write
    }
    fn parens(&mut self) -> Option<Range<usize>> {
        if self.t.get(self.i) != Some(&"(") {
            return None;
        }
        let r = self.i + 1..self.close[self.i];
        self.i = r.end + 1;
        Some(r)
    }

    // A false return means this path cannot reach the following statement.
    fn block(&mut self, end: usize, env: &mut Env<'a>, depth: u8) -> Option<bool> {
        let mut prev = None;
        while self.i < end {
            let at = self.i;
            let (live, write) = self.statement(env, depth)?;
            if self.i <= at || self.i > end {
                return None;
            }
            if let Some(name) = &write {
                if prev.as_ref() == Some(name) {
                    self.report(at, Warning, 99059, format!("Consecutive writes to '{name}'. The first value may be lost."));
                }
            }
            prev = write;
            if !live {
                if self.i < end && self.t[self.i..end].iter().any(|s| *s != ";") {
                    self.report(self.i, Warning, 99057, "Unreachable statement after control transfer.".into());
                }
                self.i = end;
                return Some(false);
            }
        }
        Some(true)
    }
    fn statement(&mut self, env: &mut Env<'a>, depth: u8) -> Option<(bool, Option<String>)> {
        if depth == 0 || env.vars.len() > 512 {
            return None;
        }
        let at = self.i;
        let word = *self.t.get(at)?;
        self.i += 1;
        match word {
            "{" => {
                let mut scoped = env.clone();
                let live = self.block(self.close[at], &mut scoped, depth - 1)?;
                self.i += 1;
                env.quality.leave_scope(scoped.quality);
                env.samples.leave(&scoped.samples, env.vars.keys().copied());
                for (name, f) in &mut env.vars {
                    if let Some(v) = scoped.vars.get(name) {
                        *f = *v
                    }
                }
                Some((live, None))
            }
            "if" => {
                let r = self.parens()?;
                let known = self.condition(r.clone(), env, 16);
                if let Some(b) = known {
                    self.report(at, Warning, 99056, format!("Condition is always {b} on this path."))
                }
                let mut a = env.clone();
                self.refine(r.clone(), &mut a, true);
                let mark = (self.issues.len(), self.calls.len());
                self.region += 1;
                let live_a = self.statement(&mut a, depth - 1)?.0 && known != Some(false);
                if known == Some(false) {
                    self.issues.truncate(mark.0);
                    self.calls.truncate(mark.1)
                }
                let mut b = env.clone();
                self.refine(r, &mut b, false);
                let mut live_b = known != Some(true);
                if self.t.get(self.i) == Some(&"else") {
                    self.i += 1;
                    let mark = (self.issues.len(), self.calls.len());
                    self.region += 1;
                    live_b &= self.statement(&mut b, depth - 1)?.0;
                    if known == Some(true) {
                        self.issues.truncate(mark.0);
                        self.calls.truncate(mark.1)
                    }
                }
                self.region += 1;
                if live_a && live_b {
                    merge(&mut a, &b)
                }
                *env = if live_a { a } else { b };
                Some((live_a || live_b, None))
            }
            "while" | "for" | "do" => {
                let mut body = env.clone();
                let mut step = None;
                let mut cond = None;
                if word != "do" {
                    let r = self.parens()?;
                    cond = Some(if word == "for" {
                        let parts = self.split(r, ";");
                        let [init, test, update] = parts.as_slice() else { return None };
                        self.simple(init.clone(), &mut body);
                        env.samples.leave(&body.samples, env.vars.keys().copied());
                        // The initializer executes even when the loop runs zero times.
                        for (name, fact) in env.vars.iter_mut() {
                            if let Some(x) = body.vars.get(name) {
                                *fact = *x
                            }
                        }
                        step = Some(update.clone());
                        test.clone()
                    } else {
                        r
                    });
                }
                body.quality = Default::default();
                // A loop-carried value can differ on the next iteration.
                for f in body.vars.values_mut() {
                    if !matches!(*f, Unset | Maybe) {
                        *f = Unknown
                    }
                }
                let mut known = None;
                let mut test_start = self.calls.len();
                let mut test = cond.clone();
                self.region += 1;
                if let Some(r) = cond {
                    known = if r.is_empty() { Some(true) } else { self.condition(r.clone(), &mut body, 16) };
                    self.refine(r, &mut body, true);
                }
                let mut test_end = self.calls.len();
                self.region += 1;
                let start = self.i;
                let mark = (self.issues.len(), self.calls.len());
                let live = self.statement(&mut body, depth - 1)?.0;
                let exits = self.t[start..self.i].iter().any(|s| matches!(*s, "return" | "throw" | "break"));
                if let Some(r) = step {
                    if live {
                        self.simple(r, &mut body);
                    }
                }
                if word == "do" {
                    if self.t.get(self.i) != Some(&"while") {
                        return None;
                    }
                    self.i += 1;
                    let r = self.parens()?;
                    if self.t.get(self.i) != Some(&";") {
                        return None;
                    }
                    self.i += 1;
                    test = Some(r.clone());
                    test_start = self.calls.len();
                    known = self.condition(r, &mut body, 16);
                    test_end = self.calls.len();
                }
                self.region += 1;
                // A single getter compared with zero has no independent time or retry bound.
                // Ignore compound predicates and explicit exits rather than inferring a deadline.
                if self.record && !exits && known != Some(false) {
                    let single = test_end == test_start + 1
                        && test.is_some_and(|r| {
                            let call = &self.calls[test_start];
                            let operand = match trim(&self.t[r]) {
                                [expr @ .., "==" | "!=", "0" | "1" | "true" | "false"]
                                | ["0" | "1" | "true" | "false", "==" | "!=", expr @ ..] => trim(expr),
                                _ => return false,
                            };
                            call.method == "getIntValue" && super::scaling::getter(operand).as_ref() == Some(&call.name)
                        });
                    if single {
                        self.calls[test_start].polling = true;
                    }
                    if single || known == Some(true) {
                        for call in &mut self.calls[mark.1..] {
                            call.repeating = true;
                        }
                    }
                }
                if known == Some(false) && word != "do" {
                    self.issues.truncate(mark.0);
                    self.calls.truncate(mark.1);
                    self.report(at, Warning, 99056, "Loop condition is always false.".into());
                } else {
                    if known == Some(true) && !exits {
                        self.report(at, Warning, 99058, "Loop has a constant true condition and no visible exit.".into())
                    }
                    if word == "do" && live && !exits {
                        *env = body
                    } else {
                        merge(env, &body)
                    }
                }
                Some((true, None))
            }
            "switch" | "try" | "catch" | "finally" | "else" | "case" | "}" => None,
            ";" => Some((true, None)),
            _ => {
                while self.i < self.t.len() && self.t[self.i] != ";" {
                    if matches!(self.t[self.i], "{" | "}") {
                        return None;
                    }
                    self.i = self.close[self.i] + 1;
                }
                if self.i == self.t.len() {
                    return None;
                }
                let end = self.i;
                self.i += 1;
                let write = self.simple(at..end, env);
                Some((!matches!(word, "return" | "break" | "continue" | "throw"), write))
            }
        }
    }
}

pub(super) fn check(
    raw: &[String],
    positions: &[(u32, u32)],
    compiled: bool,
    resolve: &Resolve,
    emit: &mut dyn FnMut(u32, u32, Severity, u32, String),
) {
    analyze(raw, positions, compiled, resolve, emit, None);
}

pub(super) fn live_calls(src: &str, compiled: bool, resolve: &Resolve) -> Option<Vec<Call>> {
    if src.len() > 256 * 1024 {
        return None;
    }
    let (raw, pos) = crate::lint::positioned_tokens(src)?;
    calls_from_tokens(&raw, &pos, compiled, resolve)
}

pub(super) fn calls_from_tokens(raw: &[String], pos: &[(u32, u32)], compiled: bool, resolve: &Resolve) -> Option<Vec<Call>> {
    let mut calls = None;
    analyze(raw, pos, compiled, resolve, &mut |_, _, _, _, _| {}, Some(&mut calls));
    calls
}

fn analyze(
    raw: &[String],
    positions: &[(u32, u32)],
    compiled: bool,
    resolve: &Resolve,
    emit: &mut dyn FnMut(u32, u32, Severity, u32, String),
    output: Option<&mut Option<Vec<Call>>>,
) {
    if raw.len() > 32768 {
        return;
    }
    let mut a = Analysis {
        region: 0,
        record: output.is_some(),
        calls: vec![],
        t: vec![],
        pos: vec![],
        close: vec![],
        i: 0,
        resolve,
        issues: vec![],
    };
    let mut stack = Vec::new();
    let mut i = if compiled && raw.starts_with(&["end".into(), ":".into()]) { 2 } else { 0 };
    while i < raw.len() {
        let at = i;
        let mut s = raw[i].as_str();
        let next = raw.get(i + 1).map(String::as_str);
        if compiled && s == "TagDB" && next == Some(".") {
            i += 2;
            continue;
        }
        if let Some(link) = java::link(&raw[i..]) {
            s = link;
            i += 8;
        } else if let Some(b) = next {
            if positions[i + 1] == (positions[i].0, positions[i].1 + 1) {
                let pair = match (s, b) {
                    ("=", "=") => Some("=="),
                    ("!", "=") => Some("!="),
                    ("<", "=") => Some("<="),
                    (">", "=") => Some(">="),
                    ("&", "&") => Some("&&"),
                    ("|", "|") => Some("||"),
                    _ => None,
                };
                if let Some(pair) = pair {
                    s = pair;
                    i += 1
                }
            }
        }
        let n = a.t.len();
        if compiled && s == ")" && a.t.ends_with(&[".", "getTagDataQuality", "("])
            && java::quality_suffix(&raw[i + 1..]) && positions[i + 2] == (positions[i + 1].0, positions[i + 1].1 + 1)
        {
            a.t[n - 2] = "isDataQualityGood";
            i += 5;
        }
        match s {
            "(" | "[" | "{" => stack.push(n),
            ")" | "]" | "}" => {
                let Some(begin) = stack.pop() else { return };
                a.close[begin] = n;
            }
            _ => {}
        }
        a.t.push(s);
        a.pos.push(positions[at]);
        a.close.push(n);
        i += 1;
    }
    if !stack.is_empty() || a.block(a.t.len(), &mut Env::default(), 32).is_none() {
        return;
    }
    if let Some(out) = output {
        a.calls.sort_by_key(|c| c.end);
        *out = Some(a.calls);
    }
    for (at, s, c, m) in a.issues {
        let (l, p) = a.pos[at];
        emit(l, p, s, c, m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn issues(src: &str) -> Vec<(Severity, u32)> {
        let mut out = vec![];
        super::super::writes::script(
            src,
            false,
            &|name| (name == "A").then(|| super::super::writes::scalar("INT").unwrap()),
            &mut |_, _, s, c, _| {
                if c >= 99055 {
                    out.push((s, c))
                }
            },
        );
        out
    }
    #[test]
    fn assignments_and_exits() {
        assert_eq!(issues("int x; A.write(x);"), [(Error, 99055)]);
        assert_eq!(issues("int x; if (flag) x=1; A.write(x);"), [(Warning, 99055)]);
        assert!(issues("int x; if (flag) x=1; else x=2; A.write(x);").is_empty());
        assert!(issues("int x; if (flag) return; else x=42; A.write(x);").is_empty());
        assert_eq!(issues("if (flag) return; else return; A.write(1);"), [(Warning, 99057)]);
        assert_eq!(issues("int x=2; if (x>1) A.write(x); else A.write(0);"), [(Warning, 99056)]);
    }
    #[test]
    fn guarded_and_dynamic_division() {
        for s in ["if(d!=0){A.write(4/d);}", "if(d==0)return; A.write(4/d);", "if(d!=0 && x/d>1) return;", "if(d==0 || x/d>1) return;"] {
            assert!(issues(&format!("int d=A.getIntValue(); {s}")).is_empty(), "{s}");
        }
        assert_eq!(issues("int d=0; A.write(42/d);"), [(Error, 99060)]);
        assert_eq!(issues("int d=A.getIntValue(); A.write(42%d);"), [(Warning, 99060)]);
    }
    #[test]
    fn loops_and_blocks() {
        assert_eq!(issues("while(true){A.write(1);} for(;;){}"), [(Warning, 99058); 2]);
        assert_eq!(issues("while(false){A.write(1);}"), [(Warning, 99056)]);
        assert!(issues("for(int i=0;i<4;i++){if(i==1) continue; A.write(i);}").is_empty());
        assert!(issues("while(true){if(flag)break;}").is_empty());
        assert_eq!(issues("int j; while(flag)j=1; A.write(j);"), [(Warning, 99055)]);
        assert!(issues("int j; do { j=1; } while(flag); A.write(j);").is_empty());
    }
    #[test]
    fn paths_and_locations() {
        assert!(issues("int d=A.getIntValue(); if(d!=0 && enabled){A.write(1/d);}").is_empty());
        assert!(issues("int d=A.getIntValue(); if(d==0 || !enabled) return; A.write(1/d);").is_empty());
        assert!(issues("int d=A.getIntValue(); A.write(d==0 ? 0 : 3/d);").is_empty());
        assert!(issues("int d; for(d=0; d<10; d++){} A.write(d);").is_empty());
        assert!(issues("int d; if((d=A.getIntValue())!=0) A.write(d);").is_empty());
        assert_eq!(issues("int z=42/A.getIntValue();"), [(Warning, 99060)]);
        let ctx = crate::lint::Context::default();
        let reports = crate::lint::lint("int d;\nint x = d;", &ctx);
        assert!(reports.iter().any(|i| i.line == 2 && i.column == 9 && i.message.contains("99055")));
    }

    #[test]
    fn only_adjacent_scalar_writes() {
        assert_eq!(issues("{T,2:1.5,A}.write(1); /* gap */ A.write(2);"), [(Warning, 99059)]);
        assert!(issues(r#"String s="A.write(0); A.write(1);"; A.write(1); A.write(A.getIntValue()+1);"#).is_empty());
        assert!(issues("A[0].write(1); A[1].write(2); A.write(1,1); A.write(2,2);").is_empty());
    }
}
