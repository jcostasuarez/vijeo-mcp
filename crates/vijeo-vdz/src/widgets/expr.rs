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
use super::display::{self, DataDisplay, Input, Opt, OptMode};
use super::nativelist::NativeList;
use crate::objects::Node;

pub(crate) mod comparison;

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

    /// Parses and compiles a value expression (`Int`, `Float`, or `String`) with the given `l28`
    /// expression-type attribute (`0x4`, `0x804`, `0x1005`, etc.), producing a compiled `Expr`
    /// (`kind = 0`, `raw`, `compiled`, `compiled2`, and `lists` populated).
    pub fn parse_value(input: &str, kind: ValueKind, l28: u32) -> R<Expr> {
        Self::parse_value_with(input, kind, l28, |_| kind == ValueKind::Float)
    }

    /// Like [`Expr::parse_value`], accepting `is_float_var` so mixed integer/real expressions
    /// compile each variable with the appropriate `.getFloatValue(0)` / `.getIntValue(0)` getter.
    pub fn parse_value_with(input: &str, kind: ValueKind, l28: u32, is_float_var: impl Fn(&str) -> bool) -> R<Expr> {
        let c = compile_value_parts_with(input, kind, is_float_var)?;
        let (l24, l30) = match kind {
            ValueKind::Int => (0x40, 0x40),
            ValueKind::Float => (0x80, 0x80),
            ValueKind::String => (0x100, 0x100),
        };
        let l2c = if c.is_single_var {
            2
        } else if c.vars.is_empty() {
            1
        } else {
            8
        };
        let used: String = c.vars.iter().map(|v| format!("{v}\n")).collect();
        let dep: String = c.vars.iter().map(|v| format!("TagDB.{v}\n")).collect();
        Ok(Expr {
            raw: c.raw,
            compiled: c.compiled.clone(),
            compiled2: c.compiled,
            kind: 0,
            l24,
            l28,
            l2c,
            lists: [used, dep.clone(), String::new(), dep, String::new(), String::new(), String::new()],
            l30,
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
    /// condition and value expressions so `raw`, `compiled`, `compiled2`, and `lists` stay consistent.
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
        if matches!(self.l28, 4 | 0x804 | 0x1005) && self.placeholders.is_empty() {
            let vk = match self.l24 {
                0x80 => ValueKind::Float,
                0x100 => ValueKind::String,
                _ => ValueKind::Int,
            };
            if let Ok(mut rebuilt) = Expr::parse_value(&new_ui, vk, self.l28) {
                rebuilt.flags = self.flags;
                *self = rebuilt;
                return Ok(true);
            }
        }
        // Non-condition or placeholder expression (or advanced syntax): update string fields while keeping raw links valid.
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
/// of `{F,...}.{T,...}` chains without stripping `{F,...}.{T,...}` wrappers in compound expressions.
pub fn replace_in_raw_links(raw: &str, old: &str, new: &str) -> String {
    if raw.contains(old) {
        return raw.replace(old, new);
    }
    let ui = format_raw_ui(raw);
    if !ui.contains(old) {
        return raw.to_owned();
    }
    // Walk `{F|T,...}` chains individually and rewrite any chain whose UI path contains `old`.
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len() + 16);
    let mut i = 0;
    let mut changed = false;
    while i < bytes.len() {
        if bytes[i] == b'{' && i + 5 < bytes.len() && (bytes[i + 1] == b'F' || bytes[i + 1] == b'T') && bytes[i + 2] == b',' {
            let chain_start = i;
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
                let chain_ui = names.join(".");
                if chain_ui.contains(old) {
                    let repl = chain_ui.replace(old, new);
                    if is_valid_var_path(&repl) {
                        out.push_str(&raw_ref(&repl));
                    } else {
                        out.push_str(&repl);
                    }
                    changed = true;
                    i = pos;
                    continue;
                }
                out.push_str(&raw[chain_start..pos]);
                i = pos;
                continue;
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    if changed {
        return out;
    }
    // Fallback when `old` spans across a chain boundary and surrounding text.
    let replaced = ui.replace(old, new);
    if !replaced.contains(char::is_whitespace) && is_valid_var_path(&replaced) {
        raw_ref(&replaced)
    } else {
        replaced
    }
}

pub fn is_valid_var_path(s: &str) -> bool {
    !s.is_empty()
        && s.split('.').all(|seg| {
            let mut chars = seg.chars();
            let Some(first) = chars.next() else { return false };
            (first.is_ascii_alphabetic() || first == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// Target data kind for value expressions (`Expr::parse_value` / `compile_value_parts_with`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    Int,
    Float,
    String,
}

/// Rewrites variable identifiers inside an expression string (`"hmi_local_set == 5"`, `"folder.var"`, etc.)
/// to their canonical names returned by `resolve`, leaving string literals, numeric literals, operators,
/// and `true`/`false` untouched. Accepts both UI syntax and `{F,...}.{T,...}` raw links.
pub fn canonicalize_expr_vars(input: &str, mut resolve: impl FnMut(&str) -> R<String>) -> R<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let src = if trimmed.contains("{F,") || trimmed.contains("{T,") {
        format_raw_ui(trimmed)
    } else {
        trimmed.to_owned()
    };
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len() + 16);
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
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
            out.push_str(&src[start..i]);
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            if c == b'0' && i + 1 < b.len() && matches!(b[i + 1], b'x' | b'X') {
                i += 2;
                while i < b.len() && b[i].is_ascii_hexdigit() {
                    i += 1;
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
            out.push_str(&src[start..i]);
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.') {
                i += 1;
            }
            let ident = &src[start..i];
            if ident == "true" || ident == "false" {
                out.push_str(ident);
            } else {
                if !is_valid_var_path(ident) {
                    return Err(format!("invalid variable name '{ident}' in expression '{trimmed}'"));
                }
                let canonical = resolve(ident)?;
                out.push_str(&canonical);
            }
            continue;
        }
        let ch = src[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    Ok(out)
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
    LBracket,
    RBracket,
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
            b'[' => Some(Tok::LBracket),
            b']' => Some(Tok::RBracket),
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

fn emit_ast(
    ast: &Ast,
    bool_ctx: bool,
    string_ctx: bool,
    is_float: &dyn Fn(&str) -> bool,
    raw: &mut String,
    compiled: &mut String,
    vars: &mut Vec<String>,
) {
    match ast {
        Ast::Var(name) => {
            if !vars.contains(name) {
                vars.push(name.clone());
            }
            raw.push_str(&raw_ref(name));
            if bool_ctx {
                compiled.push_str(&format!("(TagDB.{name}.getIntValue(0) != 0)"));
            } else if string_ctx {
                compiled.push_str(&format!("(TagDB.{name}.getStringValue(0))"));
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
            emit_ast(inner, bool_ctx, string_ctx, is_float, raw, compiled, vars);
            raw.push(')');
            compiled.push(')');
        }
        Ast::Unary { op, rhs } => {
            raw.push_str(op);
            compiled.push_str(op);
            let child_bool = *op == "!";
            emit_ast(rhs, child_bool, false, is_float, raw, compiled, vars);
        }
        Ast::Binary { op, lhs, rhs } => {
            let child_bool = matches!(*op, "&&" | "||");
            let child_str = string_ctx && *op == "+";
            emit_ast(lhs, child_bool, child_str, is_float, raw, compiled, vars);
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
            emit_ast(rhs, child_bool, child_str, is_float, raw, compiled, vars);
        }
    }
}

fn parse_expr_ast(input: &str) -> R<Ast> {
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
    Ok(ast)
}

/// Parses and compiles a Vijeo condition expression (accepting either UI syntax like
/// `"HMI_Local_SET == 3"` or already-linked raw syntax like `"{T,2:1.4364,HMI_Local_SET} == 3"`).
pub fn compile_cond_parts(input: &str) -> R<CompiledCond> {
    compile_cond_parts_with(input, |_| false)
}

/// Like [`compile_cond_parts`], with a predicate indicating whether a variable is `REAL`.
pub fn compile_cond_parts_with(input: &str, is_float_var: impl Fn(&str) -> bool) -> R<CompiledCond> {
    let ast = parse_expr_ast(input)?;
    let is_single_var = matches!(ast, Ast::Var(_));
    let mut raw = String::new();
    let mut compiled = String::new();
    let mut vars = Vec::new();
    emit_ast(&ast, true, false, &is_float_var, &mut raw, &mut compiled, &mut vars);
    Ok(CompiledCond { raw, compiled, vars, is_single_var })
}

/// Parses and compiles a Vijeo value expression (`Int`, `Float`, or `String`) for display/gauge/list widgets
/// (accepting UI syntax like `"LAB5_DEV1_Local_Rem"`, `"A + 1"`, or raw `{F,...}.{T,...}` links).
pub fn compile_value_parts_with(input: &str, kind: ValueKind, is_float_var: impl Fn(&str) -> bool) -> R<CompiledCond> {
    let ast = parse_expr_ast(input)?;
    let is_single_var = matches!(ast, Ast::Var(_));
    let mut raw = String::new();
    let mut compiled = String::new();
    let mut vars = Vec::new();
    let str_ctx = kind == ValueKind::String;
    let float_pred = |name: &str| match kind {
        ValueKind::Float => is_float_var(name) || is_single_var,
        ValueKind::Int | ValueKind::String => is_float_var(name),
    };
    emit_ast(&ast, false, str_ctx, &float_pred, &mut raw, &mut compiled, &mut vars);
    Ok(CompiledCond { raw, compiled, vars, is_single_var })
}

fn parse_bool_prop(key: &str, v: &str) -> R<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "si" | "sí" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(format!("'{key}' expects a boolean (true/false), got '{v}'")),
    }
}

fn default_display_input(dd: &DataDisplay) -> Input {
    Input {
        field_ver: 1,
        field: 0,
        popup_keypad: 1,
        keypad_format: (dd.kind == display::kind::STRING).then_some(display::fmt::STRING_KEYPAD),
        buzzer: 0,
        password: 0,
        range: (dd.kind == display::kind::NUMERIC).then_some((0, None)),
        barcode: Opt::default(),
        error_status: Opt::default(),
        extra: (dd.save_flags == 0 || dd.save_flags & 2 != 0).then_some((0xFFFF, 0)),
        trigger: Opt::default(),
        status: OptMode::default(),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// DataDisplay variable / interlock / visibility / property helpers (uses DataDisplay's public API)
// ---------------------------------------------------------------------------------------------------------------

fn parse_u16_range(key: &str, v: &str, min: u16, max: u16) -> R<u16> {
    let n: u16 = v
        .trim()
        .parse()
        .map_err(|_| format!("'{key}' expects an integer in {min}..={max}, got '{v}'"))?;
    if !(min..=max).contains(&n) {
        return Err(format!("'{key}' must be between {min} and {max}, got {n}"));
    }
    Ok(n)
}

/// Updates properties on a `DataDisplay` node (`variable`, `data_type`, `format`, `whole_digits`,
/// `decimal_digits`, `zero_suppress`, `display_zero`, `digit_grouping`, `display_length`,
/// `interlock`, `visibility`, `blink`, `security_group`, `input_enable`, `buzzer`).
/// Passing an empty string for `interlock`, `visibility`, or `blink` disables/clears it.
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
    let mut push_vars = |e: &Expr| {
        for var in e.referenced_vars() {
            if !vars.contains(&var) {
                vars.push(var);
            }
        }
    };
    let has_variable_prop = props
        .keys()
        .any(|k| matches!(k.to_ascii_lowercase().as_str(), "variable" | "var" | "tag"));
    let has_format_prop = props
        .keys()
        .any(|k| matches!(k.to_ascii_lowercase().as_str(), "format" | "numeric_format" | "display_format"));
    // Process `data_type` first (so `variable` and `format` use the new type), `input_enable` before `buzzer`.
    let mut ordered: Vec<(&String, &String)> = props.iter().collect();
    ordered.sort_by_key(|(k, _)| match k.to_ascii_lowercase().as_str() {
        "data_type" | "numeric_type" | "variable_type" | "datatype" | "numerictype" | "type" => 0u8,
        "variable" | "var" | "tag" | "input_enable" | "input_enabled" | "inputmode" | "input_mode" => 1u8,
        "buzzer" | "buzzer_on_touch" | "buzzerontouch" => 3u8,
        _ => 2u8,
    });
    for (key, value) in ordered {
        let v = value.trim();
        match key.to_ascii_lowercase().as_str() {
            "data_type" | "numeric_type" | "variable_type" | "datatype" | "numerictype" | "type" => {
                if dd.kind != display::kind::NUMERIC {
                    return Err(format!("DataDisplay '{}' is not a NumericDisplay: cannot set '{key}'", node.name()));
                }
                let (new_dt, label) = match v.to_ascii_lowercase().as_str() {
                    "integer" | "int" | "0" => (display::fmt::INTEGER, "Integer"),
                    "float" | "real" | "1" => (display::fmt::FLOAT, "Float"),
                    _ => {
                        return Err(format!(
                            "DataDisplay '{}' property '{key}' expects 'integer' or 'float', got '{v}'",
                            node.name()
                        ));
                    }
                };
                let Some(num) = dd.numeric.as_mut() else {
                    return Err(format!("DataDisplay '{}' has no numeric format block", node.name()));
                };
                let old_dt = num.data_type;
                num.data_type = new_dt;
                if old_dt != new_dt {
                    if !has_format_prop && dd.format != 0 {
                        dd.format = 0;
                    }
                    if !has_variable_prop {
                        if let Some(old_expr) = dd.variable.as_ref().filter(|e| !e.ui_string().trim().is_empty()) {
                            let vk = if new_dt == display::fmt::FLOAT {
                                ValueKind::Float
                            } else {
                                ValueKind::Int
                            };
                            let old_l28 = if old_expr.l28 != 0 { old_expr.l28 } else { 0x1005 };
                            let old_flags = if old_expr.flags != 0 { old_expr.flags } else { 6 };
                            let ui_src = old_expr.ui_string();
                            let mut e = Expr::parse_value(&ui_src, vk, old_l28)?;
                            e.flags = old_flags;
                            push_vars(&e);
                            if let Some(inp) = &mut dd.input {
                                if let Some((_, Some((max, min)))) = &mut inp.range {
                                    if max.l2c == 1 {
                                        max.compiled2 = e.compiled.clone();
                                    }
                                    if min.l2c == 1 {
                                        min.compiled2 = e.compiled.clone();
                                    }
                                }
                            }
                            dd.variable = Some(e);
                        }
                    }
                }
                changes.push(format!("data_type = {label}"));
            }
            "format" | "numeric_format" | "display_format" => {
                if dd.kind != display::kind::NUMERIC {
                    return Err(format!("DataDisplay '{}' is not a NumericDisplay: cannot set '{key}'", node.name()));
                }
                let dt = dd.numeric.as_ref().map(|n| n.data_type).unwrap_or(display::fmt::INTEGER);
                let (code, label) = if dt == display::fmt::FLOAT {
                    match v.to_ascii_lowercase().as_str() {
                        "fixed" | "0" => (display::fmt::FIXED, "Fixed"),
                        "auto" | "1" => (display::fmt::AUTO, "Auto"),
                        "scientific" | "sci" | "exp" | "exponential" | "2" => (display::fmt::SCIENTIFIC, "Scientific"),
                        _ => {
                            return Err(format!(
                                "DataDisplay '{}' (Float) expects format fixed/auto/scientific, got '{v}'",
                                node.name()
                            ));
                        }
                    }
                } else {
                    match v.to_ascii_lowercase().as_str() {
                        "dec" | "decimal" | "0" => (display::fmt::DEC, "Dec"),
                        "hex" | "hexadecimal" | "1" => (display::fmt::HEX, "Hex"),
                        "oct" | "octal" | "2" => (display::fmt::OCT, "Oct"),
                        "bin" | "binary" | "3" => (display::fmt::BIN, "Bin"),
                        _ => {
                            return Err(format!(
                                "DataDisplay '{}' (Integer) expects format dec/hex/oct/bin, got '{v}'",
                                node.name()
                            ));
                        }
                    }
                };
                dd.format = code;
                changes.push(format!("format = {label}"));
            }
            "whole_digits" | "digits" | "integer_digits" | "wholedigits" | "integerdigits" => {
                if dd.kind != display::kind::NUMERIC {
                    return Err(format!("DataDisplay '{}' is not a NumericDisplay: cannot set '{key}'", node.name()));
                }
                let n = parse_u16_range(key, v, 1, 32)?;
                let Some(num) = dd.numeric.as_mut() else {
                    return Err(format!("DataDisplay '{}' has no numeric format block", node.name()));
                };
                num.whole_digits = n;
                changes.push(format!("whole_digits = {n}"));
            }
            "decimal_digits" | "decimals" | "decimal_places" | "decimaldigits" | "decimalplaces" | "fraction"
            | "precision" => {
                if dd.kind != display::kind::NUMERIC {
                    return Err(format!("DataDisplay '{}' is not a NumericDisplay: cannot set '{key}'", node.name()));
                }
                let n = parse_u16_range(key, v, 0, 16)?;
                let Some(num) = dd.numeric.as_mut() else {
                    return Err(format!("DataDisplay '{}' has no numeric format block", node.name()));
                };
                num.decimal_digits = n;
                changes.push(format!("decimal_digits = {n}"));
            }
            "zero_suppress" | "zerosuppress" | "suppress_leading_zeros" => {
                if dd.kind != display::kind::NUMERIC {
                    return Err(format!("DataDisplay '{}' is not a NumericDisplay: cannot set '{key}'", node.name()));
                }
                let on = parse_bool_prop(key, v)?;
                let Some(num) = dd.numeric.as_mut() else {
                    return Err(format!("DataDisplay '{}' has no numeric format block", node.name()));
                };
                num.zero_suppress = u32::from(on);
                changes.push(format!("zero_suppress = {on}"));
            }
            "display_zero" | "displayzero" | "show_zero" => {
                if dd.kind != display::kind::NUMERIC {
                    return Err(format!("DataDisplay '{}' is not a NumericDisplay: cannot set '{key}'", node.name()));
                }
                let on = parse_bool_prop(key, v)?;
                let Some(num) = dd.numeric.as_mut() else {
                    return Err(format!("DataDisplay '{}' has no numeric format block", node.name()));
                };
                num.display_zero = u32::from(on);
                changes.push(format!("display_zero = {on}"));
            }
            "digit_grouping" | "digitgrouping" | "thousands_separator" | "grouping" => {
                if dd.kind != display::kind::NUMERIC {
                    return Err(format!("DataDisplay '{}' is not a NumericDisplay: cannot set '{key}'", node.name()));
                }
                let on = parse_bool_prop(key, v)?;
                let Some(num) = dd.numeric.as_mut() else {
                    return Err(format!("DataDisplay '{}' has no numeric format block", node.name()));
                };
                num.digit_grouping = u32::from(on);
                changes.push(format!("digit_grouping = {on}"));
            }
            "display_length" | "length" | "displaylength" => {
                if dd.kind != display::kind::STRING {
                    return Err(format!("DataDisplay '{}' is not a StringDisplay: cannot set '{key}'", node.name()));
                }
                let n = parse_u16_range(key, v, 1, 300)?;
                dd.display_length = Some(n);
                changes.push(format!("display_length = {n}"));
            }
            "variable" | "var" | "tag" => {
                if v.is_empty() {
                    return Err(format!("DataDisplay '{}' property 'variable' cannot be empty", node.name()));
                }
                let vk = match dd.kind {
                    display::kind::NUMERIC => {
                        if dd.numeric.as_ref().is_some_and(|n| n.data_type == display::fmt::FLOAT) {
                            ValueKind::Float
                        } else {
                            ValueKind::Int
                        }
                    }
                    display::kind::STRING => ValueKind::String,
                    display::kind::DATE | display::kind::TIME => {
                        return Err(format!("DataDisplay '{}' is a Date/Time display and has no variable", node.name()));
                    }
                    other => return Err(format!("DataDisplay '{}' has unsupported kind {other}", node.name())),
                };
                let old_l28 = dd.variable.as_ref().map(|e| e.l28).filter(|&x| x != 0).unwrap_or(0x1005);
                let old_flags = dd.variable.as_ref().map(|e| e.flags).filter(|&f| f != 0).unwrap_or(6);
                let mut e = Expr::parse_value(v, vk, old_l28)?;
                e.flags = old_flags;
                push_vars(&e);
                if let Some(inp) = &mut dd.input {
                    if let Some((_, Some((max, min)))) = &mut inp.range {
                        if max.l2c == 1 {
                            max.compiled2 = e.compiled.clone();
                        }
                        if min.l2c == 1 {
                            min.compiled2 = e.compiled.clone();
                        }
                    }
                }
                let ui = e.ui_string();
                dd.variable = Some(e);
                changes.push(format!("variable = {ui}"));
            }
            "interlock" | "interlock_control" | "interlockcontrol" => {
                if v.is_empty() {
                    dd.interlock = Opt::default();
                    changes.push("interlock = (cleared)".into());
                } else {
                    let e = Expr::parse_cond(v)?;
                    push_vars(&e);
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
                    push_vars(&e);
                    let ui = e.ui_string();
                    dd.visibility = Opt::some(e);
                    changes.push(format!("visibility = {ui}"));
                }
            }
            "blink" | "blink_control" | "blinkcontrol" => {
                if v.is_empty() {
                    dd.blink = OptMode::default();
                    changes.push("blink = (cleared)".into());
                } else {
                    let speed = dd.blink.expr.as_ref().map(|(_, s)| *s).unwrap_or(1);
                    let e = Expr::parse_cond(v)?;
                    push_vars(&e);
                    let ui = e.ui_string();
                    dd.blink = OptMode { enabled: 1, expr: Some((e, speed)) };
                    changes.push(format!("blink = {ui}"));
                }
            }
            "security_group" | "securitygroup" => {
                dd.security_group = v.to_owned();
                changes.push(format!("security_group = {v}"));
            }
            "input_enable" | "input_enabled" | "inputmode" | "input_mode" => {
                if dd.kind == display::kind::DATE || dd.kind == display::kind::TIME {
                    return Err(format!("DataDisplay '{}' is a Date/Time display and does not support input mode", node.name()));
                }
                let on = parse_bool_prop(key, v)?;
                dd.input_enabled = u32::from(on);
                if on {
                    if dd.input.is_none() {
                        dd.input = Some(default_display_input(&dd));
                    }
                } else {
                    dd.input = None;
                }
                changes.push(format!("input_enable = {on}"));
            }
            "buzzer" | "buzzer_on_touch" | "buzzerontouch" => {
                let on = parse_bool_prop(key, v)?;
                let Some(inp) = &mut dd.input else {
                    return Err(format!(
                        "DataDisplay '{}' has input disabled: enable 'input_enable' before setting 'buzzer'",
                        node.name()
                    ));
                };
                inp.buzzer = u32::from(on);
                changes.push(format!("buzzer = {on}"));
            }
            _ => {
                return Err(format!(
                    "DataDisplay '{}' does not support property '{key}' (supported: variable, data_type, format, whole_digits, decimal_digits, zero_suppress, display_zero, digit_grouping, display_length, interlock, visibility, blink, security_group, input_enable, buzzer)",
                    node.name()
                ));
            }
        }
    }
    node.set_class_data(&dd.checked_bytes()?)?;
    Ok((changes, vars))
}

/// Replaces `old` with `new` inside structured expressions of a `DataDisplay` (`variable`, `input`
/// expressions, `interlock`, `visibility`, `blink`, `hihi`/`hi`/`lo`/`lolo`), recompiling matched
/// expressions so `raw` and `compiled` stay in sync. Returns how many expressions were updated.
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
    if let Some(inp) = &mut dd.input {
        if let Some((_, Some((max, min)))) = &mut inp.range {
            if max.replace_expr(old, new)? {
                hits += 1;
            }
            if min.replace_expr(old, new)? {
                hits += 1;
            }
        }
        for opt in [&mut inp.barcode, &mut inp.error_status, &mut inp.trigger] {
            if let Some(e) = &mut opt.expr {
                if e.replace_expr(old, new)? {
                    hits += 1;
                }
            }
        }
        if let Some((e, _)) = &mut inp.status.expr {
            if e.replace_expr(old, new)? {
                hits += 1;
            }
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

/// Updates properties on a `NativeList` (MessageDisplay / ImageDisplay) node (`variable`, `interlock`,
/// `visibility`, `blink`, `security_group`). Passing an empty string for `interlock`, `visibility`, or
/// `blink` clears it. Returns `(changes, referenced_variables)`.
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
    let mut push_vars = |e: &Expr| {
        for var in e.referenced_vars() {
            if !vars.contains(&var) {
                vars.push(var);
            }
        }
    };
    for (key, value) in props {
        let v = value.trim();
        match key.to_ascii_lowercase().as_str() {
            "variable" | "var" | "tag" | "index_variable" => {
                if v.is_empty() {
                    return Err(format!("NativeList '{}' property 'variable' cannot be empty", node.name()));
                }
                let old_l28 = if nl.variable.l28 != 0 {
                    nl.variable.l28
                } else if nl.num_states > 2 {
                    0x804
                } else {
                    0x4
                };
                let old_flags = if nl.variable.flags != 0 { nl.variable.flags } else { 0x66 };
                let mut e = Expr::parse_value(v, ValueKind::Int, old_l28)?;
                e.flags = old_flags;
                push_vars(&e);
                let ui = e.ui_string();
                nl.variable = e;
                changes.push(format!("variable = {ui}"));
            }
            "interlock" | "interlock_control" | "interlockcontrol" => {
                if v.is_empty() {
                    nl.interlock = None;
                    changes.push("interlock = (cleared)".into());
                } else {
                    let e = Expr::parse_cond(v)?;
                    push_vars(&e);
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
                    push_vars(&e);
                    let ui = e.ui_string();
                    nl.visibility = Some(e);
                    changes.push(format!("visibility = {ui}"));
                }
            }
            "blink" | "blink_control" | "blinkcontrol" => {
                if v.is_empty() {
                    nl.blink = None;
                    changes.push("blink = (cleared)".into());
                } else {
                    let speed = nl.blink.as_ref().map(|(_, s)| *s).unwrap_or(1);
                    let e = Expr::parse_cond(v)?;
                    push_vars(&e);
                    let ui = e.ui_string();
                    nl.blink = Some((e, speed));
                    changes.push(format!("blink = {ui}"));
                }
            }
            "security_group" | "securitygroup" => {
                nl.security_group = v.to_owned();
                changes.push(format!("security_group = {v}"));
            }
            _ => {
                return Err(format!(
                    "NativeList '{}' does not support property '{key}' (supported: variable, interlock, visibility, blink, security_group)",
                    node.name()
                ));
            }
        }
    }
    node.set_class_data(&nl.write())?;
    Ok((changes, vars))
}

/// Replaces `old` with `new` inside structured expressions of a `NativeList` (`variable`, `interlock`,
/// `visibility`, `blink`), recompiling matched expressions so `raw` and `compiled` stay in sync.
/// Returns how many expressions were updated.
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

        // Comparison matches Unifilar_LAB3 Interruptor01..03,12 byte-for-byte (with zero OIDs before resolve).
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

        // Uncompiled expression (like Unifilar_LAB1) is also handled and compiled cleanly.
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
        let mut spec = DisplaySpec::new("LAB5_Val");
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
        let p = std::path::Path::new(r"tests/fixtures/SAMPLE_LAB3_B.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let screens = crate::screens::list_screens(&mut cfb, 0, false);
        let scr = screens.iter().find(|s| s.name == "Unifilar_LAB3").expect("Unifilar_LAB3");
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

    #[test]
    fn parse_value_replace_value_exprs_and_raw_links() {
        let ei = Expr::parse_value("LAB5_DEV1_Local_Rem", ValueKind::Int, 4).unwrap();
        assert_eq!(ei.raw, "{T,2:2.0,LAB5_DEV1_Local_Rem}");
        assert_eq!(ei.compiled, "(TagDB.LAB5_DEV1_Local_Rem.getIntValue(0))");
        assert_eq!((ei.kind, ei.l24, ei.l28, ei.l2c, ei.l30), (0, 0x40, 4, 2, 0x40));
        assert_eq!(ei.referenced_vars(), vec!["LAB5_DEV1_Local_Rem"]);

        let ef = Expr::parse_value("Folder.Temp * 2 + 1", ValueKind::Float, 0x1005).unwrap();
        assert_eq!(ef.raw, "{F,2:2.0,Folder}.{T,2:2.0,Temp} * 2 + 1");
        assert_eq!(ef.compiled, "(TagDB.Folder.Temp.getFloatValue(0))*2+1");
        assert_eq!((ef.l24, ef.l28, ef.l2c, ef.l30), (0x80, 0x1005, 8, 0x80));

        let es = Expr::parse_value("Msg_Str", ValueKind::String, 0x1005).unwrap();
        assert_eq!(es.compiled, "(TagDB.Msg_Str.getStringValue(0))");
        assert_eq!((es.l24, es.l28, es.l2c, es.l30), (0x100, 0x1005, 2, 0x100));

        // Uncompiled NativeList value expression compiles cleanly on replace_expr and preserves l28 & flags.
        let mut uncomp = Expr {
            raw: "{T,2:1.999,LAB3_DEV2_Local_Rem}".into(),
            compiled: String::new(),
            compiled2: String::new(),
            kind: 0xFFFF,
            l24: 0x40,
            l28: 4,
            l2c: 0x20,
            lists: Default::default(),
            l30: 0x40,
            flags: 0x66,
            placeholders: Vec::new(),
        };
        assert_eq!(uncomp.referenced_vars(), vec!["LAB3_DEV2_Local_Rem"]);
        assert!(uncomp.replace_expr("LAB3_DEV2_Local_Rem", "LAB5_DEV2_Local_Rem").unwrap());
        assert_eq!(uncomp.kind, 0);
        assert_eq!(uncomp.l28, 4);
        assert_eq!(uncomp.flags, 0x66);
        assert_eq!(uncomp.compiled, "(TagDB.LAB5_DEV2_Local_Rem.getIntValue(0))");

        // replace_in_raw_links preserves sibling chains for both single-segment and cross-folder dotted paths.
        let compound = "{T,2:1.10,LAB3_A} + {T,2:1.11,LAB3_B}";
        assert_eq!(
            replace_in_raw_links(compound, "LAB3_A", "LAB5_A"),
            "{T,2:1.10,LAB5_A} + {T,2:1.11,LAB3_B}"
        );
        let dotted = "{F,2:1.5,OldDir}.{T,2:1.10,Val} + {T,2:1.11,Keep}";
        assert_eq!(
            replace_in_raw_links(dotted, "OldDir.Val", "NewDir.Val"),
            "{F,2:2.0,NewDir}.{T,2:2.0,Val} + {T,2:1.11,Keep}"
        );

        // canonicalize_expr_vars rewrites identifiers and leaves string literals untouched.
        let canon = canonicalize_expr_vars("lab5_a == 1 && \"lab5_a\"", |id| {
            Ok(if id.eq_ignore_ascii_case("LAB5_A") { "LAB5_A".into() } else { id.into() })
        })
        .unwrap();
        assert_eq!(canon, "LAB5_A == 1 && \"lab5_a\"");
    }

    #[test]
    fn rebind_data_display_variable_input_enable_and_buzzer() {
        let spec = DisplaySpec::new("LAB3_Val");
        let dd = DataDisplay::numeric(&spec, false, 5, 0);
        let guid = guid_bytes(&crate::objects::guid_str(&display::DD_CLSID)).unwrap();
        let mut node = Node::new_leaf(guid, "Disp01", [10, 20, 80, 24], &EMPTY_EXTENSION, &dd.to_bytes()).unwrap();

        // Enable input + buzzer + rebind variable in a single call (buzzer must be ordered after input_enable).
        let props: BTreeMap<String, String> = [
            ("buzzer".into(), "true".into()),
            ("input_enable".into(), "true".into()),
            ("variable".into(), "LAB5_Val".into()),
            ("blink".into(), "LAB5_Blink".into()),
        ]
        .into();
        let (ch, vars) = set_data_display_properties(&mut node, &props).unwrap();
        assert_eq!(ch.len(), 4);
        assert!(vars.contains(&"LAB5_Val".to_owned()));
        assert!(vars.contains(&"LAB5_Blink".to_owned()));

        let parsed = DataDisplay::parse(node.class_data()).unwrap();
        assert_eq!(parsed.to_bytes(), node.class_data());
        assert_eq!(parsed.variable.as_ref().unwrap().compiled, "(TagDB.LAB5_Val.getIntValue(0))");
        assert!(parsed.input.is_some());
        assert_eq!(parsed.input.as_ref().unwrap().buzzer, 1);
        assert!(parsed.blink.expr.is_some());

        // String display rebinds with ValueKind::String.
        let sdd = DataDisplay::string(&DisplaySpec::new("LAB3_Str"), 16);
        let mut snode = Node::new_leaf(guid, "StrDisp01", [10, 50, 120, 24], &EMPTY_EXTENSION, &sdd.to_bytes()).unwrap();
        let sprops: BTreeMap<String, String> = [("variable".into(), "LAB5_Str".into())].into();
        set_data_display_properties(&mut snode, &sprops).unwrap();
        let sparsed = DataDisplay::parse(snode.class_data()).unwrap();
        assert_eq!(sparsed.variable.as_ref().unwrap().compiled, "(TagDB.LAB5_Str.getStringValue(0))");
        assert_eq!(sparsed.variable.as_ref().unwrap().l24, 0x100);
    }

    #[test]
    fn edits_data_display_numeric_and_string_formatting() {
        let spec = DisplaySpec::new("LAB5_PM1_FP");
        let dd = DataDisplay::numeric(&spec, false, 4, 0);
        let guid = guid_bytes(&crate::objects::guid_str(&display::DD_CLSID)).unwrap();
        let mut node = Node::new_leaf(guid, "VisualizadorNumérico10", [10, 20, 80, 24], &EMPTY_EXTENSION, &dd.to_bytes()).unwrap();

        // Switch Integer -> Float, set Fixed format, 1 whole digit, 2 decimals, digit_grouping=true, zero_suppress=false.
        // Intentionally pass keys in reverse order to verify `data_type` is applied before `format`.
        let props: BTreeMap<String, String> = [
            ("format".into(), "fixed".into()),
            ("decimal_digits".into(), "2".into()),
            ("whole_digits".into(), "1".into()),
            ("digit_grouping".into(), "true".into()),
            ("zero_suppress".into(), "false".into()),
            ("display_zero".into(), "false".into()),
            ("data_type".into(), "float".into()),
        ]
        .into();
        let (ch, vars) = set_data_display_properties(&mut node, &props).unwrap();
        assert_eq!(ch.len(), 7);
        assert_eq!(vars, vec!["LAB5_PM1_FP"]);

        let parsed = DataDisplay::parse(node.class_data()).unwrap();
        assert_eq!(parsed.to_bytes(), node.class_data());
        let num = parsed.numeric.as_ref().unwrap();
        assert_eq!(num.data_type, display::fmt::FLOAT);
        assert_eq!(parsed.format, display::fmt::FIXED);
        assert_eq!(num.whole_digits, 1);
        assert_eq!(num.decimal_digits, 2);
        assert_eq!(num.digit_grouping, 1);
        assert_eq!(num.zero_suppress, 0);
        assert_eq!(num.display_zero, 0);
        assert_eq!(parsed.variable.as_ref().unwrap().compiled, "(TagDB.LAB5_PM1_FP.getFloatValue(0))");
        assert_eq!(parsed.variable.as_ref().unwrap().l24, 0x80);

        // Invalid format for Float ("hex") rejected.
        let bad_fmt: BTreeMap<String, String> = [("format".into(), "hex".into())].into();
        assert!(set_data_display_properties(&mut node, &bad_fmt).is_err());

        // Switching Float (scientific) back to Integer without format resets format to Dec (0) and recompiles variable to Int.
        let sci: BTreeMap<String, String> = [("format".into(), "scientific".into())].into();
        set_data_display_properties(&mut node, &sci).unwrap();
        assert_eq!(DataDisplay::parse(node.class_data()).unwrap().format, display::fmt::SCIENTIFIC);
        let to_int: BTreeMap<String, String> = [("data_type".into(), "integer".into())].into();
        let (_, vars2) = set_data_display_properties(&mut node, &to_int).unwrap();
        assert_eq!(vars2, vec!["LAB5_PM1_FP"]);
        let parsed2 = DataDisplay::parse(node.class_data()).unwrap();
        assert_eq!(parsed2.numeric.as_ref().unwrap().data_type, display::fmt::INTEGER);
        assert_eq!(parsed2.format, display::fmt::DEC);
        assert_eq!(parsed2.variable.as_ref().unwrap().compiled, "(TagDB.LAB5_PM1_FP.getIntValue(0))");
        assert_eq!(parsed2.variable.as_ref().unwrap().l24, 0x40);

        // Out-of-range whole_digits / decimal_digits rejected.
        assert!(set_data_display_properties(&mut node, &[("whole_digits".into(), "0".into())].into()).is_err());
        assert!(set_data_display_properties(&mut node, &[("decimal_digits".into(), "16".into())].into()).is_err());

        // String display supports display_length and rejects numeric-only properties.
        let sdd = DataDisplay::string(&DisplaySpec::new("LAB5_Str"), 16);
        let mut snode = Node::new_leaf(guid, "StrDisp02", [10, 50, 120, 24], &EMPTY_EXTENSION, &sdd.to_bytes()).unwrap();
        set_data_display_properties(&mut snode, &[("display_length".into(), "32".into())].into()).unwrap();
        assert_eq!(DataDisplay::parse(snode.class_data()).unwrap().display_length, Some(32));
        assert!(set_data_display_properties(&mut snode, &[("decimal_digits".into(), "2".into())].into()).is_err());
    }
}
