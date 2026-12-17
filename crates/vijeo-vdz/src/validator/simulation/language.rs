//! Bounded interpreter for a deliberately small, side-effect-free subset of
//! Designer's generated code. Never launches a VM or calls project methods.
use super::super::java;
use std::collections::BTreeMap;
pub(super) type Bounds = BTreeMap<String, std::ops::RangeInclusive<i32>>;
pub(super) type Result<T> = std::result::Result<T, &'static str>;
pub(super) type Values = BTreeMap<String, i32>;

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Number(i32),
    Text(String),
    Unknown,
}
use Value::*;
impl Value {
    fn truth(&self) -> Option<bool> {
        match self {
            Number(x) => Some(*x != 0),
            _ => None,
        }
    }
}
fn boolean(x: bool) -> Value {
    Number(i32::from(x))
}
pub(super) struct State<'a> {
    pub coverage: Option<&'a std::cell::RefCell<super::coverage::Monitor>>,
    pub tags: Values,
    pub heartbeat: &'a str,
    pub quality: bool,
    pub signal_quality: &'a BTreeMap<String, bool>,
    pub ip: Option<&'a str>,
    pub writable: &'a Bounds,
}
type Locals = BTreeMap<String, Value>;

#[derive(Debug)]
pub(super) enum Expr {
    Num(i32),
    Str(String),
    Name(String),
    Tag(String),
    Quality(String),
    Ip,
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
}
fn ident(name: &str) -> bool {
    name.starts_with(|c: char| c == '_' || c.is_alphabetic()) && name.chars().all(|c| c == '_' || c.is_alphanumeric())
}
fn close(t: &[&str]) -> Result<usize> {
    let mut depth = 0;
    for (i, s) in t.iter().enumerate() {
        match *s {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth == 0 {
                    return Ok(i);
                }
            }
            _ => {}
        }
    }
    Err("unbalanced parentheses")
}
fn expression(t: &[&str], depth: usize) -> Result<Expr> {
    if depth > 48 || t.is_empty() || t.len() > 1024 {
        return Err("expression outside simulation limits");
    }
    if t[0] == "(" && close(t)? == t.len() - 1 {
        return expression(&t[1..t.len() - 1], depth + 1);
    }
    let mut level = 0;
    let mut candidate = None;
    let mut i = 0;
    while i < t.len() {
        match t[i] {
            "(" => level += 1,
            ")" => level -= 1,
            _ => {}
        }
        if level == 0 && i > 0 {
            let (op, n, prec) = match &t[i..] {
                ["|", "|", ..] => ("||", 2, 1),
                ["&", "&", ..] => ("&&", 2, 2),
                ["=", "=", ..] => ("==", 2, 3),
                ["!", "=", ..] => ("!=", 2, 3),
                [">", "=", ..] => (">=", 2, 4),
                ["<", "=", ..] => ("<=", 2, 4),
                [">", ..] => (">", 1, 4),
                ["<", ..] => ("<", 1, 4),
                [op @ ("+" | "-"), ..] if !matches!(t[i - 1], "=" | ">" | "<" | "+" | "-" | "!" | "*" | "/" | "%") => (*op, 1, 5),
                [op @ ("*" | "/" | "%"), ..] => (*op, 1, 6),
                _ => {
                    i += 1;
                    continue;
                }
            };
            if candidate.is_none_or(|(_, _, _, prior)| prec <= prior) {
                candidate = Some((i, op, n, prec))
            }
            i += n;
        } else {
            i += 1
        }
    }
    let sub = |s: &[&str]| expression(s, depth + 1).map(Box::new);
    if let Some((i, op, n, _)) = candidate {
        return Ok(Expr::Binary(op.into(), sub(&t[..i])?, sub(&t[i + n..])?));
    }
    Ok(match t {
        ["true"] => Expr::Num(1),
        ["false"] => Expr::Num(0),
        [s] if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 && !s.contains('\\') => Expr::Str(s[1..s.len() - 1].into()),
        [s] if ident(s) => Expr::Name(s.to_string()),
        [s] => Expr::Num(s.parse().map_err(|_| "unsupported literal")?),
        [op @ ("-" | "!"), rest @ ..] => Expr::Unary(op.to_string(), sub(rest)?),
        ["Sys", ".", "getInfoString", "(", "IP_ADDRESS_1", ")"] => Expr::Ip,
        [n, ".", "length", "(", ")"] if ident(n) => Expr::Unary("length".into(), sub(&t[..1])?),
        [n, ".", "equals", "(", args @ .., ")"] if ident(n) => Expr::Binary("==".into(), sub(&t[..1])?, sub(args)?),
        [n, ".", "getIntValue", "(", ")"] if ident(n) => Expr::Tag(n.to_ascii_lowercase()),
        [n, ".", "isDataQualityGood", "(", ")"] if ident(n) => Expr::Quality(n.to_ascii_lowercase()),
        _ => return Err("unsupported expression or method"),
    })
}
impl Expr {
    pub(super) fn guard(s: &str) -> Result<Self> {
        if s.len() > 8192 {
            return Err("interlock too large");
        }
        let raw = crate::lint::comparison_tokens(s).ok_or("invalid interlock")?;
        expression(&java::normalize(&raw, true), 0)
    }
    pub(super) fn check(&self, state: &State) -> Option<bool> {
        self.eval(state, &Locals::new()).truth()
    }
    fn eval(&self, state: &State, locals: &Locals) -> Value {
        let value = self.eval_value(state, locals);
        if let Some(log) = state.coverage {
            log.borrow_mut().hit(self, value.truth());
        }
        value
    }
    fn eval_value(&self, state: &State, locals: &Locals) -> Value {
        let tag = |n: &str| state.tags.get(n).copied().map_or(Unknown, Number);
        match self {
            Self::Num(x) => Number(*x),
            Self::Str(s) => Text(s.clone()),
            Self::Name(n) => locals.get(n).cloned().unwrap_or_else(|| tag(&n.to_ascii_lowercase())),
            Self::Tag(n) => tag(n),
            Self::Quality(n) => {
                if n == state.heartbeat {
                    boolean(state.quality)
                } else {
                    state.signal_quality.get(n).copied().map_or(Unknown, boolean)
                }
            }
            Self::Ip => state.ip.map_or(Unknown, |s| Text(s.into())),
            Self::Unary(op, e) => match (op.as_str(), e.eval(state, locals)) {
                ("!", Number(x)) => boolean(x == 0),
                ("-", Number(x)) => Number(x.wrapping_neg()),
                ("length", Text(s)) => Number(s.encode_utf16().count() as i32),
                _ => Unknown,
            },
            Self::Binary(op, x, y) => {
                let a = x.eval(state, locals);
                match (op.as_str(), a.truth()) {
                    ("&&", Some(false)) => return Number(0),
                    ("||", Some(true)) => return Number(1),
                    _ => {}
                }
                let b = y.eval(state, locals);
                if op == "&&" && b.truth() == Some(false) {
                    return Number(0);
                }
                if op == "||" && b.truth() == Some(true) {
                    return Number(1);
                }
                if a == Unknown || b == Unknown {
                    return Unknown;
                }
                if op == "==" || op == "!=" {
                    return boolean((a == b) == (op == "=="));
                }
                let (Number(a), Number(b)) = (a, b) else { return Unknown };
                match op.as_str() {
                    "+" => Number(a.wrapping_add(b)),
                    "-" => Number(a.wrapping_sub(b)),
                    "*" => Number(a.wrapping_mul(b)),
                    "/" if b != 0 => Number(a.wrapping_div(b)),
                    "%" if b != 0 => Number(a.wrapping_rem(b)),
                    "<" => boolean(a < b),
                    ">" => boolean(a > b),
                    "<=" => boolean(a <= b),
                    ">=" => boolean(a >= b),
                    "&&" => boolean(a != 0 && b != 0),
                    "||" => boolean(a != 0 || b != 0),
                    _ => Unknown,
                }
            }
        }
    }
}
#[derive(Debug)]
enum Statement {
    Local(String, Expr, bool),
    Write(String, Expr),
    Branch(Expr, Vec<Statement>, Vec<Statement>),
}
fn branch(t: &[&str], i: &mut usize, depth: usize) -> Result<Vec<Statement>> {
    if depth > 24 {
        return Err("excessive branch depth");
    }

    *i += 1;
    if t.get(*i) != Some(&"(") {
        return Err("expected condition");
    }
    let end = *i + close(&t[*i..])?;
    let cond = expression(&t[*i + 1..end], 0)?;
    *i = end + 1;
    let yes = block(t, i, depth + 1)?;
    let no = if t.get(*i) == Some(&"else") {
        *i += 1;
        if t.get(*i) == Some(&"if") {
            branch(t, i, depth + 1)?
        } else {
            block(t, i, depth + 1)?
        }
    } else {
        vec![]
    };
    Ok(vec![Statement::Branch(cond, yes, no)])
}
fn block(t: &[&str], i: &mut usize, depth: usize) -> Result<Vec<Statement>> {
    if depth > 24 || t.get(*i) != Some(&"{") {
        return Err("expected bounded braced block");
    }
    *i += 1;
    let mut out = vec![];
    while *i < t.len() {
        match t[*i] {
            "}" => {
                *i += 1;
                return Ok(out);
            }
            "if" => out.extend(branch(t, i, depth)?),
            _ => {
                let n = t[*i..].iter().position(|s| *s == ";").ok_or("missing semicolon")?;
                let line = &t[*i..*i + n];
                *i += n + 1;
                out.push(match line {
                    ["int" | "String" | "boolean", name, "=", rhs @ ..] if ident(name) => {
                        Statement::Local(name.to_string(), expression(rhs, 0)?, true)
                    }
                    [name, "=", rhs @ ..] if ident(name) => Statement::Local(name.to_string(), expression(rhs, 0)?, false),
                    [name, ".", "write", "(", arg @ .., ")"] if ident(name) => {
                        Statement::Write(name.to_ascii_lowercase(), expression(arg, 0)?)
                    }
                    _ => return Err("unsupported statement, loop or call"),
                })
            }
        }
    }
    Err("unterminated block")
}
fn execute(body: &[Statement], state: &mut State, locals: &mut Locals) -> Result<()> {
    let mut declared = vec![];
    for stmt in body {
        match stmt {
            Statement::Local(name, e, declare) => {
                if *declare == locals.contains_key(name) {
                    return Err("ambiguous or missing local");
                }
                let v = e.eval(state, locals);
                locals.insert(name.clone(), v);
                if *declare {
                    declared.push(name)
                }
            }
            Statement::Write(n, e) => {
                let range = state.writable.get(n).ok_or("external or unsupported write")?;
                let Number(x) = e.eval(state, locals) else { return Err("unknown write value") };
                if !range.contains(&x) {
                    return Err("internal write outside storage bounds");
                }
                state.tags.insert(n.clone(), x);
            }
            Statement::Branch(e, y, n) => {
                let test = e.eval(state, locals).truth().ok_or("unknown branch condition")?;
                execute(if test { y } else { n }, state, locals)?;
            }
        }
    }
    for name in declared {
        locals.remove(name);
    }
    Ok(())
}
#[derive(Debug)]
pub(super) struct Program(Vec<Statement>);
impl Program {
    pub(super) fn parse(code: &str) -> Result<Self> {
        if code.len() > 32768 {
            return Err("script too large");
        }
        let raw = crate::lint::comparison_tokens(code).ok_or("invalid compiled tokens")?;
        let t = java::normalize(&raw, true);
        if t.len() > 4096 || !t.starts_with(&["end", ":", "{"]) {
            return Err("missing or oversized compiled body");
        }
        let mut i = 2;
        let b = block(&t, &mut i, 0)?;
        if i != t.len() {
            return Err("trailing code");
        }
        Ok(Self(b))
    }
    pub(super) fn branches<'a>(&'a self, out: &mut Vec<&'a Expr>) {
        fn collect<'a>(body: &'a [Statement], out: &mut Vec<&'a Expr>) {
            for st in body {
                if let Statement::Branch(expr, yes, no) = st {
                    out.push(expr);
                    collect(yes, out);
                    collect(no, out)
                }
            }
        }
        collect(&self.0, out);
    }
    pub(super) fn run(&self, s: &mut State) -> Result<()> {
        execute(&self.0, s, &mut Locals::new())
    }
}
