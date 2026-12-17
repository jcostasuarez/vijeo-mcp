//! Numeric diagnostics for statically known HMI values. No script execution.
use super::{
    catalog::Severity::{self, Error, Warning},
    expr::ExprType as Ty,
    writes,
};
use crate::tagdb::{self, TagDb, Var};
type Report<'a> = dyn FnMut(Severity, u32, String) + 'a;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Target {
    pub ty: Ty,
    pub kind: &'static str,
    pub range: Option<(f64, f64)>,
    pub external: bool,
}
impl From<Ty> for Target {
    fn from(ty: Ty) -> Self {
        Self { ty, kind: if ty == Ty::Real { "REAL" } else { "" }, range: None, external: false }
    }
}
impl Target {
    pub fn integer(kind: &'static str) -> Self {
        Self { kind, ..Ty::Int.into() }
    }
}

pub(super) fn initial(db: &TagDb, var: &Var, emit: &mut Report) {
    let Some(mut dest) = writes::resolver(db)(&var.name) else { return };
    if let Some(n) = db.initial_number(var, dest.kind) {
        // InputRange restricts HMI writes, not initialization.
        dest.range = None;
        validate(&format!("{} (initial value)", var.name), dest, n, false, emit);
    }
}

fn validate(name: &str, dest: Target, n: f64, rounded: bool, emit: &mut Report) -> bool {
    let kind = dest.kind;
    let bounds = match kind {
        "REAL" => (-(f32::MAX as f64), f32::MAX as f64),
        _ => match tagdb::int_bounds_f64(kind) {
            Some(pair) => pair,
            None => return false,
        },
    };
    let (lo, hi) = bounds;
    if !n.is_finite() || n < lo || n > hi {
        emit(Error, 99050, format!("Value {n} for '{name}' exceeds {kind} range {lo}..{hi}."));
        return true;
    }
    if let Some((min, max)) = dest.range {
        // A REAL input and its endpoints may have different double spellings
        // but project onto the same f32. Avoid rejecting that boundary.
        let outside = if dest.ty == Ty::Real { (n as f32) < min as f32 || (n as f32) > max as f32 } else { n < min || n > max };
        if min <= max && outside {
            emit(Error, 99051, format!("Value {n} for '{name}' is outside the enabled input range {min}..{max}."));
            return true;
        }
    }
    if dest.ty == Ty::Real {
        let stored = n as f32;
        if n != 0.0 && n.abs() < f32::MIN_POSITIVE as f64 {
            emit(Warning, 99052, format!("REAL underflow risk for '{name}': {n:e} is below the normal range."));
        } else if rounded {
            emit(
                Warning,
                99052,
                format!("Integer division discards a remainder before writing REAL '{name}'. Use a floating-point operand."),
            );
        } else if stored as f64 != n && (n.fract() == 0.0 || (stored.to_string().parse::<f64>().unwrap_or(n) - n).abs() > n.abs() * 1e-14) {
            // Ignore ordinary binary representation noise for e.g. 0.1.
            emit(Warning, 99052, format!("Precision loss writing '{name}': {n} rounds to {} in REAL.", stored as f64));
        }
    } else if n.fract() != 0.0 {
        emit(Warning, 99052, format!("'{name}' ({kind}) cannot store the fractional part of {n}."));
        return true;
    }
    false
}

// A bounded constant parser. Unsupported calls, variable reads and casts are
// deliberately left to the type checker. Only Java has truncating int division.
#[derive(Clone, Copy)]
struct Number {
    n: f64,
    int: bool,
    loss: bool,
    overflow: bool,
}
struct Parser<'a> {
    rest: &'a [&'a str],
    java: bool,
}
impl Parser<'_> {
    fn atom(&mut self, depth: u8) -> Option<Number> {
        if depth == 0 {
            return None;
        }
        let (&s, tail) = self.rest.split_first()?;
        self.rest = tail;
        match s {
            "(" => {
                let result = self.sum(0, depth - 1)?;
                self.rest = self.rest.strip_prefix(&[")"])?;
                Some(result)
            }
            "-" | "+" => {
                let mut a = self.atom(depth - 1)?;
                if s == "-" {
                    a.n = -a.n
                }
                Some(a)
            }
            _ => {
                if !s.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
                    return None;
                }
                let (n, int) = if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                    let bits = u32::from_str_radix(hex, 16).ok()?;
                    (if self.java { bits as i32 as f64 } else { bits as f64 }, true)
                } else if self.java && s.starts_with('0') && s.len() > 1 && s.bytes().all(|c| c.is_ascii_digit()) {
                    (u32::from_str_radix(s, 8).ok()? as i32 as f64, true)
                } else {
                    let raw = s.strip_suffix(['f', 'F', 'D', 'd']).unwrap_or(s);
                    (raw.parse::<f64>().ok()?, raw == s && !s.contains(['.', 'e', 'E']))
                };
                Some(Number { n, int, loss: false, overflow: false })
            }
        }
    }
    fn sum(&mut self, minimum: u8, depth: u8) -> Option<Number> {
        let mut a = self.atom(depth)?;
        while let Some((&op, tail)) = self.rest.split_first() {
            let precedence = match op {
                "+" | "-" => 1,
                "*" | "/" | "%" => 2,
                _ => break,
            };
            if precedence < minimum {
                break;
            }
            self.rest = tail;
            let b = self.sum(precedence + 1, depth - 1)?;
            if matches!(op, "/" | "%") && b.n == 0.0 {
                return None;
            }
            a.int &= b.int;
            a.loss |= b.loss;
            a.n = match op {
                "+" => a.n + b.n,
                "-" => a.n - b.n,
                "*" => a.n * b.n,
                "%" => a.n % b.n,
                _ if self.java && a.int => {
                    a.loss |= a.n % b.n != 0.0;
                    (a.n / b.n).trunc()
                }
                _ => a.n / b.n,
            };
            a.overflow |= b.overflow || self.java && a.int && !(i32::MIN as f64..=i32::MAX as f64).contains(&a.n);
        }
        Some(a)
    }
}

fn constant(t: &[&str], java: bool) -> Option<Number> {
    if t.len() > 256 {
        return None;
    }
    let mut p = Parser { rest: t, java };
    let result = p.sum(0, 32)?;
    p.rest.is_empty().then_some(result)
}

pub(super) fn integer_constant(t: &[&str]) -> Option<i32> {
    let v = constant(t, true)?;
    (v.int && !v.overflow && (i32::MIN as f64..=i32::MAX as f64).contains(&v.n)).then_some(v.n as i32)
}

pub(super) fn java(name: &str, dest: Target, t: &[&str], emit: &mut Report) -> bool {
    if !matches!(dest.ty, Ty::Real | Ty::Int) {
        return false;
    }
    let Some(v) = constant(t, true) else { return false };
    if v.overflow {
        emit(Error, 99053, format!("32-bit integer arithmetic overflows before writing '{name}'."));
        return true;
    }
    validate(name, dest, v.n, v.loss, emit)
}
pub(super) fn native(name: &str, dest: Target, src: &str, emit: &mut Report) -> bool {
    if src.len() > 4096 || !src.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '(' | '.')) {
        return false;
    }
    let Some(raw) = crate::lint::comparison_tokens(src) else { return false };
    let t: Vec<_> = raw.iter().map(String::as_str).collect();
    constant(&t, false).is_some_and(|v| validate(name, dest, v.n, false, emit))
}
pub(super) fn bit(name: &str, dest: Target, t: &[&str], emit: &mut Report) {
    let width = match dest.kind {
        "INT" | "UINT" => 16,
        "DINT" | "UDINT" | "Integer" => 32,
        _ => return,
    };
    if let Some(v) = constant(t, true) {
        if v.int && (v.n < 0.0 || v.n >= width as f64) {
            emit(Error, 99050, format!("Invalid bit {} for '{name}' ({}). Expected 0..{}.", v.n, dest.kind, width - 1));
        }
    }
}

pub(super) fn divisors(raw: &[String], java: bool, emit: &mut impl FnMut(usize, Severity, u32, String)) {
    for (i, op) in raw.iter().enumerate() {
        if !matches!(op.as_str(), "/" | "%") {
            continue;
        }
        let t: Vec<_> = raw[i + 1..].iter().take(256).map(String::as_str).collect();
        let mut p = Parser { rest: &t, java };
        if let Some(v) = p.atom(32) {
            if v.n == 0.0 && !v.overflow && !p.rest.starts_with(&["."]) {
                emit(i, Error, 99054, format!("Constant zero divisor after '{op}'."));
            }
        }
    }
}
pub(super) fn expression(raw: &str, emit: &mut Report) {
    if let Some(t) = crate::lint::comparison_tokens(raw) {
        divisors(&t, false, &mut |_, s, c, m| emit(s, c, m))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::{action::Op, expr::Expr};

    fn findings(src: &str) -> Vec<(Severity, u32)> {
        let mut out = Vec::new();
        writes::script(src, false, &|name| writes::scalar(name), &mut |_, _, s, c, _| {
            if c <= 99054 {
                out.push((s, c))
            }
        });
        out
    }

    #[test]
    fn widths_and_signed_boundaries() {
        for (kind, lo, hi) in [
            ("INT", -32768i64, 32767i64),
            ("UINT", 0, 65535),
            ("DINT", -2147483648, 2147483647),
            ("Integer", -2147483648, 2147483647),
            ("UDINT", 0, 4294967295),
        ] {
            for v in [lo, hi, lo - 1, hi + 1] {
                let src = format!("{kind}.write({v});");
                let got = findings(&src);
                if (lo..=hi).contains(&v) {
                    assert!(got.is_empty(), "{src}: {got:?}")
                } else {
                    assert_eq!(got, [(Error, 99050)], "{src}")
                }
            }
        }
        assert_eq!(findings("UINT.write(-1); UINT.add(-1); INT.XW(16,true); DINT.XW(31,false); DINT.XW(-1,true);"), [(Error, 99050); 3]);
    }

    #[test]
    fn arithmetic_and_precision() {
        assert!(findings("INT.write(1+2*16000); INT.write(-32768); REAL.write(16777218); REAL.write(0.1);").is_empty());
        assert_eq!(findings("INT.write((1+2)*16000); REAL.write(1e40);"), [(Error, 99050); 2]);
        assert_eq!(findings("REAL.write(16777217); REAL.write(3/2); INT.write(-4.75); REAL.write(1e-42);"), [(Warning, 99052); 4]);
        assert_eq!(findings("DINT.write(2147483647+1-1); REAL.write(-2147483648 / -1);"), [(Error, 99053); 2]);
        assert!(findings("INT.write(f(65536)); INT.write(value * 32768); REAL.write(3.0/2);").is_empty());
    }

    #[test]
    fn zero_divisor_in_java_and_expression() {
        assert_eq!(findings(r#"int k = 5 / (3-3); int m = x % -0; REAL.write(x / (1/2));"#), [(Error, 99054); 3]);
        assert!(findings(
            r#"// 3 / 0
            String s = "a%0"; int n=5/(2+1); INT.write(3/variable);"#
        )
        .is_empty());
        let mut codes = Vec::new();
        expression("Level / (2-2)", &mut |_, c, _| codes.push(c));
        expression("Level / (1/2)", &mut |_, c, _| codes.push(c));
        assert_eq!(codes, [99054]);
    }

    #[test]
    fn real_input_boundaries_and_decimal_precision() {
        let mut dest = writes::scalar("REAL").unwrap();
        dest.range = Some((0.0, 0.3));
        let mut codes = vec![];
        for v in [0.1 + 0.2, 0.123456789, 0.4] {
            validate("Level", dest, v, false, &mut |_, c, _| codes.push(c));
        }
        assert_eq!(codes, [99052, 99051]);
    }

    #[test]
    fn native_assignments_and_deltas() {
        let mut codes = vec![];
        let dest = Expr::word_dest("UINT");
        let value = Expr::constant("-1", "TagDB.UINT");
        for op in [Op::WordSet { dest: dest.clone(), value: value.clone() }, Op::WordAdd { dest, value }] {
            writes::operation(&op, &writes::scalar, &mut |_, c, _| codes.push(c));
        }
        assert_eq!(codes, [99050]);
    }
}
