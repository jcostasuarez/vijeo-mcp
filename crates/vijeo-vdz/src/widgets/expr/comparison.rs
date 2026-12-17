//! Compare the structure of static expressions using the writer's precedence rules.
use super::{format_raw_ui, is_valid_var_path, tokenize_cond, Ast, Parser, Tok};
use std::collections::BTreeSet;

pub(crate) struct Formula {
    root: Ast,
    pub names: BTreeSet<String>,
    pub accesses: Vec<Access>,
}

pub(crate) struct Access {
    pub name: String,
    pub method: Option<&'static str>,
    pub index: Option<i64>,
}

fn literal_index(input: &[Tok], end: Tok) -> Option<(i64, &[Tok])> {
    let (sign, input) = match input {
        [Tok::Minus, rest @ ..] => (-1, rest),
        [Tok::Plus, rest @ ..] => (1, rest),
        _ => (1, input),
    };
    let [Tok::Num(n), close, rest @ ..] = input else { return None };
    if *close != end || n.contains('.') {
        return None;
    }
    Some((sign * number(n)?.parse::<i64>().ok()?, rest))
}

impl Formula {
    pub fn source(raw: &str) -> Option<Self> {
        Self::parse(&format_raw_ui(raw), false)
    }

    pub fn compiled(text: &str) -> Option<Self> {
        Self::parse(text, true)
    }

    fn parse(text: &str, compiled: bool) -> Option<Self> {
        // Serialized expressions are untrusted. Limit recursive descent and tree depth.
        if text.len() > 8192 || text.contains(['"', '\'']) {
            return None;
        }
        let input = tokenize_cond(text).ok()?;
        if input.len() > 512 {
            return None;
        }
        let mut names = BTreeSet::new();
        let mut accesses = Vec::new();
        let mut toks = Vec::new();
        let mut depth = 0usize;
        let mut rest = input.as_slice();
        while let Some((token, tail)) = rest.split_first() {
            rest = tail;
            match token {
                Tok::Ident(id) => {
                    let mut name = id.as_str();
                    let mut method = None;
                    let mut index = None;
                    if compiled {
                        name = name.strip_prefix("TagDB.")?;
                        if matches!(rest.first(), Some(Tok::LParen)) {
                            let (path, getter) = name.rsplit_once('.')?;
                            method = Some(match getter {
                                "getIntValue" => "getIntValue",
                                "getFloatValue" => "getFloatValue",
                                "getStringValue" => "getStringValue",
                                _ => return None,
                            });
                            let (value, after) = literal_index(&rest[1..], Tok::RParen)?;
                            index = Some(value);
                            name = path;
                            rest = after;
                        }
                    }
                    if method.is_none() && matches!(rest.first(), Some(Tok::LBracket)) {
                        let (value, after) = literal_index(&rest[1..], Tok::RBracket)?;
                        index = Some(value);
                        rest = after;
                    }
                    if !is_valid_var_path(name) {
                        return None;
                    }
                    let name = name.to_ascii_lowercase();
                    accesses.push(Access { name: name.clone(), method, index });
                    names.insert(name.clone());
                    toks.push(Tok::Ident(name));
                }
                Tok::LParen => {
                    depth += 1;
                    if depth > 16 {
                        return None;
                    }
                    toks.push(token.clone());
                }
                Tok::RParen => {
                    depth = depth.checked_sub(1)?;
                    toks.push(token.clone());
                }
                _ => toks.push(token.clone()),
            }
        }
        if depth != 0 || toks.len() > 128 {
            return None;
        }
        let mut parser = Parser { toks: &toks, p: 0 };
        let root = parser.parse_or().ok()?;
        (parser.p == toks.len()).then_some(Self { root, names, accesses })
    }

    pub fn difference(&self, compiled: &Self, condition: bool) -> Option<String> {
        compare(&self.root, &compiled.root, condition)
    }
}

fn ungroup(mut node: &Ast) -> &Ast {
    while let Ast::Paren(inner) = node {
        node = inner;
    }
    node
}

fn number(value: &str) -> Option<String> {
    if let Some(hex) = value.strip_prefix("0x").or_else(|| value.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok().map(|n| n.to_string());
    }
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    let fraction = fraction.trim_end_matches('0');
    let mut result = whole.parse::<u64>().ok()?.to_string();
    if !fraction.is_empty() {
        result.push('.');
        result.push_str(fraction);
    }
    Some(result)
}

fn label(node: &Ast) -> String {
    match node {
        Ast::Var(s) | Ast::Num(s) | Ast::Str(s) => s.clone(),
        Ast::Bool(b) => b.to_string(),
        Ast::Unary { op, .. } | Ast::Binary { op, .. } => op.to_string(),
        Ast::Paren(inner) => label(inner),
    }
}

fn compare(raw: &Ast, compiled: &Ast, boolean: bool) -> Option<String> {
    let (a, b) = (ungroup(raw), ungroup(compiled));
    match (a, b) {
        // The writer expands a boolean read to (TagDB.X.getIntValue(0) != 0).
        (Ast::Var(_), Ast::Binary { op: "!=", lhs, rhs }) if boolean && matches!(ungroup(rhs), Ast::Num(n) if n == "0") => {
            compare(a, lhs, false)
        }
        (Ast::Var(x), Ast::Var(y)) if x == y => None,
        (Ast::Num(x), Ast::Num(y)) if x == y || number(x)? == number(y)? => None,
        (Ast::Bool(x), Ast::Bool(y)) if x == y => None,
        (Ast::Unary { op, rhs }, Ast::Unary { op: other, rhs: right }) if op == other => compare(rhs, right, *op == "!"),
        (Ast::Binary { op, lhs, rhs }, Ast::Binary { op: other, lhs: left, rhs: right }) if op == other => {
            let boolean = matches!(*op, "&&" | "||");
            compare(lhs, left, boolean).or_else(|| compare(rhs, right, boolean))
        }
        _ => Some(format!("expected '{}', found '{}'", label(a), label(b))),
    }
}
