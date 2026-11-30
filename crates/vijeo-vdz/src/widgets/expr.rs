//! CExpression (PFUtility.dll, `CExpression::Save`): variable reference or expression
//! as serialized by Vijeo-Designer 6.3 inside objects (clipboard and `.vdz`).
//!
//! Grammar (all little-endian):
//! ```text
//! u32   0x3F3                      version / magic
//! BSTR  raw                        source text: {F,2:2.<id>,Folder}.{T,2:2.<id>,Var}, with $..$ if placeholder
//! BSTR  compiled                   compiled expression (TagDB.X..., or the constant)
//! BSTR  compiled2                  same as compiled; for constants, the context expression
//! u16   kind                       0 across the entire corpus
//! u32   l24, l28, l2c              type attributes (see `Use`)
//! 7×BSTR lists                     '\n'-separated lists: names, TagDB.names, "", TagDB.names, "", "", ""
//! u32   l30                        result data type
//! u8    flags                      6 by default; high bits (0x10..0x80) vary across the corpus
//! u32   n + n×(BSTR, BSTR)         placeholders (name, value)
//! ```
//! Vijeo re-links by name on paste, so ids in `raw` can be set to 0.

use std::collections::BTreeMap;

use super::bin::{Reader, Writer, R};
use super::display::{DataDisplay, Opt};
use super::nativelist::NativeList;
use crate::objects::Node;

pub const EXPR_MAGIC: u32 = 0x3F3;

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub raw: String,
    pub compiled: String,
    pub compiled2: String,
    pub kind: u16,
    pub l24: u32,
    pub l28: u32,
    pub l2c: u32,
    pub lists: [String; 7],
    pub l30: u32,
    pub flags: u8,
    pub placeholders: Vec<(String, String)>,
}

/// Usage of a reference, with the (l24, l28, l2c, l30) attributes observed in the corpus.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Use {
    /// Boolean condition (lamp, enable, visibility): `(TagDB.X.getIntValue(0) != 0)`.
    Cond,
    /// Bit operation destination: `TagDB.X`.
    BitDest,
    /// Word operation destination: `TagDB.X`.
    WordDest,
    /// Integer value: `(TagDB.X.getIntValue(0))`.
    IntValue,
    /// Floating-point value: `(TagDB.X.getFloatValue(0))`.
    FloatValue,
}

impl Use {
    pub fn attrs(self) -> (u32, u32, u32, u32) {
        match self {
            Use::Cond => (0x20, 8, 2, 0x20),
            Use::BitDest => (2, 2, 2, 2),
            Use::WordDest => (0x40c, 2, 2, 4),
            Use::IntValue => (0x40, 0x1005, 2, 0x40),
            Use::FloatValue => (0x80, 0x1005, 2, 0x80),
        }
    }
}

/// `Folder.Sub.Var` → `{F,2:2.0,Folder}.{F,2:2.0,Sub}.{T,2:2.0,Var}` (ids set to 0: Vijeo fixes them on paste).
pub fn raw_ref(path: &str) -> String {
    let parts: Vec<&str> = path.split('.').collect();
    let n = parts.len();
    parts
        .iter()
        .enumerate()
        .map(|(i, p)| format!("{{{},2:2.0,{p}}}", if i + 1 == n { "T" } else { "F" }))
        .collect::<Vec<_>>()
        .join(".")
}

impl Expr {
    pub fn parse(r: &mut Reader) -> R<Expr> {
        r.expect_u32(EXPR_MAGIC, "CExpression")?;
        let raw = r.bstr()?;
        let compiled = r.bstr()?;
        let compiled2 = r.bstr()?;
        let kind = r.u16()?;
        let (l24, l28, l2c) = (r.u32()?, r.u32()?, r.u32()?);
        let mut lists: [String; 7] = Default::default();
        for s in lists.iter_mut() {
            *s = r.bstr()?;
        }
        let l30 = r.u32()?;
        let flags = r.u8()?;
        let at = r.p;
        let n = r.u32()?;
        if n > 1024 {
            return Err(format!("CExpression: {n} placeholders at {at:#x}"));
        }
        let mut placeholders = Vec::with_capacity(n as usize);
        for _ in 0..n {
            placeholders.push((r.bstr()?, r.bstr()?));
        }
        Ok(Expr { raw, compiled, compiled2, kind, l24, l28, l2c, lists, l30, flags, placeholders })
    }

    pub fn write(&self, w: &mut Writer) {
        w.u32(EXPR_MAGIC);
        w.bstr(&self.raw);
        w.bstr(&self.compiled);
        w.bstr(&self.compiled2);
        w.u16(self.kind);
        w.u32(self.l24);
        w.u32(self.l28);
        w.u32(self.l2c);
        for s in &self.lists {
            w.bstr(s);
        }
        w.u32(self.l30);
        w.u8(self.flags);
        w.u32(self.placeholders.len() as u32);
        for (k, v) in &self.placeholders {
            w.bstr(k);
            w.bstr(v);
        }
    }

    /// Reference to variable `path` (`Folder.Var`) for the given usage.
    pub fn var(path: &str, u: Use) -> Expr {
        let tag = format!("TagDB.{path}");
        let c = match u {
            Use::Cond => format!("({tag}.getIntValue(0) != 0)"),
            Use::BitDest | Use::WordDest => tag.clone(),
            Use::IntValue => format!("({tag}.getIntValue(0))"),
            Use::FloatValue => format!("({tag}.getFloatValue(0))"),
        };
        let (l24, l28, l2c, l30) = u.attrs();
        Expr {
            raw: raw_ref(path),
            compiled: c.clone(),
            compiled2: c,
            kind: 0,
            l24,
            l28,
            l2c,
            lists: [format!("{path}\n"), format!("{tag}\n"), String::new(), format!("{tag}\n"), String::new(), String::new(), String::new()],
            l30,
            flags: 6,
            placeholders: Vec::new(),
        }
    }
    pub fn cond(path: &str) -> Expr {
        Expr::var(path, Use::Cond)
    }
    pub fn bit_dest(path: &str) -> Expr {
        Expr::var(path, Use::BitDest)
    }
    pub fn word_dest(path: &str) -> Expr {
        Expr::var(path, Use::WordDest)
    }
    pub fn int_value(path: &str) -> Expr {
        Expr::var(path, Use::IntValue)
    }
    pub fn float_value(path: &str) -> Expr {
        Expr::var(path, Use::FloatValue)
    }
    /// Numeric constant (`"1000"`); `context` is the accompanying compiled expression
    /// (e.g., the operation destination) and goes into the third string. Attributes (0x40, 5, 1, 0x40).
    pub fn constant(value: &str, context: &str) -> Expr {
        Expr {
            raw: value.to_string(),
            compiled: value.to_string(),
            compiled2: context.to_string(),
            kind: 0,
            l24: 0x40,
            l28: 5,
            l2c: 1,
            lists: Default::default(),
            l30: 0x40,
            flags: 6,
            placeholders: Vec::new(),
        }
    }

    /// Parses and compiles a boolean/comparison condition expression such as
    /// `"HMI_Local_SET == 3"`, `"!Folder.xErr"`, or `"(A && B == 0) || C"`.
    ///
    /// For a single bare variable (`"Folder.Var"`), produces `l2c = 2` (identical to [`Expr::cond`]);
    /// for composite expressions (negations, comparisons, boolean operators), produces `l2c = 8`
    /// matching Vijeo-Designer 6.3 (`l24 = 0x20, l28 = 8, l30 = 0x20, kind = 0, flags = 6`).
    pub fn parse_cond(input: &str) -> R<Expr> {
        Self::parse_cond_with(input, |_| false)
    }

    /// Like [`Expr::parse_cond`], accepting `is_float_var` so REAL variables inside comparisons
    /// compile with `.getFloatValue(0)` instead of `.getIntValue(0)`.
    pub fn parse_cond_with(input: &str, is_float_var: impl Fn(&str) -> bool) -> R<Expr> {
        let c = compile_cond_parts_with(input, is_float_var)?;
        let used: String = c.vars.iter().map(|v| format!("{v}\n")).collect();
        let dep: String = c.vars.iter().map(|v| format!("TagDB.{v}\n")).collect();
        Ok(Expr {
            raw: c.raw,
            compiled: c.compiled.clone(),
            compiled2: c.compiled,
            kind: 0,
            l24: 0x20,
            l28: 8,
            l2c: if c.is_single_var { 2 } else { 8 },
            lists: [used, dep.clone(), String::new(), dep, String::new(), String::new(), String::new()],
            l30: 0x20,
            flags: 6,
            placeholders: Vec::new(),
        })
    }

    /// Human-readable UI form of this expression (strips `{F,2:1.id,Folder}.{T,2:1.id,Var}`
    /// wrappers from `raw`, matching Vijeo's `CExpression::Get_UIString`).
    pub fn ui_string(&self) -> String {
        format_raw_ui(&self.raw)
    }

    /// Distinct variables referenced by this expression (`Folder.Var`), reading `lists[0]` when
    /// populated and falling back to `{F,...}.{T,...}` chains in `raw` (handles uncompiled expressions).
    pub fn referenced_vars(&self) -> Vec<String> {
        let mut out = Vec::new();
        for line in self.lists[0].lines() {
            let v = line.trim();
            if !v.is_empty() && !out.iter().any(|x| x == v) {
                out.push(v.to_owned());
            }
        }
        if out.is_empty() {
            for v in extract_raw_vars(&self.raw) {
                if !out.contains(&v) {
                    out.push(v);
                }
            }
        }
        out
    }

    /// Replaces `old` with `new` in the human-readable UI form of this expression and recompiles
    /// condition expressions so `raw`, `compiled`, `compiled2`, and `lists` stay consistent.
    ///
    /// Returns `Ok(true)` if the expression changed, `Ok(false)` if `old` did not appear.
    pub fn replace_expr(&mut self, old: &str, new: &str) -> R<bool> {
        if old.is_empty() || self.raw.is_empty() {
            return Ok(false);
        }
        let ui = self.ui_string();
        if !ui.contains(old) {
            return Ok(false);
        }
        let new_ui = ui.replace(old, new);
        if self.l28 == 8 && self.placeholders.is_empty() {
            let mut rebuilt = Expr::parse_cond(&new_ui)?;
            rebuilt.flags = self.flags;
            *self = rebuilt;
            return Ok(true);
        }
        // Non-condition or placeholder expression: update string fields directly while keeping raw links valid.
        let replaced_raw = replace_in_raw_links(&self.raw, old, new);
        self.raw = replaced_raw;
        self.compiled = self.compiled.replace(old, new);
        self.compiled2 = self.compiled2.replace(old, new);
        for l in &mut self.lists {
            *l = l.replace(old, new);
        }
        Ok(true)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Human-readable UI formatting & condition expression compiler (shared with `anim.rs`)
// ---------------------------------------------------------------------------------------------------------------

/// Converts a Vijeo `raw` expression string (e.g. `"{T,2:1.4364,HMI_Local_SET} == 3"`) into its
/// human-readable UI form (`"HMI_Local_SET == 3"`).
pub fn format_raw_ui(raw: &str) -> String {
    if raw.is_empty() || (!raw.contains("{F,") && !raw.contains("{T,")) {
        return raw.to_owned();
    }
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' && i + 5 < bytes.len() && (bytes[i + 1] == b'F' || bytes[i + 1] == b'T') && bytes[i + 2] == b',' {
            if let Some(rel_end) = raw[i..].find('}') {
                let token = &raw[i + 1..i + rel_end];
                if let Some((_, name)) = token.rsplit_once(',') {
                    out.push_str(name);
                    i += rel_end + 1;
                    continue;
                }
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Extracts all `{F,...}.{T,...}` variable paths from a `raw` expression string.
pub fn extract_raw_vars(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' && i + 5 < bytes.len() && (bytes[i + 1] == b'F' || bytes[i + 1] == b'T') && bytes[i + 2] == b',' {
            let mut names = Vec::new();
            let mut pos = i;
            let mut ok = true;
            loop {
                if pos >= bytes.len() || bytes[pos] != b'{' {
                    ok = false;
                    break;
                }
                let Some(rel_end) = raw[pos..].find('}') else {
                    ok = false;
                    break;
                };
                let token = &raw[pos + 1..pos + rel_end];
                let Some((_, name)) = token.rsplit_once(',') else {
                    ok = false;
                    break;
                };
                names.push(name);
                pos += rel_end + 1;
                if pos < bytes.len() && bytes[pos] == b'.' && pos + 1 < bytes.len() && bytes[pos + 1] == b'{' {
                    pos += 1;
                } else {
                    break;
                }
            }
            if ok && !names.is_empty() {
                let path = names.join(".");
                if !out.contains(&path) {
                    out.push(path);
                }
                i = pos;
                continue;
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }
    out
}

/// Replaces `old` with `new` inside a `raw` string, matching either literally or across the UI form
/// of `{F,...}.{T,...}` chains.
fn replace_in_raw_links(raw: &str, old: &str, new: &str) -> String {
    if raw.contains(old) {
        return raw.replace(old, new);
    }
    let ui = format_raw_ui(raw);
    if !ui.contains(old) {
        return raw.to_owned();
    }
    // Rebuild simple chain if the entire raw is a single variable chain.
    let replaced = ui.replace(old, new);
    if !replaced.contains(char::is_whitespace) && is_valid_var_path(&replaced) {
        raw_ref(&replaced)
    } else {
        replaced
    }
}

fn is_valid_var_path(s: &str) -> bool {
    !s.is_empty()
        && s.split('.').all(|seg| {
            let mut chars = seg.chars();
            let Some(first) = chars.next() else { return false };
            (first.is_ascii_alphabetic() || first == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// Compiled components of a Vijeo condition expression (shared by `expr::Expr` and `anim::Expr`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledCond {
    /// Raw expression with `{F,2:2.0,...}.{T,2:2.0,...}` links (OIDs = 0 until resolved against `TagDb`).
    pub raw: String,
    /// Compiled Java expression (e.g. `"(TagDB.HMI_Local_SET.getIntValue(0)) ==3"`).
    pub compiled: String,
    /// Distinct referenced variables in first-seen order (`Folder.Var`).
    pub vars: Vec<String>,
    /// `true` when the expression is a single bare variable (`l2c = 2`), `false` for composite (`l2c = 8`).
    pub is_single_var: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    LParen,
    RParen,
    Bang,
    Tilde,
    OrOr,
    AndAnd,
    EqEq,
    NotEq,
    LtEq,
    GtEq,
    Lt,
    Gt,
    Pipe,
    Caret,
    Amp,
    Shl,
    Shr,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Num(String),
    Bool(bool),
    Str(String),
    Ident(String),
}

fn tokenize_cond(src: &str) -> R<Vec<Tok>> {
    let b = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Two-character operators first.
        if i + 1 < b.len() {
            let two = match (c, b[i + 1]) {
                (b'|', b'|') => Some(Tok::OrOr),
                (b'&', b'&') => Some(Tok::AndAnd),
                (b'=', b'=') => Some(Tok::EqEq),
                (b'!', b'=') => Some(Tok::NotEq),
                (b'<', b'=') => Some(Tok::LtEq),
                (b'>', b'=') => Some(Tok::GtEq),
                (b'<', b'<') => Some(Tok::Shl),
                (b'>', b'>') => Some(Tok::Shr),
                _ => None,
            };
            if let Some(t) = two {
                out.push(t);
                i += 2;
                continue;
            }
        }
        let one = match c {
            b'(' => Some(Tok::LParen),
            b')' => Some(Tok::RParen),
            b'!' => Some(Tok::Bang),
            b'~' => Some(Tok::Tilde),
            b'<' => Some(Tok::Lt),
            b'>' => Some(Tok::Gt),
            b'|' => Some(Tok::Pipe),
            b'^' => Some(Tok::Caret),
            b'&' => Some(Tok::Amp),
            b'+' => Some(Tok::Plus),
            b'-' => Some(Tok::Minus),
            b'*' => Some(Tok::Star),
            b'/' => Some(Tok::Slash),
            b'%' => Some(Tok::Percent),
            _ => None,
        };
        if let Some(t) = one {
            out.push(t);
            i += 1;
            continue;
        }
        if c == b'"' {
            let start = i;
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if i >= b.len() {
                return Err("unterminated string literal in expression".into());
            }
            i += 1;
            out.push(Tok::Str(src[start..i].to_owned()));
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            if c == b'0' && i + 1 < b.len() && matches!(b[i + 1], b'x' | b'X') {
                i += 2;
                let hex_start = i;
                while i < b.len() && b[i].is_ascii_hexdigit() {
                    i += 1;
                }
                if i == hex_start {
                    return Err(format!("invalid hex literal in expression '{src}'"));
                }
            } else {
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                if i < b.len() && b[i] == b'.' && i + 1 < b.len() && b[i + 1].is_ascii_digit() {
                    i += 1;
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            out.push(Tok::Num(src[start..i].to_owned()));
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.') {
                i += 1;
            }
            let ident = &src[start..i];
            match ident {
                "true" => out.push(Tok::Bool(true)),
                "false" => out.push(Tok::Bool(false)),
                _ => {
                    if !is_valid_var_path(ident) {
                        return Err(format!("invalid variable name '{ident}' in expression '{src}'"));
                    }
                    out.push(Tok::Ident(ident.to_owned()));
                }
            }
            continue;
        }
        let bad = src[i..].chars().next().unwrap();
        return Err(format!("unexpected character '{bad}' in expression '{src}'"));
    }
    Ok(out)
}

#[derive(Debug, Clone)]
enum Ast {
    Var(String),
    Num(String),
    Bool(bool),
    Str(String),
    Paren(Box<Ast>),
    Unary { op: &'static str, rhs: Box<Ast> },
    Binary { op: &'static str, lhs: Box<Ast>, rhs: Box<Ast> },
}

struct Parser<'a> {
    toks: &'a [Tok],
    p: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a Tok> {
        self.toks.get(self.p)
    }

    fn next(&mut self) -> Option<&'a Tok> {
        let t = self.toks.get(self.p);
        if t.is_some() {
            self.p += 1;
        }
        t
    }

    fn parse_or(&mut self) -> R<Ast> {
        let mut lhs = self.parse_and()?;
        while self.peek() == Some(&Tok::OrOr) {
            self.next();
            let rhs = self.parse_and()?;
            lhs = Ast::Binary { op: "||", lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> R<Ast> {
        let mut lhs = self.parse_cmp()?;
        while self.peek() == Some(&Tok::AndAnd) {
            self.next();
            let rhs = self.parse_cmp()?;
            lhs = Ast::Binary { op: "&&", lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        Ok(lhs)
    }

    fn parse_cmp(&mut self) -> R<Ast> {
        let mut lhs = self.parse_bitor()?;
        loop {
            let op = match self.peek() {
                Some(Tok::EqEq) => "==",
                Some(Tok::NotEq) => "!=",
                Some(Tok::LtEq) => "<=",
                Some(Tok::GtEq) => ">=",
                Some(Tok::Lt) => "<",
                Some(Tok::Gt) => ">",
                _ => break,
            };
            self.next();
            let rhs = self.parse_bitor()?;
            lhs = Ast::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        Ok(lhs)
    }

    fn parse_bitor(&mut self) -> R<Ast> {
        let mut lhs = self.parse_bitxor()?;
        while self.peek() == Some(&Tok::Pipe) {
            self.next();
            let rhs = self.parse_bitxor()?;
            lhs = Ast::Binary { op: "|", lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        Ok(lhs)
    }

    fn parse_bitxor(&mut self) -> R<Ast> {
        let mut lhs = self.parse_bitand()?;
        while self.peek() == Some(&Tok::Caret) {
            self.next();
            let rhs = self.parse_bitand()?;
            lhs = Ast::Binary { op: "^", lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        Ok(lhs)
    }

    fn parse_bitand(&mut self) -> R<Ast> {
        let mut lhs = self.parse_shift()?;
        while self.peek() == Some(&Tok::Amp) {
            self.next();
            let rhs = self.parse_shift()?;
            lhs = Ast::Binary { op: "&", lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        Ok(lhs)
    }

    fn parse_shift(&mut self) -> R<Ast> {
        let mut lhs = self.parse_add()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Shl) => "<<",
                Some(Tok::Shr) => ">>",
                _ => break,
            };
            self.next();
            let rhs = self.parse_add()?;
            lhs = Ast::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        Ok(lhs)
    }

    fn parse_add(&mut self) -> R<Ast> {
        let mut lhs = self.parse_mul()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Plus) => "+",
                Some(Tok::Minus) => "-",
                _ => break,
            };
            self.next();
            let rhs = self.parse_mul()?;
            lhs = Ast::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self) -> R<Ast> {
        let mut lhs = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Star) => "*",
                Some(Tok::Slash) => "/",
                Some(Tok::Percent) => "%",
                _ => break,
            };
            self.next();
            let rhs = self.parse_unary()?;
            lhs = Ast::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> R<Ast> {
        let op = match self.peek() {
            Some(Tok::Bang) => "!",
            Some(Tok::Minus) => "-",
            Some(Tok::Plus) => "+",
            Some(Tok::Tilde) => "~",
            _ => return self.parse_primary(),
        };
        self.next();
        let rhs = self.parse_unary()?;
        Ok(Ast::Unary { op, rhs: Box::new(rhs) })
    }

    fn parse_primary(&mut self) -> R<Ast> {
        match self.next() {
            Some(Tok::Ident(name)) => Ok(Ast::Var(name.clone())),
            Some(Tok::Num(n)) => Ok(Ast::Num(n.clone())),
            Some(Tok::Bool(b)) => Ok(Ast::Bool(*b)),
            Some(Tok::Str(s)) => Ok(Ast::Str(s.clone())),
            Some(Tok::LParen) => {
                let inner = self.parse_or()?;
                if self.next() != Some(&Tok::RParen) {
                    return Err("missing closing ')' in expression".into());
                }
                Ok(Ast::Paren(Box::new(inner)))
            }
            Some(other) => Err(format!("unexpected token {other:?} in expression")),
            None => Err("unexpected end of expression".into()),
        }
    }
}

fn emit_ast(ast: &Ast, bool_ctx: bool, is_float: &dyn Fn(&str) -> bool, raw: &mut String, compiled: &mut String, vars: &mut Vec<String>) {
    match ast {
        Ast::Var(name) => {
            if !vars.contains(name) {
                vars.push(name.clone());
            }
            raw.push_str(&raw_ref(name));
            if bool_ctx {
                compiled.push_str(&format!("(TagDB.{name}.getIntValue(0) != 0)"));
            } else if is_float(name) {
                compiled.push_str(&format!("(TagDB.{name}.getFloatValue(0))"));
            } else {
                compiled.push_str(&format!("(TagDB.{name}.getIntValue(0))"));
            }
        }
        Ast::Num(n) => {
            raw.push_str(n);
            compiled.push_str(n);
        }
        Ast::Bool(b) => {
            let s = if *b { "true" } else { "false" };
            raw.push_str(s);
            compiled.push_str(s);
        }
        Ast::Str(s) => {
            raw.push_str(s);
            compiled.push_str(s);
        }
        Ast::Paren(inner) => {
            raw.push('(');
            compiled.push('(');
            emit_ast(inner, bool_ctx, is_float, raw, compiled, vars);
            raw.push(')');
            compiled.push(')');
        }
        Ast::Unary { op, rhs } => {
            raw.push_str(op);
            compiled.push_str(op);
            let child_bool = *op == "!";
            emit_ast(rhs, child_bool, is_float, raw, compiled, vars);
        }
        Ast::Binary { op, lhs, rhs } => {
            let child_bool = matches!(*op, "&&" | "||");
            emit_ast(lhs, child_bool, is_float, raw, compiled, vars);
            raw.push(' ');
            raw.push_str(op);
            raw.push(' ');
            // Match Vijeo 6.3 compiled spacing (`(TagDB.X.getIntValue(0)) ==3`, `&&`, `||`).
            if matches!(*op, "==" | "!=" | "<=" | ">=" | "<" | ">" | "&&" | "||") {
                compiled.push(' ');
                compiled.push_str(op);
            } else {
                compiled.push_str(op);
            }
            emit_ast(rhs, child_bool, is_float, raw, compiled, vars);
        }
    }
}

/// Parses and compiles a Vijeo condition expression (accepting either UI syntax like
/// `"HMI_Local_SET == 3"` or already-linked raw syntax like `"{T,2:1.4364,HMI_Local_SET} == 3"`).
pub fn compile_cond_parts(input: &str) -> R<CompiledCond> {
    compile_cond_parts_with(input, |_| false)
}

/// Like [`compile_cond_parts`], with a predicate indicating whether a variable is `REAL`.
pub fn compile_cond_parts_with(input: &str, is_float_var: impl Fn(&str) -> bool) -> R<CompiledCond> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("expression is empty".into());
    }
    let normalized = if trimmed.contains("{F,") || trimmed.contains("{T,") {
        format_raw_ui(trimmed)
    } else {
        trimmed.to_owned()
    };
    let toks = tokenize_cond(&normalized)?;
    if toks.is_empty() {
        return Err("expression is empty".into());
    }
    let mut parser = Parser { toks: &toks, p: 0 };
    let ast = parser.parse_or()?;
    if parser.p != toks.len() {
        return Err(format!("unexpected trailing token {:?} in expression '{trimmed}'", toks[parser.p]));
    }
    let is_single_var = matches!(ast, Ast::Var(_));
    let mut raw = String::new();
    let mut compiled = String::new();
    let mut vars = Vec::new();
    emit_ast(&ast, true, &is_float_var, &mut raw, &mut compiled, &mut vars);
    Ok(CompiledCond { raw, compiled, vars, is_single_var })
}

// ---------------------------------------------------------------------------------------------------------------
// DataDisplay interlock / visibility / property helpers (uses DataDisplay's public API)
// ---------------------------------------------------------------------------------------------------------------

/// Updates properties on a `DataDisplay` node (`interlock`, `visibility`, `security_group`).
/// Passing an empty string for `interlock` or `visibility` disables/clears it.
/// Returns `(changes, referenced_variables)`.
pub fn set_data_display_properties(node: &mut Node, props: &BTreeMap<String, String>) -> R<(Vec<String>, Vec<String>)> {
    if node.kind() != "DataDisplay" {
        return Err(format!("'{}' is a {}, not a DataDisplay", node.name(), node.kind()));
    }
    if props.is_empty() {
        return Err("no properties specified".into());
    }
    let mut dd = DataDisplay::parse(node.class_data())?;
    let mut changes = Vec::new();
    let mut vars = Vec::new();
    for (key, value) in props {
        let v = value.trim();
        match key.to_ascii_lowercase().as_str() {
            "interlock" | "interlock_control" | "interlockcontrol" => {
                if v.is_empty() {
                    dd.interlock = Opt::default();
                    changes.push("interlock = (cleared)".into());
                } else {
                    let e = Expr::parse_cond(v)?;
                    for var in e.referenced_vars() {
                        if !vars.contains(&var) {
                            vars.push(var);
                        }
                    }
                    let ui = e.ui_string();
                    dd.interlock = Opt::some(e);
                    changes.push(format!("interlock = {ui}"));
                }
            }
            "visibility" | "visibility_control" | "visibilitycontrol" => {
                if v.is_empty() {
                    dd.visibility = Opt::default();
                    changes.push("visibility = (cleared)".into());
                } else {
                    let e = Expr::parse_cond(v)?;
                    for var in e.referenced_vars() {
                        if !vars.contains(&var) {
                            vars.push(var);
                        }
                    }
                    let ui = e.ui_string();
                    dd.visibility = Opt::some(e);
                    changes.push(format!("visibility = {ui}"));
                }
            }
            "security_group" | "securitygroup" => {
                dd.security_group = v.to_owned();
                changes.push(format!("security_group = {v}"));
            }
            _ => {
                return Err(format!(
                    "DataDisplay '{}' does not support property '{key}' (supported: interlock, visibility, security_group)",
                    node.name()
                ));
            }
        }
    }
    node.set_class_data(&dd.to_bytes())?;
    Ok((changes, vars))
}

/// Replaces `old` with `new` inside structured expressions of a `DataDisplay` (`interlock`,
/// `visibility`, `blink`, `hihi`/`hi`/`lo`/`lolo`, `variable`), recompiling condition expressions
/// so `raw` and `compiled` stay in sync. Returns how many expressions were updated.
pub fn replace_data_display_expressions(node: &mut Node, old: &str, new: &str) -> R<usize> {
    if node.kind() != "DataDisplay" {
        return Ok(0);
    }
    let Ok(mut dd) = DataDisplay::parse(node.class_data()) else {
        return Ok(0);
    };
    let mut hits = 0;
    if let Some(e) = &mut dd.variable {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    for opt in [&mut dd.interlock, &mut dd.visibility, &mut dd.hihi, &mut dd.hi, &mut dd.lo, &mut dd.lolo] {
        if let Some(e) = &mut opt.expr {
            if e.replace_expr(old, new)? {
                hits += 1;
            }
        }
    }
    if let Some((e, _)) = &mut dd.blink.expr {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    if hits > 0 {
        node.set_class_data(&dd.to_bytes())?;
    }
    Ok(hits)
}

/// Updates properties on a `NativeList` (MessageDisplay / ImageDisplay) node (`interlock`,
/// `visibility`, `security_group`). Passing an empty string for `interlock` or `visibility`
/// clears it. Returns `(changes, referenced_variables)`.
pub fn set_native_list_properties(node: &mut Node, props: &BTreeMap<String, String>) -> R<(Vec<String>, Vec<String>)> {
    if node.kind() != "NativeList" {
        return Err(format!("'{}' is a {}, not a NativeList", node.name(), node.kind()));
    }
    if props.is_empty() {
        return Err("no properties specified".into());
    }
    let mut nl = NativeList::parse(node.class_data())?;
    let mut changes = Vec::new();
    let mut vars = Vec::new();
    for (key, value) in props {
        let v = value.trim();
        match key.to_ascii_lowercase().as_str() {
            "interlock" | "interlock_control" | "interlockcontrol" => {
                if v.is_empty() {
                    nl.interlock = None;
                    changes.push("interlock = (cleared)".into());
                } else {
                    let e = Expr::parse_cond(v)?;
                    for var in e.referenced_vars() {
                        if !vars.contains(&var) {
                            vars.push(var);
                        }
                    }
                    let ui = e.ui_string();
                    nl.interlock = Some(e);
                    changes.push(format!("interlock = {ui}"));
                }
            }
            "visibility" | "visibility_control" | "visibilitycontrol" => {
                if v.is_empty() {
                    nl.visibility = None;
                    changes.push("visibility = (cleared)".into());
                } else {
                    let e = Expr::parse_cond(v)?;
                    for var in e.referenced_vars() {
                        if !vars.contains(&var) {
                            vars.push(var);
                        }
                    }
                    let ui = e.ui_string();
                    nl.visibility = Some(e);
                    changes.push(format!("visibility = {ui}"));
                }
            }
            "security_group" | "securitygroup" => {
                nl.security_group = v.to_owned();
                changes.push(format!("security_group = {v}"));
            }
            _ => {
                return Err(format!(
                    "NativeList '{}' does not support property '{key}' (supported: interlock, visibility, security_group)",
                    node.name()
                ));
            }
        }
    }
    node.set_class_data(&nl.write())?;
    Ok((changes, vars))
}

/// Replaces `old` with `new` inside structured expressions of a `NativeList` (`interlock`,
/// `visibility`, `blink`, `variable`), recompiling condition expressions so `raw` and `compiled`
/// stay in sync. Returns how many expressions were updated.
pub fn replace_native_list_expressions(node: &mut Node, old: &str, new: &str) -> R<usize> {
    if node.kind() != "NativeList" {
        return Ok(0);
    }
    let Ok(mut nl) = NativeList::parse(node.class_data()) else {
        return Ok(0);
    };
    let mut hits = 0;
    if nl.variable.replace_expr(old, new)? {
        hits += 1;
    }
    for e in [&mut nl.interlock, &mut nl.visibility].into_iter().flatten() {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    if let Some((e, _)) = &mut nl.blink {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    if hits > 0 {
        node.set_class_data(&nl.write())?;
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::{guid_bytes, EMPTY_EXTENSION};
    use crate::widgets::display::{self, DisplaySpec};

    #[test]
    fn formats_and_extracts_raw_ui_links() {
        assert_eq!(format_raw_ui("{T,2:1.4364,HMI_Local_SET} == 3"), "HMI_Local_SET == 3");
        assert_eq!(
            format_raw_ui("{F,2:1.1,MyController}.{F,2:1.3,DateAndTime}.{T,2:1.117,iGetRTCYear}"),
            "MyController.DateAndTime.iGetRTCYear"
        );
        assert_eq!(
            format_raw_ui("${F,2:2.1,MyController}.{F,2:2.2,ATV12}$.{T,2:2.231,xStatMCB}"),
            "$MyController.ATV12$.xStatMCB"
        );
        assert_eq!(
            extract_raw_vars("({F,2:1.1,A}.{T,2:1.2,x1} && {T,2:1.4364,HMI_Local_SET} == 3)"),
            vec!["A.x1", "HMI_Local_SET"]
        );
    }

    #[test]
    fn compiles_condition_expressions_matching_vijeo() {
        // Single variable matches Expr::cond byte-for-byte.
        let single = Expr::parse_cond("Folder.xRun").unwrap();
        assert_eq!(single, Expr::cond("Folder.xRun"));
        assert_eq!(single.l2c, 2);

        // Comparison matches Unifilar_SET3 Interruptor01..03,12 byte-for-byte (with zero OIDs before resolve).
        let eq = Expr::parse_cond("HMI_Local_SET == 3").unwrap();
        assert_eq!(eq.raw, "{T,2:2.0,HMI_Local_SET} == 3");
        assert_eq!(eq.compiled, "(TagDB.HMI_Local_SET.getIntValue(0)) ==3");
        assert_eq!(eq.compiled2, eq.compiled);
        assert_eq!((eq.kind, eq.l24, eq.l28, eq.l2c, eq.l30, eq.flags), (0, 0x20, 8, 8, 0x20, 6));
        assert_eq!(eq.lists[0], "HMI_Local_SET\n");
        assert_eq!(eq.lists[1], "TagDB.HMI_Local_SET\n");
        assert_eq!(eq.lists[3], "TagDB.HMI_Local_SET\n");
        assert_eq!(eq.ui_string(), "HMI_Local_SET == 3");
        assert_eq!(eq.referenced_vars(), vec!["HMI_Local_SET"]);

        // Binary roundtrip.
        let mut w = Writer::new();
        eq.write(&mut w);
        let back = Expr::parse(&mut Reader::new(&w.o)).unwrap();
        assert_eq!(back, eq);

        // Compound boolean + negation + comparison.
        let comp = Expr::parse_cond("(A.xPres && !A.xPat) || B.iMode >= 2").unwrap();
        assert_eq!(comp.l2c, 8);
        assert_eq!(
            comp.compiled,
            "((TagDB.A.xPres.getIntValue(0) != 0) &&!(TagDB.A.xPat.getIntValue(0) != 0)) ||(TagDB.B.iMode.getIntValue(0)) >=2"
        );
        assert_eq!(comp.referenced_vars(), vec!["A.xPres", "A.xPat", "B.iMode"]);

        // Rejects malformed syntax.
        assert!(Expr::parse_cond("").is_err());
        assert!(Expr::parse_cond("HMI_Local_SET ==").is_err());
        assert!(Expr::parse_cond("(HMI_Local_SET == 3").is_err());
        assert!(Expr::parse_cond("A..B == 1").is_err());
    }

    #[test]
    fn replace_expr_updates_both_raw_and_compiled() {
        let mut e = Expr::parse_cond("HMI_Local_SET == 3").unwrap();
        e.raw = "{T,2:1.4364,HMI_Local_SET} == 3".into();

        // Human-readable expression replace.
        assert!(e.replace_expr("HMI_Local_SET == 3", "HMI_Local_SET == 5").unwrap());
        assert_eq!(e.ui_string(), "HMI_Local_SET == 5");
        assert_eq!(e.raw, "{T,2:2.0,HMI_Local_SET} == 5");
        assert_eq!(e.compiled, "(TagDB.HMI_Local_SET.getIntValue(0)) ==5");
        assert_eq!(e.compiled2, "(TagDB.HMI_Local_SET.getIntValue(0)) ==5");

        // Operator+value replace also updates compiled (even though compiled had no space before!).
        assert!(e.replace_expr("== 5", "== 7").unwrap());
        assert_eq!(e.raw, "{T,2:2.0,HMI_Local_SET} == 7");
        assert_eq!(e.compiled, "(TagDB.HMI_Local_SET.getIntValue(0)) ==7");

        // Uncompiled expression (like Unifilar_SET1) is also handled and compiled cleanly.
        let mut uncomp = Expr {
            raw: "{T,2:1.4364,HMI_Local_SET} == 1".into(),
            compiled: String::new(),
            compiled2: String::new(),
            kind: 0xFFFF,
            l24: 0x20,
            l28: 8,
            l2c: 0x20,
            lists: Default::default(),
            l30: 0x20,
            flags: 0xA6,
            placeholders: Vec::new(),
        };
        assert_eq!(uncomp.referenced_vars(), vec!["HMI_Local_SET"]);
        assert!(uncomp.replace_expr("HMI_Local_SET == 1", "HMI_Local_SET == 5").unwrap());
        assert_eq!(uncomp.compiled, "(TagDB.HMI_Local_SET.getIntValue(0)) ==5");
        assert_eq!(uncomp.flags, 0xA6);
    }

    #[test]
    fn edits_and_roundtrips_data_display_interlock() {
        let mut spec = DisplaySpec::new("SET5_Val");
        spec.input = true;
        let dd = DataDisplay::numeric(&spec, false, 5, 0);
        let guid = guid_bytes(&crate::objects::guid_str(&display::DD_CLSID)).unwrap();
        let mut node = Node::new_leaf(guid, "Disp01", [10, 20, 80, 24], &EMPTY_EXTENSION, &dd.to_bytes()).unwrap();

        let props: BTreeMap<String, String> = [("interlock".into(), "HMI_Local_SET == 3".into())].into();
        let (ch, vars) = set_data_display_properties(&mut node, &props).unwrap();
        assert_eq!(ch, vec!["interlock = HMI_Local_SET == 3"]);
        assert_eq!(vars, vec!["HMI_Local_SET"]);

        let parsed = DataDisplay::parse(node.class_data()).unwrap();
        assert_eq!(parsed.to_bytes(), node.class_data());
        assert_eq!(parsed.interlock.enabled, 1);
        let il = parsed.interlock.expr.as_ref().unwrap();
        assert_eq!(il.ui_string(), "HMI_Local_SET == 3");
        assert_eq!(il.compiled, "(TagDB.HMI_Local_SET.getIntValue(0)) ==3");

        // Replace interlock expression cleanly.
        assert_eq!(replace_data_display_expressions(&mut node, "HMI_Local_SET == 3", "HMI_Local_SET == 5").unwrap(), 1);
        let parsed2 = DataDisplay::parse(node.class_data()).unwrap();
        assert_eq!(parsed2.interlock.expr.as_ref().unwrap().compiled, "(TagDB.HMI_Local_SET.getIntValue(0)) ==5");

        // Clear interlock.
        let clear: BTreeMap<String, String> = [("interlock".into(), "".into())].into();
        let (ch2, vars2) = set_data_display_properties(&mut node, &clear).unwrap();
        assert_eq!(ch2, vec!["interlock = (cleared)"]);
        assert!(vars2.is_empty());
        let parsed3 = DataDisplay::parse(node.class_data()).unwrap();
        assert_eq!(parsed3.interlock.enabled, 0);
        assert!(parsed3.interlock.expr.is_none());
    }

    #[test]
    fn edits_and_roundtrips_native_list_interlock() {
        let p = std::path::Path::new(r"C:\Users\Operador\Desktop\BK\EZEIZA_SET3_VJD6.3_20261106.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let screens = crate::screens::list_screens(&mut cfb, 0, false);
        let scr = screens.iter().find(|s| s.name == "Unifilar_SET3").expect("Unifilar_SET3");
        let go = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", scr.dir)).unwrap();
        let po = crate::objects::PanelObjects::parse(&go).unwrap();
        let (_, mut nl_node) = po.objects.iter().find(|(_, n)| n.name() == "VisualizadorDeMensaje01").unwrap().clone();

        let props: BTreeMap<String, String> = [("interlock".into(), "HMI_Local_SET == 3".into())].into();
        let (ch, vars) = set_native_list_properties(&mut nl_node, &props).unwrap();
        assert_eq!(ch, vec!["interlock = HMI_Local_SET == 3"]);
        assert_eq!(vars, vec!["HMI_Local_SET"]);
        assert!(nl_node.strings().iter().any(|s| s == "interlock=HMI_Local_SET == 3"));

        let parsed = NativeList::parse(nl_node.class_data()).unwrap();
        assert_eq!(parsed.write(), nl_node.class_data());
        assert_eq!(parsed.interlock.as_ref().unwrap().compiled, "(TagDB.HMI_Local_SET.getIntValue(0)) ==3");

        assert_eq!(replace_native_list_expressions(&mut nl_node, "HMI_Local_SET == 3", "HMI_Local_SET == 5").unwrap(), 1);
        let parsed2 = NativeList::parse(nl_node.class_data()).unwrap();
        assert_eq!(parsed2.write(), nl_node.class_data());
        assert_eq!(parsed2.interlock.as_ref().unwrap().compiled, "(TagDB.HMI_Local_SET.getIntValue(0)) ==5");
    }
}
