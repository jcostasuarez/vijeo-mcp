//! Pure-Rust equivalent of Vijeo-Designer 6.3's `ExprMgr.dll` expression parser,
//! typechecker, constant folder, and validator.
//!
//! Derived from reverse-engineering `ExprMgr.dll` (`CPWExpressionMgr::Validate`,
//! `CExprParseHelper`, `FUN_60ead465`, `FUN_60eadba4`, `FUN_60eaf048`, `FUN_60eb02ec`),
//! `Vijeo-Frame\MathMethodDefine.xml`, and `Main.ENU`.

use std::collections::HashMap;
use std::net::Ipv4Addr;

/// Expression / variable data type matching `ExprMgr.dll`'s internal type system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExprType {
    Bool,
    Int,
    Real,
    String,
    Array,
    Unknown,
}

/// Variable metadata required by [`validate_expression`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarInfo {
    pub name: String,
    pub data_type: ExprType,
    pub array_len: Option<u32>,
    pub is_read_only: bool,
    pub bit_width: u8,
}

/// Extended variable metadata for full `ExprMgr.dll` flag checks (block, unsigned 32-bit,
/// reference, remote sharing, alarm group, folder).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VarExtra {
    pub is_block: bool,
    pub is_unsigned_32: bool,
    pub is_reference: bool,
    pub is_remote_unreadable: bool,
    pub alarm_enabled: bool,
    pub is_folder: bool,
    pub array_elem_type: Option<ExprType>,
    pub array_elem_unsigned_32: bool,
}

/// Validation options corresponding to `CPWExpressionMgr` flags (`ExprType`, range, IP, etc.).
#[derive(Debug, Clone, Default)]
pub struct ExprOptions {
    /// Field requires a variable (literals alone trigger `Error 4336`).
    pub require_variable: bool,
    /// Field requires a numeric literal only (non-numbers trigger `Error 4311`).
    pub require_number_only: bool,
    /// Field requires a valid IPv4 address (`Error 1125`).
    pub require_ip: bool,
    /// Disallow Reference variables (`Error 4317`, `ExprMgr` flag `0x2000`).
    pub disallow_reference: bool,
    /// Require Alarm Group enabled on referenced variable (`Error 2802`, `ExprMgr` flag `0x4000`).
    pub require_alarm_enabled: bool,
    /// Allow block variables in this field (otherwise `Error 4401`).
    pub allow_block: bool,
    /// Suppress `Warning 4402` for 32-bit unsigned variables (e.g. Numeric Display part).
    pub suppress_u32_warning: bool,
    /// Allow `@` / `$...$` placeholders (`Error 4310` placeholder hint if unresolved).
    pub allow_placeholders: bool,
    /// Optional integer literal range `[min, max]` (`Error 2715`).
    pub int_range: Option<(i64, i64)>,
    /// Optional floating-point literal range `[min, max]` (`Error 2715`).
    pub real_range: Option<(f64, f64)>,
    /// Optional maximum string length (`Error 2709`).
    pub max_len: Option<usize>,
}

/// Single diagnostic produced by `ExprMgr` validation.
///
/// `message` is the exact `Main.ENU` text suffix after `[OwnerType] [OwnerName] [SelfName] `.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExprError {
    pub code: u32,
    pub message: String,
}

impl ExprError {
    pub fn new(code: u32, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    /// `4402` is a `Warning` in `Main.ENU`; all other `ExprMgr.dll` codes are `Error`.
    pub fn is_warning(&self) -> bool {
        self.code == 4402
    }
}

/// 14 `SysInfoString` constants from `MathMethodDefine.xml` (`ConstantDefines`).
pub const SYS_INFO_STRING_CONSTS: &[&str] = &[
    "IP_ADDRESS_1",
    "IP_ADDRESS_2",
    "MAC_ADDRESS_1",
    "MAC_ADDRESS_2",
    "DNS_ADDRESS_1",
    "SUBNET_MASK",
    "DEFAULT_GTWY",
    "BUILD_NUM",
    "VERSION_NUM",
    "PROJECT_NAME",
    "TARGET_NAME",
    "TARGET_TYPE",
    "APPLICATION_BUILD_DATE",
    "APPLICATION_BUILD_TIME",
];

/// 6 `SysInfoInt` constants from `MathMethodDefine.xml` (`ConstantDefines`).
pub const SYS_INFO_INT_CONSTS: &[&str] = &[
    "TOTAL_DRAM_USAGE",
    "FREE_KBYTE_SECONDARY",
    "FREE_KBYTE_OPTIONAL",
    "FREE_KBYTE_MAIN",
    "HMI_APPLICATION_CHECKSUM",
    "STATION_NUMBER",
];

/// Normalizes Vijeo `CExpression::raw` link tokens like `{F,2:2.1,Folder}.{T,2:2.5,Var}`
/// into plain expression text `Folder.Var`.
///
/// SmartObject bound expressions wrap resolved `{F,...}.{T,...}` links in `$...$`;
/// those `$` markers are stripped, while bare `$Placeholder$` tokens (containing no
/// resolved link) are preserved so unresolved-placeholder validation still catches them.
pub fn normalize_raw_expr(raw: &str) -> String {
    let mut had_link = false;
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' && i + 2 < bytes.len() && (bytes[i + 1] == b'T' || bytes[i + 1] == b'F') && bytes[i + 2] == b',' {
            if let Some(rel_end) = raw[i..].find('}') {
                let inner = &raw[i + 1..i + rel_end];
                if let Some(last_comma) = inner.rfind(',') {
                    out.push_str(&inner[last_comma + 1..]);
                    had_link = true;
                    i += rel_end + 1;
                    continue;
                }
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    if had_link {
        out.replace('$', "")
    } else {
        out
    }
}

/// 20 global / `Math.*` method names from `MathMethodDefine.xml`.
const GLOBAL_MATH_METHODS: &[&str] = &[
    "abs", "acos", "asin", "atan", "atan2", "ceil", "cos", "exp", "floor",
    "IEEEremainder", "log", "max", "min", "pow", "random", "rint", "round",
    "sin", "sqrt", "tan",
];

/// Extracts all variable / hierarchical identifier roots referenced in a Vijeo expression
/// (e.g. `Plant.Motor.Speed`, `Count`, `Arr`, `Idx`), excluding keywords, `Math.*`, `Sys.*`,
/// global math functions, and the 20 `CgpSystemConst` constants.
///
/// Handles raw `{F,...}.{T,...}` links, `TagDB.` prefixes, array indexing (`Arr[Idx]`),
/// and tag methods (`Count.X(0)` -> `"Count"`, `Var.getIntValue()` -> `"Var"`).
pub fn extract_identifiers(src: &str) -> Vec<String> {
    let normalized = normalize_raw_expr(src);
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let work = trimmed.strip_prefix('@').unwrap_or(trimmed);
    let Ok(tokens) = tokenize(work) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        // Skip Java-style casts `(int)`, `(float)`, `(double)`
        if tokens[i].kind == TokKind::LParen
            && i + 2 < tokens.len()
            && tokens[i + 2].kind == TokKind::RParen
        {
            if let TokKind::Ident(ref cast_name) = tokens[i + 1].kind {
                if matches!(cast_name.as_str(), "int" | "float" | "double") {
                    i += 3;
                    continue;
                }
            }
        }

        let TokKind::Ident(ref first) = tokens[i].kind else {
            i += 1;
            continue;
        };

        // Skip `Math.*` and `Sys.*`
        if first == "Math" || first == "Sys" {
            i += 1;
            if i + 1 < tokens.len() && tokens[i].kind == TokKind::Dot && matches!(tokens[i + 1].kind, TokKind::Ident(_)) {
                i += 2;
            }
            continue;
        }

        // Skip global math function calls like `abs(x)`
        if GLOBAL_MATH_METHODS.contains(&first.as_str())
            && tokens.get(i + 1).is_some_and(|t| t.kind == TokKind::LParen)
        {
            i += 1;
            continue;
        }

        // Skip 20 CgpSystemConst constants
        if SYS_INFO_STRING_CONSTS.contains(&first.as_str()) || SYS_INFO_INT_CONSTS.contains(&first.as_str()) {
            i += 1;
            continue;
        }

        // Accumulate hierarchical `.ident` chain, stopping before `.method(...)`
        let mut path = first.clone();
        i += 1;
        while i + 1 < tokens.len() && tokens[i].kind == TokKind::Dot {
            let TokKind::Ident(ref seg) = tokens[i + 1].kind else {
                break;
            };
            // `.method(` is a method call on `path`, not part of the variable name
            if tokens.get(i + 2).is_some_and(|t| t.kind == TokKind::LParen) {
                i += 2; // skip `.method`; arguments inside `(...)` will be scanned next
                break;
            }
            path.push('.');
            path.push_str(seg);
            i += 2;
        }

        let clean = path.strip_prefix("TagDB.").unwrap_or(&path);
        if !clean.is_empty() && !out.iter().any(|s| s == clean) {
            out.push(clean.to_owned());
        }
    }
    out
}

/// Validates a Vijeo-Designer expression against the target's variable table,
/// returning exact `ExprMgr.dll` error/warning codes and `Main.ENU` message suffixes.
pub fn validate_expression(
    src: &str,
    expected: Option<ExprType>,
    vars: &HashMap<String, VarInfo>,
) -> Vec<ExprError> {
    let extras = HashMap::new();
    validate_expression_with_options(src, expected, vars, &extras, &ExprOptions::default())
}

/// Full-featured entry point supporting `ExprMgr.dll` field flags (`ExprOptions`) and
/// extended variable attributes (`VarExtra`).
pub fn validate_expression_with_options(
    src: &str,
    expected: Option<ExprType>,
    vars: &HashMap<String, VarInfo>,
    extras: &HashMap<String, VarExtra>,
    opts: &ExprOptions,
) -> Vec<ExprError> {
    let mut errors = Vec::new();
    let normalized = normalize_raw_expr(src);
    let trimmed = normalized.trim();

    if trimmed.is_empty() {
        if opts.require_variable {
            errors.push(ExprError::new(4336, "requires a variable."));
        } else if opts.require_ip {
            errors.push(ExprError::new(1125, "requires a valid IP Address."));
        } else if opts.require_number_only {
            errors.push(ExprError::new(4311, "requires a number only."));
        } else {
            errors.push(ExprError::new(4310, "expression is invalid."));
        }
        return errors;
    }

    // Handle leading '@' placeholder prefix (`FUN_60ea9667` lines 206-243)
    let work = if opts.allow_placeholders {
        trimmed.strip_prefix('@').unwrap_or(trimmed)
    } else {
        trimmed
    };

    // Unresolved `$placeholder$` check
    if work.contains('$') {
        if opts.allow_placeholders {
            errors.push(ExprError::new(
                4310,
                "expression is invalid. It may be caused by undefined placeholders.",
            ));
        } else {
            errors.push(ExprError::new(4310, "expression is invalid."));
        }
        return errors;
    }

    // IP address mode (`Error 1125`)
    if opts.require_ip {
        if work.parse::<Ipv4Addr>().is_err() {
            errors.push(ExprError::new(1125, "requires a valid IP Address."));
        }
        return errors;
    }

    // Max string length check (`Error 2709`)
    if let Some(max_len) = opts.max_len {
        let content_len = if work.starts_with('"') && work.ends_with('"') && work.len() >= 2 {
            work.len() - 2
        } else {
            work.chars().count()
        };
        if content_len > max_len {
            errors.push(ExprError::new(
                2709,
                format!("text too long. Maximum length [{max_len}]."),
            ));
            return errors;
        }
    }

    // Numeric-literal-only mode (`Error 4311` + `Error 2715`)
    if opts.require_number_only {
        if let Ok(iv) = work.parse::<i64>() {
            if let Some((min, max)) = opts.int_range {
                if iv < min || iv > max {
                    errors.push(ExprError::new(
                        2715,
                        format!("out of range. Valid range is [{min}] to [{max}]."),
                    ));
                }
            } else if let Some((min, max)) = opts.real_range {
                let fv = iv as f64;
                if fv < min || fv > max {
                    errors.push(ExprError::new(
                        2715,
                        format!("out of range. Valid range is [{min}] to [{max}]."),
                    ));
                }
            }
            return errors;
        }
        if let Ok(fv) = work.parse::<f64>() {
            if expected == Some(ExprType::Int) {
                errors.push(ExprError::new(4340, "data type mismatch."));
                return errors;
            }
            if let Some((min, max)) = opts.real_range {
                if fv < min || fv > max {
                    errors.push(ExprError::new(
                        2715,
                        format!("out of range. Valid range is [{min}] to [{max}]."),
                    ));
                }
            }
            return errors;
        }
        errors.push(ExprError::new(4311, "requires a number only."));
        return errors;
    }

    // Tokenize
    let tokens = match tokenize(work) {
        Ok(t) => t,
        Err(pos) => {
            errors.push(ExprError::new(
                4313,
                format!("syntax error before position [{pos}]."),
            ));
            return errors;
        }
    };

    if tokens.is_empty() {
        errors.push(ExprError::new(4310, "expression is invalid."));
        return errors;
    }

    // Build case-insensitive lookup index alongside exact lookup
    let mut vars_lower: HashMap<String, &VarInfo> = HashMap::with_capacity(vars.len());
    for (k, v) in vars {
        vars_lower.insert(k.to_ascii_lowercase(), v);
    }

    let mut parser = Parser {
        src: work,
        tokens,
        pos: 0,
        expected,
        vars,
        vars_lower,
        extras,
        opts,
        errors: Vec::new(),
    };

    let result = parser.parse_expr();

    // Ensure all tokens were consumed
    if parser.errors.is_empty() && !parser.is_eof() {
        let p = parser.cur_end_pos();
        parser.push_err(4313, format!("syntax error before position [{p}]."));
    }

    if !parser.errors.is_empty() {
        return parser.errors;
    }

    let Some(val) = result else {
        return vec![ExprError::new(4310, "expression is invalid.")];
    };

    // Variable-only field check (`Error 4336`)
    if opts.require_variable && !val.is_var {
        parser.push_err(4336, "requires a variable.");
        return parser.errors;
    }

    // Literal range checks (`Error 2715`)
    if let Some(cv) = val.const_val {
        if let Some((min, max)) = opts.int_range {
            let iv = cv as i64;
            if iv < min || iv > max {
                parser.push_err(
                    2715,
                    format!("out of range. Valid range is [{min}] to [{max}]."),
                );
            }
        }
        if let Some((min, max)) = opts.real_range {
            if cv < min || cv > max {
                parser.push_err(
                    2715,
                    format!("out of range. Valid range is [{min}] to [{max}]."),
                );
            }
        }
    }

    // Expected result type check (`Error 4340`)
    if let Some(exp) = expected {
        if !types_compatible(val.ty, exp) {
            parser.push_err(4340, "data type mismatch.");
        }
    }

    parser.errors
}

fn types_compatible(actual: ExprType, expected: ExprType) -> bool {
    if actual == ExprType::Unknown || expected == ExprType::Unknown {
        return true;
    }
    match (actual, expected) {
        (a, b) if a == b => true,
        // Numeric promotion: Bool <-> Int (Vijeo treats integer vars/exprs as truthy `!= 0` in Bool conditions),
        // and Bool/Int -> Real.
        (ExprType::Bool, ExprType::Int) | (ExprType::Int, ExprType::Bool) => true,
        (ExprType::Int, ExprType::Real) => true,
        (ExprType::Bool, ExprType::Real) => true,
        // String expressions in ExprMgr (`this+0xcc == 0x100`) coerce scalar tags/values
        (ExprType::Int | ExprType::Real | ExprType::Bool, ExprType::String) => false,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Tokenizer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum TokKind {
    Int(i64),
    Real(f64),
    Str(String),
    Bool(bool),
    Null,
    Ident(String),
    // Operators & punctuation
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Amp,
    Pipe,
    Caret,
    Tilde,
    Bang,
    AmpAmp,
    PipePipe,
    EqEq,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Shl,
    Shr,
    Question,
    Colon,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Dot,
    Comma,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokKind,
    /// 1-based inclusive start character offset.
    start: usize,
    /// 1-based end character offset (matches Vijeo's `before position [N]`).
    end: usize,
}

fn tokenize(src: &str) -> Result<Vec<Token>, usize> {
    let chars: Vec<char> = src.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut out = Vec::new();

    while i < n {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let start = i + 1;

        // String literal
        if c == '"' {
            i += 1;
            let mut s = String::new();
            let mut closed = false;
            while i < n {
                if chars[i] == '\\' && i + 1 < n {
                    i += 1;
                    match chars[i] {
                        'n' => s.push('\n'),
                        'r' => s.push('\r'),
                        't' => s.push('\t'),
                        '\\' => s.push('\\'),
                        '"' => s.push('"'),
                        other => s.push(other),
                    }
                    i += 1;
                } else if chars[i] == '"' {
                    i += 1;
                    closed = true;
                    break;
                } else {
                    s.push(chars[i]);
                    i += 1;
                }
            }
            if !closed {
                return Err(n + 1);
            }
            out.push(Token { kind: TokKind::Str(s), start, end: i + 1 });
            continue;
        }

        // Numeric literal (hex `0x..`, decimal int, or float)
        if c.is_ascii_digit() || (c == '.' && i + 1 < n && chars[i + 1].is_ascii_digit()) {
            let num_start = i;
            if c == '0' && i + 1 < n && (chars[i + 1] == 'x' || chars[i + 1] == 'X') {
                i += 2;
                let hex_start = i;
                while i < n && chars[i].is_ascii_hexdigit() {
                    i += 1;
                }
                if i == hex_start {
                    return Err(i + 1);
                }
                let hex_str: String = chars[hex_start..i].iter().collect();
                let val = i64::from_str_radix(&hex_str, 16).map_err(|_| i + 1)?;
                out.push(Token { kind: TokKind::Int(val), start, end: i + 1 });
                continue;
            }
            let mut is_float = false;
            while i < n && chars[i].is_ascii_digit() {
                i += 1;
            }
            if i < n && chars[i] == '.' && !(i + 1 < n && (chars[i + 1].is_alphabetic() || chars[i + 1] == '_')) {
                is_float = true;
                i += 1;
                while i < n && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if i < n && (chars[i] == 'e' || chars[i] == 'E') {
                is_float = true;
                i += 1;
                if i < n && (chars[i] == '+' || chars[i] == '-') {
                    i += 1;
                }
                let exp_start = i;
                while i < n && chars[i].is_ascii_digit() {
                    i += 1;
                }
                if i == exp_start {
                    return Err(i + 1);
                }
            }
            // Optional trailing f/F/d/D/l/L suffix
            if i < n && matches!(chars[i], 'f' | 'F' | 'd' | 'D') {
                is_float = true;
                i += 1;
            } else if i < n && matches!(chars[i], 'l' | 'L') {
                i += 1;
            }
            let s: String = chars[num_start..i].iter().collect();
            let clean = s.trim_end_matches(['f', 'F', 'd', 'D', 'l', 'L']);
            if is_float {
                let v = clean.parse::<f64>().map_err(|_| i + 1)?;
                out.push(Token { kind: TokKind::Real(v), start, end: i + 1 });
            } else {
                let v = clean.parse::<i64>().map_err(|_| i + 1)?;
                out.push(Token { kind: TokKind::Int(v), start, end: i + 1 });
            }
            continue;
        }

        // Identifier / keyword
        if c.is_alphabetic() || c == '_' {
            let id_start = i;
            i += 1;
            while i < n && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let ident: String = chars[id_start..i].iter().collect();
            let kind = match ident.as_str() {
                "true" => TokKind::Bool(true),
                "false" => TokKind::Bool(false),
                "null" => TokKind::Null,
                _ => TokKind::Ident(ident),
            };
            out.push(Token { kind, start, end: i + 1 });
            continue;
        }

        // Two-character operators
        if i + 1 < n {
            let two = (c, chars[i + 1]);
            let tok = match two {
                ('&', '&') => Some(TokKind::AmpAmp),
                ('|', '|') => Some(TokKind::PipePipe),
                ('=', '=') => Some(TokKind::EqEq),
                ('!', '=') => Some(TokKind::BangEq),
                ('<', '=') => Some(TokKind::LtEq),
                ('>', '=') => Some(TokKind::GtEq),
                ('<', '<') => Some(TokKind::Shl),
                ('>', '>') => Some(TokKind::Shr),
                _ => None,
            };
            if let Some(kind) = tok {
                i += 2;
                out.push(Token { kind, start, end: i + 1 });
                continue;
            }
        }

        // Single-character operators / delimiters
        let kind = match c {
            '+' => TokKind::Plus,
            '-' => TokKind::Minus,
            '*' => TokKind::Star,
            '/' => TokKind::Slash,
            '%' => TokKind::Percent,
            '&' => TokKind::Amp,
            '|' => TokKind::Pipe,
            '^' => TokKind::Caret,
            '~' => TokKind::Tilde,
            '!' => TokKind::Bang,
            '<' => TokKind::Lt,
            '>' => TokKind::Gt,
            '?' => TokKind::Question,
            ':' => TokKind::Colon,
            '(' => TokKind::LParen,
            ')' => TokKind::RParen,
            '[' => TokKind::LBracket,
            ']' => TokKind::RBracket,
            '.' => TokKind::Dot,
            ',' => TokKind::Comma,
            _ => return Err(start),
        };
        i += 1;
        out.push(Token { kind, start, end: i + 1 });
    }

    Ok(out)
}

// ---------------------------------------------------------------------------
// Recursive-Descent Parser + Typechecker + Constant Folder
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct EvalVal {
    ty: ExprType,
    const_val: Option<f64>,
    is_var: bool,
    #[allow(dead_code)]
    var_name: Option<String>,
    bit_width: u8,
    has_chain_or_index: bool,
    /// Special constant tag for `Sys.getInfoString` / `Sys.getInfoInt`.
    sys_const_kind: Option<SysConstKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SysConstKind {
    StringInfo,
    IntInfo,
}

impl EvalVal {
    fn rvalue(ty: ExprType, const_val: Option<f64>) -> Self {
        Self {
            ty,
            const_val,
            is_var: false,
            var_name: None,
            bit_width: 32,
            has_chain_or_index: false,
            sys_const_kind: None,
        }
    }
}

struct Parser<'a> {
    src: &'a str,
    tokens: Vec<Token>,
    pos: usize,
    expected: Option<ExprType>,
    vars: &'a HashMap<String, VarInfo>,
    vars_lower: HashMap<String, &'a VarInfo>,
    extras: &'a HashMap<String, VarExtra>,
    opts: &'a ExprOptions,
    errors: Vec<ExprError>,
}

impl<'a> Parser<'a> {
    fn is_eof(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn cur_pos(&self) -> usize {
        self.tokens
            .get(self.pos)
            .map(|t| t.start)
            .unwrap_or_else(|| self.src.chars().count() + 1)
    }

    fn cur_end_pos(&self) -> usize {
        self.tokens
            .get(self.pos)
            .map(|t| t.end)
            .unwrap_or_else(|| self.src.chars().count() + 1)
    }

    fn prev_end_pos(&self) -> usize {
        if self.pos > 0 {
            self.tokens[self.pos - 1].end
        } else {
            1
        }
    }

    fn bump(&mut self) -> Option<Token> {
        if self.pos < self.tokens.len() {
            let t = self.tokens[self.pos].clone();
            self.pos += 1;
            Some(t)
        } else {
            None
        }
    }

    fn eat(&mut self, kind: &TokKind) -> bool {
        if self.peek().is_some_and(|t| &t.kind == kind) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn push_err(&mut self, code: u32, msg: impl Into<String>) {
        self.errors.push(ExprError::new(code, msg));
    }

    fn lookup_var(&self, name: &str) -> Option<&'a VarInfo> {
        let stripped = name.strip_prefix("TagDB.").unwrap_or(name);
        self.vars
            .get(stripped)
            .or_else(|| self.vars_lower.get(&stripped.to_ascii_lowercase()).copied())
    }

    fn lookup_extra(&self, name: &str) -> Option<&'a VarExtra> {
        let stripped = name.strip_prefix("TagDB.").unwrap_or(name);
        self.extras.get(stripped)
    }

    // Precedence 1: Ternary `cond ? a : b`
    fn parse_expr(&mut self) -> Option<EvalVal> {
        let cond = self.parse_logical_or()?;
        if self.eat(&TokKind::Question) {
            if cond.ty != ExprType::Bool && cond.ty != ExprType::Unknown {
                let p = self.prev_end_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
            }
            let then_v = self.parse_expr()?;
            if !self.eat(&TokKind::Colon) {
                let p = self.cur_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return None;
            }
            let else_v = self.parse_expr()?;
            let res_ty = match (then_v.ty, else_v.ty) {
                (a, b) if a == b => a,
                (ExprType::Int, ExprType::Real) | (ExprType::Real, ExprType::Int) => ExprType::Real,
                (ExprType::Bool, ExprType::Int) | (ExprType::Int, ExprType::Bool) => ExprType::Int,
                _ => {
                    self.push_err(4340, "data type mismatch.");
                    ExprType::Unknown
                }
            };
            return Some(EvalVal::rvalue(res_ty, None));
        }
        Some(cond)
    }

    // Precedence 2: `||` (strictly Bool, `FUN_60eaf048` case 0x13)
    fn parse_logical_or(&mut self) -> Option<EvalVal> {
        let mut lhs = self.parse_logical_and()?;
        while self.eat(&TokKind::PipePipe) {
            let rhs = self.parse_logical_and()?;
            if lhs.ty != ExprType::Bool || rhs.ty != ExprType::Bool {
                let p = self.prev_end_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return Some(EvalVal::rvalue(ExprType::Unknown, None));
            }
            lhs = EvalVal::rvalue(ExprType::Bool, None);
        }
        Some(lhs)
    }

    // Precedence 3: `&&` (strictly Bool, `FUN_60eaf048` case 0x12)
    fn parse_logical_and(&mut self) -> Option<EvalVal> {
        let mut lhs = self.parse_bit_or()?;
        while self.eat(&TokKind::AmpAmp) {
            let rhs = self.parse_bit_or()?;
            if lhs.ty != ExprType::Bool || rhs.ty != ExprType::Bool {
                let p = self.prev_end_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return Some(EvalVal::rvalue(ExprType::Unknown, None));
            }
            lhs = EvalVal::rvalue(ExprType::Bool, None);
        }
        Some(lhs)
    }

    // Precedence 4: `|` (strictly Int, NOT Bool — `FUN_60eaf048` case 0x10)
    fn parse_bit_or(&mut self) -> Option<EvalVal> {
        let mut lhs = self.parse_bit_xor()?;
        while self.eat(&TokKind::Pipe) {
            let rhs = self.parse_bit_xor()?;
            if lhs.ty != ExprType::Int || rhs.ty != ExprType::Int {
                let p = self.prev_end_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return Some(EvalVal::rvalue(ExprType::Unknown, None));
            }
            let c = match (lhs.const_val, rhs.const_val) {
                (Some(a), Some(b)) => Some(((a as i64) | (b as i64)) as f64),
                _ => None,
            };
            lhs = EvalVal::rvalue(ExprType::Int, c);
        }
        Some(lhs)
    }

    // Precedence 5: `^` (strictly Int — `FUN_60eaf048` case 0x11)
    fn parse_bit_xor(&mut self) -> Option<EvalVal> {
        let mut lhs = self.parse_bit_and()?;
        while self.eat(&TokKind::Caret) {
            let rhs = self.parse_bit_and()?;
            if lhs.ty != ExprType::Int || rhs.ty != ExprType::Int {
                let p = self.prev_end_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return Some(EvalVal::rvalue(ExprType::Unknown, None));
            }
            let c = match (lhs.const_val, rhs.const_val) {
                (Some(a), Some(b)) => Some(((a as i64) ^ (b as i64)) as f64),
                _ => None,
            };
            lhs = EvalVal::rvalue(ExprType::Int, c);
        }
        Some(lhs)
    }

    // Precedence 6: `&` (strictly Int — `FUN_60eaf048` case 0xf)
    fn parse_bit_and(&mut self) -> Option<EvalVal> {
        let mut lhs = self.parse_equality()?;
        while self.eat(&TokKind::Amp) {
            let rhs = self.parse_equality()?;
            if lhs.ty != ExprType::Int || rhs.ty != ExprType::Int {
                let p = self.prev_end_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return Some(EvalVal::rvalue(ExprType::Unknown, None));
            }
            let c = match (lhs.const_val, rhs.const_val) {
                (Some(a), Some(b)) => Some(((a as i64) & (b as i64)) as f64),
                _ => None,
            };
            lhs = EvalVal::rvalue(ExprType::Int, c);
        }
        Some(lhs)
    }

    // Precedence 7: `==`, `!=`
    fn parse_equality(&mut self) -> Option<EvalVal> {
        let mut lhs = self.parse_relational()?;
        while matches!(self.peek().map(|t| &t.kind), Some(TokKind::EqEq | TokKind::BangEq)) {
            self.bump();
            let rhs = self.parse_relational()?;
            let ok = matches!(
                (lhs.ty, rhs.ty),
                (ExprType::Int | ExprType::Real | ExprType::Bool, ExprType::Int | ExprType::Real | ExprType::Bool)
                    | (ExprType::String, ExprType::String)
                    | (ExprType::Unknown, _)
                    | (_, ExprType::Unknown)
            );
            if !ok {
                let p = self.prev_end_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return Some(EvalVal::rvalue(ExprType::Unknown, None));
            }
            lhs = EvalVal::rvalue(ExprType::Bool, None);
        }
        Some(lhs)
    }

    // Precedence 8: `<`, `<=`, `>`, `>=` (`FUN_60eaf048` case 9, 0xd)
    fn parse_relational(&mut self) -> Option<EvalVal> {
        let mut lhs = self.parse_shift()?;
        while matches!(
            self.peek().map(|t| &t.kind),
            Some(TokKind::Lt | TokKind::LtEq | TokKind::Gt | TokKind::GtEq)
        ) {
            self.bump();
            let rhs = self.parse_shift()?;
            let is_num = |t| matches!(t, ExprType::Int | ExprType::Real | ExprType::Bool | ExprType::Unknown);
            if !is_num(lhs.ty) || !is_num(rhs.ty) {
                let p = self.prev_end_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return Some(EvalVal::rvalue(ExprType::Unknown, None));
            }
            lhs = EvalVal::rvalue(ExprType::Bool, None);
        }
        Some(lhs)
    }

    // Precedence 9: `<<`, `>>` (strictly Int — `FUN_60eaf048` case 0x14)
    fn parse_shift(&mut self) -> Option<EvalVal> {
        let mut lhs = self.parse_additive()?;
        while let Some(op) = self.peek().map(|t| t.kind.clone()).filter(|k| matches!(k, TokKind::Shl | TokKind::Shr)) {
            self.bump();
            let rhs = self.parse_additive()?;
            if lhs.ty != ExprType::Int || rhs.ty != ExprType::Int {
                let p = self.prev_end_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return Some(EvalVal::rvalue(ExprType::Unknown, None));
            }
            let c = match (lhs.const_val, rhs.const_val) {
                (Some(a), Some(b)) => {
                    let s = (b as i64) as u32 & 31;
                    Some(if op == TokKind::Shl { ((a as i32) << s) as f64 } else { ((a as i32) >> s) as f64 })
                }
                _ => None,
            };
            lhs = EvalVal::rvalue(ExprType::Int, c);
        }
        Some(lhs)
    }

    // Precedence 10: `+`, `-` (`FUN_60eaf048` cases 7, 8)
    fn parse_additive(&mut self) -> Option<EvalVal> {
        let mut lhs = self.parse_multiplicative()?;
        while let Some(op) = self.peek().map(|t| t.kind.clone()).filter(|k| matches!(k, TokKind::Plus | TokKind::Minus)) {
            self.bump();
            let rhs = self.parse_multiplicative()?;
            if op == TokKind::Plus {
                if lhs.ty == ExprType::String || rhs.ty == ExprType::String || self.expected == Some(ExprType::String) {
                    if lhs.ty == ExprType::String && rhs.ty == ExprType::String {
                        lhs = EvalVal::rvalue(ExprType::String, None);
                        continue;
                    }
                    if self.expected == Some(ExprType::String)
                        && matches!(lhs.ty, ExprType::String | ExprType::Int | ExprType::Real | ExprType::Bool)
                        && matches!(rhs.ty, ExprType::String | ExprType::Int | ExprType::Real | ExprType::Bool)
                    {
                        lhs = EvalVal::rvalue(ExprType::String, None);
                        continue;
                    }
                }
                let ty = numeric_pair_type(lhs.ty, rhs.ty);
                if ty == ExprType::Unknown {
                    let p = self.prev_end_pos();
                    self.push_err(4313, format!("syntax error before position [{p}]."));
                    return Some(EvalVal::rvalue(ExprType::Unknown, None));
                }
                let c = match (lhs.const_val, rhs.const_val) {
                    (Some(a), Some(b)) => Some(a + b),
                    _ => None,
                };
                lhs = EvalVal::rvalue(ty, c);
            } else {
                let ty = numeric_pair_type(lhs.ty, rhs.ty);
                if ty == ExprType::Unknown {
                    let p = self.prev_end_pos();
                    self.push_err(4313, format!("syntax error before position [{p}]."));
                    return Some(EvalVal::rvalue(ExprType::Unknown, None));
                }
                let c = match (lhs.const_val, rhs.const_val) {
                    (Some(a), Some(b)) => Some(a - b),
                    _ => None,
                };
                lhs = EvalVal::rvalue(ty, c);
            }
        }
        Some(lhs)
    }

    // Precedence 11: `*`, `/`, `%` (`FUN_60eaf048` cases 4, 5, 6)
    fn parse_multiplicative(&mut self) -> Option<EvalVal> {
        let mut lhs = self.parse_unary()?;
        while let Some(op) = self
            .peek()
            .map(|t| t.kind.clone())
            .filter(|k| matches!(k, TokKind::Star | TokKind::Slash | TokKind::Percent))
        {
            self.bump();
            let rhs = self.parse_unary()?;
            let pos = self.prev_end_pos();
            match op {
                TokKind::Star => {
                    let ty = numeric_pair_type(lhs.ty, rhs.ty);
                    if ty == ExprType::Unknown {
                        self.push_err(4313, format!("syntax error before position [{pos}]."));
                        return Some(EvalVal::rvalue(ExprType::Unknown, None));
                    }
                    let c = match (lhs.const_val, rhs.const_val) {
                        (Some(a), Some(b)) => Some(a * b),
                        (Some(0.0), _) | (_, Some(0.0)) => Some(0.0),
                        _ => None,
                    };
                    lhs = EvalVal::rvalue(ty, c);
                }
                TokKind::Slash => {
                    let ty = numeric_pair_type(lhs.ty, rhs.ty);
                    if ty == ExprType::Unknown {
                        self.push_err(4313, format!("syntax error before position [{pos}]."));
                        return Some(EvalVal::rvalue(ExprType::Unknown, None));
                    }
                    if rhs.const_val == Some(0.0) {
                        self.push_err(
                            8080,
                            format!("attempt to divide by zero before position [{pos}]."),
                        );
                        return Some(EvalVal::rvalue(ty, None));
                    }
                    let c = match (lhs.const_val, rhs.const_val) {
                        (Some(a), Some(b)) if b != 0.0 => Some(a / b),
                        _ => None,
                    };
                    lhs = EvalVal::rvalue(ty, c);
                }
                TokKind::Percent => {
                    // `FUN_60eaf048` case 6: `%` strictly requires Int/Bool (coerced to Int), NOT Real!
                    let lhs_int = matches!(lhs.ty, ExprType::Int | ExprType::Bool);
                    let rhs_int = matches!(rhs.ty, ExprType::Int | ExprType::Bool);
                    if !lhs_int || !rhs_int {
                        self.push_err(4313, format!("syntax error before position [{pos}]."));
                        return Some(EvalVal::rvalue(ExprType::Unknown, None));
                    }
                    if rhs.const_val == Some(0.0) {
                        self.push_err(
                            8080,
                            format!("attempt to divide by zero before position [{pos}]."),
                        );
                        return Some(EvalVal::rvalue(ExprType::Int, None));
                    }
                    let c = match (lhs.const_val, rhs.const_val) {
                        (Some(a), Some(b)) if (b as i64) != 0 => Some(((a as i64) % (b as i64)) as f64),
                        _ => None,
                    };
                    lhs = EvalVal::rvalue(ExprType::Int, c);
                }
                _ => unreachable!(),
            }
        }
        Some(lhs)
    }

    // Precedence 12: Unary `!`, `~`, `+`, `-`, `(int)`, `(float)`
    fn parse_unary(&mut self) -> Option<EvalVal> {
        let Some(tok) = self.peek().cloned() else {
            let p = self.cur_pos();
            self.push_err(4313, format!("syntax error before position [{p}]."));
            return None;
        };
        match tok.kind {
            TokKind::Bang => {
                self.bump();
                let v = self.parse_unary()?;
                if v.ty != ExprType::Bool && v.ty != ExprType::Unknown {
                    let p = self.prev_end_pos();
                    self.push_err(4313, format!("syntax error before position [{p}]."));
                }
                Some(EvalVal::rvalue(ExprType::Bool, None))
            }
            TokKind::Tilde => {
                self.bump();
                let v = self.parse_unary()?;
                if v.ty != ExprType::Int && v.ty != ExprType::Unknown {
                    let p = self.prev_end_pos();
                    self.push_err(4313, format!("syntax error before position [{p}]."));
                }
                let c = v.const_val.map(|x| (!(x as i64)) as f64);
                Some(EvalVal::rvalue(ExprType::Int, c))
            }
            TokKind::Plus => {
                self.bump();
                let v = self.parse_unary()?;
                if !matches!(v.ty, ExprType::Int | ExprType::Real | ExprType::Bool | ExprType::Unknown) {
                    let p = self.prev_end_pos();
                    self.push_err(4313, format!("syntax error before position [{p}]."));
                }
                Some(EvalVal::rvalue(if v.ty == ExprType::Bool { ExprType::Int } else { v.ty }, v.const_val))
            }
            TokKind::Minus => {
                self.bump();
                let v = self.parse_unary()?;
                if !matches!(v.ty, ExprType::Int | ExprType::Real | ExprType::Bool | ExprType::Unknown) {
                    let p = self.prev_end_pos();
                    self.push_err(4313, format!("syntax error before position [{p}]."));
                }
                let ty = if v.ty == ExprType::Bool { ExprType::Int } else { v.ty };
                Some(EvalVal::rvalue(ty, v.const_val.map(|x| -x)))
            }
            TokKind::LParen => {
                // Check Java-style primitive cast: `(int)expr` / `(float)expr`
                if self.pos + 2 < self.tokens.len() && self.tokens[self.pos + 2].kind == TokKind::RParen {
                    if let TokKind::Ident(ref cast_name) = self.tokens[self.pos + 1].kind {
                        if cast_name == "int" || cast_name == "float" || cast_name == "double" {
                            let target_ty = if cast_name == "int" { ExprType::Int } else { ExprType::Real };
                            self.pos += 3;
                            let v = self.parse_unary()?;
                            let c = v.const_val.map(|x| if target_ty == ExprType::Int { (x as i64) as f64 } else { x });
                            return Some(EvalVal::rvalue(target_ty, c));
                        }
                    }
                }
                self.parse_primary_and_postfix()
            }
            _ => self.parse_primary_and_postfix(),
        }
    }

    // Precedence 13: Primary + postfix `.member`, `[index]`, `(args...)`
    fn parse_primary_and_postfix(&mut self) -> Option<EvalVal> {
        let tok = self.bump()?;
        match tok.kind {
            TokKind::Int(v) => Some(EvalVal::rvalue(ExprType::Int, Some(v as f64))),
            TokKind::Real(v) => Some(EvalVal::rvalue(ExprType::Real, Some(v))),
            TokKind::Str(_) => Some(EvalVal::rvalue(ExprType::String, None)),
            TokKind::Bool(b) => Some(EvalVal::rvalue(ExprType::Bool, Some(if b { 1.0 } else { 0.0 }))),
            TokKind::Null => Some(EvalVal::rvalue(ExprType::Unknown, None)),
            TokKind::LParen => {
                let inner = self.parse_expr()?;
                if !self.eat(&TokKind::RParen) {
                    let p = self.cur_pos();
                    self.push_err(4313, format!("syntax error before position [{p}]."));
                    return None;
                }
                Some(EvalVal { is_var: inner.is_var, ..inner })
            }
            TokKind::Ident(first) => self.parse_ident_chain(first, tok.end),
            _ => {
                self.push_err(4313, format!("syntax error before position [{}].", tok.end));
                None
            }
        }
    }

    fn parse_ident_chain(&mut self, first: String, first_end: usize) -> Option<EvalVal> {
        // 1. Global Math function call: `abs(x)`, `sin(x)`, etc.
        if self.peek().is_some_and(|t| t.kind == TokKind::LParen) {
            return self.parse_math_call(&first);
        }

        // 2. `Math.PI`, `Math.E`, `Math.<method>(...)`
        if first == "Math" {
            if !self.eat(&TokKind::Dot) {
                self.push_err(4335, format!("undefined variable before position [{first_end}]."));
                return None;
            }
            let Some(TokKind::Ident(member)) = self.bump().map(|t| t.kind) else {
                let p = self.cur_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return None;
            };
            if self.peek().is_some_and(|t| t.kind == TokKind::LParen) {
                return self.parse_math_call(&member);
            }
            return match member.as_str() {
                "PI" => Some(EvalVal::rvalue(ExprType::Real, Some(std::f64::consts::PI))),
                "E" => Some(EvalVal::rvalue(ExprType::Real, Some(std::f64::consts::E))),
                _ => {
                    let p = self.prev_end_pos();
                    self.push_err(8060, format!("invalid method name before position [{p}]."));
                    None
                }
            };
        }

        // 3. `Sys.getInfoString(...)`, `Sys.getInfoInt(...)`
        if first == "Sys" {
            if !self.eat(&TokKind::Dot) {
                self.push_err(4335, format!("undefined variable before position [{first_end}]."));
                return None;
            }
            let Some(TokKind::Ident(method)) = self.bump().map(|t| t.kind) else {
                let p = self.cur_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return None;
            };
            return self.parse_sys_call(&method);
        }

        // 4. System constants (`CgpSystemConst.*`)
        if SYS_INFO_STRING_CONSTS.contains(&first.as_str()) {
            let mut v = EvalVal::rvalue(ExprType::String, None);
            v.sys_const_kind = Some(SysConstKind::StringInfo);
            return Some(v);
        }
        if SYS_INFO_INT_CONSTS.contains(&first.as_str()) {
            let mut v = EvalVal::rvalue(ExprType::Int, None);
            v.sys_const_kind = Some(SysConstKind::IntInfo);
            return Some(v);
        }

        // 5. Hierarchical variable name (`Folder.Sub.Var` / `TagDB.Folder.Var`) + array indexing + tag methods
        let mut path = first;
        let mut last_end = first_end;

        // Greedily consume `.ident` segments while they are NOT followed by `(` (which is a method call)
        while self.peek().is_some_and(|t| t.kind == TokKind::Dot) {
            // Look ahead: `. ident (` means method call on receiver `path`!
            if self.pos + 2 < self.tokens.len()
                && matches!(self.tokens[self.pos + 1].kind, TokKind::Ident(_))
                && self.tokens[self.pos + 2].kind == TokKind::LParen
            {
                break;
            }
            self.bump(); // consume '.'
            let Some(tok) = self.bump() else {
                let p = self.cur_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return None;
            };
            let TokKind::Ident(seg) = tok.kind else {
                self.push_err(4313, format!("syntax error before position [{}].", tok.end));
                return None;
            };
            path.push('.');
            path.push_str(&seg);
            last_end = tok.end;
        }

        // Resolve variable in symbol table
        let Some(var) = self.lookup_var(&path) else {
            self.push_err(4335, format!("undefined variable before position [{last_end}]."));
            return None;
        };
        let extra = self.lookup_extra(&path);

        // Variable property checks (`FUN_60ead465`)
        if let Some(ex) = extra {
            if ex.is_folder {
                self.push_err(4335, format!("undefined variable before position [{last_end}]."));
                return None;
            }
            if ex.is_remote_unreadable && var.data_type != ExprType::Array {
                self.push_err(
                    4351,
                    format!("Sharing property of remote variable used before position [{last_end}] must be Read or Read/Write."),
                );
            }
            if ex.is_block && !self.opts.allow_block {
                self.push_err(
                    4401,
                    format!("block variable used before position [{last_end}]. Block variables cannot be used in variable or expression fields."),
                );
            }
            if (ex.is_unsigned_32 || ex.array_elem_unsigned_32) && !self.opts.suppress_u32_warning {
                self.push_err(
                    4402,
                    format!("32-bit unsigned variable used before position [{last_end}]. Only the Numeric Display part can display a value of 32-bit unsigned range."),
                );
            }
            if self.opts.disallow_reference && ex.is_reference {
                self.push_err(
                    4317,
                    "requires a valid variable with the [Reference] property set to Disabled.",
                );
            }
            if self.opts.require_alarm_enabled && var.data_type != ExprType::Array && !ex.alarm_enabled {
                self.push_err(
                    2802,
                    "requires a valid variable with the [Alarm Group] property set to Enabled.",
                );
            }
        }

        let mut val = EvalVal {
            ty: var.data_type,
            const_val: None,
            is_var: true,
            var_name: Some(var.name.clone()),
            bit_width: if var.bit_width == 0 { 32 } else { var.bit_width },
            has_chain_or_index: path.contains('.'),
            sys_const_kind: None,
        };

        // Array subscript `Var[idx]` (`Error 8065`)
        if self.eat(&TokKind::LBracket) {
            let idx_val = self.parse_expr()?;
            if !self.eat(&TokKind::RBracket) {
                let p = self.cur_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return None;
            }
            let pos = self.prev_end_pos();
            if var.data_type != ExprType::Array && var.array_len.is_none() {
                self.push_err(8065, format!("invalid array index before position [{pos}]."));
                return None;
            }
            if !matches!(idx_val.ty, ExprType::Int | ExprType::Bool | ExprType::Unknown) {
                self.push_err(8065, format!("invalid array index before position [{pos}]."));
                return None;
            }
            if let Some(c) = idx_val.const_val {
                let iv = c as i64;
                let max_len = var.array_len.map(|l| l as i64);
                if iv < 0 || max_len.is_some_and(|m| iv >= m) {
                    self.push_err(8065, format!("invalid array index before position [{pos}]."));
                    return None;
                }
            }
            val.ty = extra
                .and_then(|e| e.array_elem_type)
                .unwrap_or(if var.data_type == ExprType::Array { ExprType::Int } else { var.data_type });
            val.has_chain_or_index = true;
        }

        // Optional postfix method call on tag: `.X(bit)`, `.XW(bit, val)`, `.getIntValue()`, `.getMax()`, etc.
        if self.eat(&TokKind::Dot) {
            let Some(TokKind::Ident(method)) = self.bump().map(|t| t.kind) else {
                let p = self.cur_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return None;
            };
            return self.parse_tag_method_call(val, &method);
        }

        Some(val)
    }

    fn parse_args(&mut self) -> Option<Vec<EvalVal>> {
        if !self.eat(&TokKind::LParen) {
            let p = self.cur_pos();
            self.push_err(4313, format!("syntax error before position [{p}]."));
            return None;
        }
        let mut args = Vec::new();
        if !self.eat(&TokKind::RParen) {
            loop {
                args.push(self.parse_expr()?);
                if self.eat(&TokKind::Comma) {
                    continue;
                }
                if self.eat(&TokKind::RParen) {
                    break;
                }
                let p = self.cur_pos();
                self.push_err(4313, format!("syntax error before position [{p}]."));
                return None;
            }
        }
        Some(args)
    }

    fn parse_math_call(&mut self, name: &str) -> Option<EvalVal> {
        let name_pos = self.prev_end_pos();
        let args = self.parse_args()?;
        let call_pos = self.prev_end_pos();
        let is_num = |t: ExprType| matches!(t, ExprType::Int | ExprType::Real | ExprType::Bool | ExprType::Unknown);

        match name {
            "random" => {
                if !args.is_empty() {
                    self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                    return None;
                }
                Some(EvalVal::rvalue(ExprType::Real, None))
            }
            "abs" => {
                if args.len() != 1 || !is_num(args[0].ty) {
                    self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                    return None;
                }
                let ty = if args[0].ty == ExprType::Bool { ExprType::Int } else { args[0].ty };
                Some(EvalVal::rvalue(ty, args[0].const_val.map(f64::abs)))
            }
            "max" | "min" => {
                if args.len() != 2 || !is_num(args[0].ty) || !is_num(args[1].ty) {
                    self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                    return None;
                }
                let ty = numeric_pair_type(args[0].ty, args[1].ty);
                let c = match (args[0].const_val, args[1].const_val) {
                    (Some(a), Some(b)) => Some(if name == "max" { a.max(b) } else { a.min(b) }),
                    _ => None,
                };
                Some(EvalVal::rvalue(ty, c))
            }
            "round" => {
                if args.len() != 1 || !is_num(args[0].ty) {
                    self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                    return None;
                }
                Some(EvalVal::rvalue(ExprType::Int, args[0].const_val.map(f64::round)))
            }
            "acos" | "asin" | "atan" | "ceil" | "cos" | "exp" | "floor" | "log" | "rint" | "sin" | "sqrt" | "tan" => {
                if args.len() != 1 || !is_num(args[0].ty) {
                    self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                    return None;
                }
                Some(EvalVal::rvalue(ExprType::Real, None))
            }
            "atan2" | "IEEEremainder" | "pow" => {
                if args.len() != 2 || !is_num(args[0].ty) || !is_num(args[1].ty) {
                    self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                    return None;
                }
                Some(EvalVal::rvalue(ExprType::Real, None))
            }
            _ => {
                self.push_err(8060, format!("invalid method name before position [{name_pos}]."));
                None
            }
        }
    }

    fn parse_sys_call(&mut self, method: &str) -> Option<EvalVal> {
        let name_pos = self.prev_end_pos();
        let args = self.parse_args()?;
        let call_pos = self.prev_end_pos();
        match method {
            "getInfoString" => {
                if args.len() != 1 || args[0].sys_const_kind != Some(SysConstKind::StringInfo) {
                    self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                    return None;
                }
                Some(EvalVal::rvalue(ExprType::String, None))
            }
            "getInfoInt" => {
                if args.len() != 1 || args[0].sys_const_kind != Some(SysConstKind::IntInfo) {
                    self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                    return None;
                }
                Some(EvalVal::rvalue(ExprType::Int, None))
            }
            _ => {
                self.push_err(8060, format!("invalid method name before position [{name_pos}]."));
                None
            }
        }
    }

    fn parse_tag_method_call(&mut self, recv: EvalVal, method: &str) -> Option<EvalVal> {
        let name_pos = self.prev_end_pos();
        let args = self.parse_args()?;
        let call_pos = self.prev_end_pos();

        match method {
            "X" | "XW" => {
                // `FUN_60eb02ec` + `FUN_60eadba4`: requires IntTag (`0x33`) with no `.` or `[` in receiver path
                if recv.ty != ExprType::Int || recv.has_chain_or_index {
                    self.push_err(8060, format!("invalid method name before position [{name_pos}]."));
                    return None;
                }
                let expected_argc = if method == "X" { 1 } else { 2 };
                if args.len() != expected_argc
                    || !matches!(args[0].ty, ExprType::Int | ExprType::Bool | ExprType::Unknown)
                    || (method == "XW" && !matches!(args[1].ty, ExprType::Bool | ExprType::Int | ExprType::Unknown))
                {
                    self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                    return None;
                }
                if let Some(bit_idx) = args[0].const_val {
                    let max_bit = if recv.bit_width <= 16 { 16.0 } else { 31.0 };
                    if bit_idx < 0.0 || bit_idx > max_bit {
                        self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                        return None;
                    }
                }
                Some(EvalVal::rvalue(
                    if method == "X" { ExprType::Bool } else { ExprType::Int },
                    None,
                ))
            }
            "getMax" | "getMin" => {
                if !matches!(recv.ty, ExprType::Int | ExprType::Real) {
                    self.push_err(8060, format!("invalid method name before position [{name_pos}]."));
                    return None;
                }
                if !args.is_empty() {
                    self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                    return None;
                }
                Some(EvalVal::rvalue(recv.ty, None))
            }
            "getIntValue" => {
                if !args.is_empty() {
                    self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                    return None;
                }
                Some(EvalVal::rvalue(ExprType::Int, None))
            }
            "getFloatValue" => {
                if !args.is_empty() {
                    self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                    return None;
                }
                Some(EvalVal::rvalue(ExprType::Real, None))
            }
            "getStringValue" => {
                if !args.is_empty() {
                    self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                    return None;
                }
                Some(EvalVal::rvalue(ExprType::String, None))
            }
            "write" => {
                if args.len() != 1 {
                    self.push_err(8061, format!("invalid method parameter before position [{call_pos}]."));
                    return None;
                }
                Some(EvalVal::rvalue(ExprType::Unknown, None))
            }
            _ => {
                self.push_err(8060, format!("invalid method name before position [{name_pos}]."));
                None
            }
        }
    }
}

fn numeric_pair_type(a: ExprType, b: ExprType) -> ExprType {
    match (a, b) {
        (ExprType::Int | ExprType::Bool, ExprType::Int | ExprType::Bool) => ExprType::Int,
        (ExprType::Real, ExprType::Int | ExprType::Bool | ExprType::Real)
        | (ExprType::Int | ExprType::Bool, ExprType::Real) => ExprType::Real,
        (ExprType::Unknown, x) | (x, ExprType::Unknown)
            if matches!(x, ExprType::Int | ExprType::Real | ExprType::Bool | ExprType::Unknown) =>
        {
            x
        }
        _ => ExprType::Unknown,
    }
}

// ---------------------------------------------------------------------------
// Unit tests covering all 20 ExprMgr.dll error codes and valid forms
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_vars() -> HashMap<String, VarInfo> {
        let mut m = HashMap::new();
        for v in [
            VarInfo { name: "Flag".into(), data_type: ExprType::Bool, array_len: None, is_read_only: false, bit_width: 1 },
            VarInfo { name: "Count".into(), data_type: ExprType::Int, array_len: None, is_read_only: false, bit_width: 16 },
            VarInfo { name: "DWord".into(), data_type: ExprType::Int, array_len: None, is_read_only: false, bit_width: 32 },
            VarInfo { name: "Temp".into(), data_type: ExprType::Real, array_len: None, is_read_only: false, bit_width: 32 },
            VarInfo { name: "Msg".into(), data_type: ExprType::String, array_len: None, is_read_only: false, bit_width: 0 },
            VarInfo { name: "Arr".into(), data_type: ExprType::Array, array_len: Some(10), is_read_only: false, bit_width: 16 },
            VarInfo { name: "Plant.Motor.Speed".into(), data_type: ExprType::Int, array_len: None, is_read_only: false, bit_width: 16 },
        ] {
            m.insert(v.name.clone(), v);
        }
        m
    }

    #[test]
    fn valid_expressions_pass() {
        let vars = sample_vars();
        assert!(validate_expression("Count + 10 * 2", Some(ExprType::Int), &vars).is_empty());
        assert!(validate_expression("(Count > 5) && Flag", Some(ExprType::Bool), &vars).is_empty());
        assert!(validate_expression("Count & 0xFF | (DWord >> 2)", Some(ExprType::Int), &vars).is_empty());
        assert!(validate_expression("Math.sin(Temp) + Math.PI", Some(ExprType::Real), &vars).is_empty());
        assert!(validate_expression("abs(Count) + max(Count, 5)", Some(ExprType::Int), &vars).is_empty());
        assert!(validate_expression("Count.X(15)", Some(ExprType::Bool), &vars).is_empty());
        assert!(validate_expression("DWord.X(31)", Some(ExprType::Bool), &vars).is_empty());
        assert!(validate_expression("Arr[0] + Arr[9]", Some(ExprType::Int), &vars).is_empty());
        assert!(validate_expression("Plant.Motor.Speed * 2", Some(ExprType::Int), &vars).is_empty());
        assert!(validate_expression("Sys.getInfoString(TARGET_NAME)", Some(ExprType::String), &vars).is_empty());
        assert!(validate_expression("Sys.getInfoInt(FREE_KBYTE_MAIN)", Some(ExprType::Int), &vars).is_empty());
        assert!(validate_expression("Flag ? Count : 0", Some(ExprType::Int), &vars).is_empty());
        assert!(validate_expression("Msg + \" ok\"", Some(ExprType::String), &vars).is_empty());
    }

    #[test]
    fn normalize_raw_links() {
        assert_eq!(
            normalize_raw_expr("{F,2:2.1,Plant}.{T,2:2.5,Speed} + 1"),
            "Plant.Speed + 1"
        );
    }

    #[test]
    fn error_4335_undefined_variable() {
        let vars = sample_vars();
        let errs = validate_expression("NoSuchVar + 1", Some(ExprType::Int), &vars);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].code, 4335);
        assert!(errs[0].message.contains("undefined variable before position ["));
    }

    #[test]
    fn error_8080_divide_and_mod_by_zero() {
        let vars = sample_vars();
        let e1 = validate_expression("Count / (2 - 2)", Some(ExprType::Int), &vars);
        assert_eq!(e1[0].code, 8080);
        let e2 = validate_expression("Count % 0", Some(ExprType::Int), &vars);
        assert_eq!(e2[0].code, 8080);
    }

    #[test]
    fn error_4313_syntax_and_strict_operators() {
        let vars = sample_vars();
        // Float modulo is syntax error 4313 in ExprMgr.dll (`FUN_60eaf048` case 6)
        assert_eq!(validate_expression("Temp % 2", None, &vars)[0].code, 4313);
        // Bitwise on Bool is 4313
        assert_eq!(validate_expression("Flag & Flag", None, &vars)[0].code, 4313);
        // Logical on Int is 4313
        assert_eq!(validate_expression("Count && Count", None, &vars)[0].code, 4313);
        // Unclosed paren
        assert_eq!(validate_expression("(Count + 1", None, &vars)[0].code, 4313);
    }

    #[test]
    fn error_8060_and_8061_methods_and_bit_access() {
        let vars = sample_vars();
        assert_eq!(validate_expression("Math.nope(1)", None, &vars)[0].code, 8060);
        assert_eq!(validate_expression("Count.badMethod()", None, &vars)[0].code, 8060);
        // Bit index 17 out of range for 16-bit Count
        assert_eq!(validate_expression("Count.X(17)", Some(ExprType::Bool), &vars)[0].code, 8061);
        // Chained `.X()` disallowed (`FUN_60eb02ec` FindOneOf(".["))
        assert_eq!(validate_expression("Plant.Motor.Speed.X(0)", Some(ExprType::Bool), &vars)[0].code, 8060);
        // Wrong Sys constant type
        assert_eq!(validate_expression("Sys.getInfoString(FREE_KBYTE_MAIN)", None, &vars)[0].code, 8061);
    }

    #[test]
    fn error_8065_array_index() {
        let vars = sample_vars();
        assert_eq!(validate_expression("Arr[10]", Some(ExprType::Int), &vars)[0].code, 8065);
        assert_eq!(validate_expression("Arr[-1]", Some(ExprType::Int), &vars)[0].code, 8065);
        assert_eq!(validate_expression("Count[0]", Some(ExprType::Int), &vars)[0].code, 8065);
    }

    #[test]
    fn error_4340_type_mismatch() {
        let vars = sample_vars();
        let errs = validate_expression("Msg", Some(ExprType::Int), &vars);
        assert_eq!(errs[0].code, 4340);
        assert_eq!(errs[0].message, "data type mismatch.");
    }

    #[test]
    fn extended_options_and_var_extras() {
        let vars = sample_vars();
        let mut extras = HashMap::new();
        extras.insert("DWord".into(), VarExtra { is_unsigned_32: true, ..Default::default() });
        extras.insert("Count".into(), VarExtra { is_block: true, is_reference: true, is_remote_unreadable: true, ..Default::default() });

        // 4402 warning
        let w = validate_expression_with_options("DWord", Some(ExprType::Int), &vars, &extras, &ExprOptions::default());
        assert_eq!(w[0].code, 4402);
        assert!(w[0].is_warning());

        // 4351, 4401, 4317, 2802
        let opts = ExprOptions { disallow_reference: true, require_alarm_enabled: true, ..Default::default() };
        let e = validate_expression_with_options("Count", Some(ExprType::Int), &vars, &extras, &opts);
        let codes: Vec<u32> = e.iter().map(|x| x.code).collect();
        assert!(codes.contains(&4351));
        assert!(codes.contains(&4401));
        assert!(codes.contains(&4317));
        assert!(codes.contains(&2802));

        // 1125 IP, 4311 number only, 2715 range, 2709 max len, 4336 require var, 4310 placeholder
        let ip_e = validate_expression_with_options("999.1.1.1", None, &vars, &extras, &ExprOptions { require_ip: true, ..Default::default() });
        assert_eq!(ip_e[0].code, 1125);
        let num_e = validate_expression_with_options("abc", None, &vars, &extras, &ExprOptions { require_number_only: true, ..Default::default() });
        assert_eq!(num_e[0].code, 4311);
        let rng_e = validate_expression_with_options("150", Some(ExprType::Int), &vars, &extras, &ExprOptions { require_number_only: true, int_range: Some((0, 100)), ..Default::default() });
        assert_eq!(rng_e[0].code, 2715);
        let len_e = validate_expression_with_options("\"abcdef\"", Some(ExprType::String), &vars, &extras, &ExprOptions { max_len: Some(4), ..Default::default() });
        assert_eq!(len_e[0].code, 2709);
        let var_e = validate_expression_with_options("42", Some(ExprType::Int), &vars, &extras, &ExprOptions { require_variable: true, ..Default::default() });
        assert_eq!(var_e[0].code, 4336);
        let ph_e = validate_expression_with_options("$Unbound$", Some(ExprType::Int), &vars, &extras, &ExprOptions { allow_placeholders: true, ..Default::default() });
        assert_eq!(ph_e[0].code, 4310);
        assert!(ph_e[0].message.contains("placeholders"));
    }

    #[test]
    fn extract_identifiers_finds_vars_and_excludes_builtins() {
        let ids = extract_identifiers(
            "Math.sin(Temp) + abs(Count) + Plant.Motor.Speed.getIntValue() + Arr[Idx + 1] + Count.X(3) + Sys.getInfoInt(FREE_KBYTE_MAIN) + (int)Math.PI",
        );
        assert_eq!(ids, vec!["Temp", "Count", "Plant.Motor.Speed", "Arr", "Idx"]);

        let raw_ids = extract_identifiers("{F,2:1.1,MyController}.{T,2:1.5,RunFlag} && !true");
        assert_eq!(raw_ids, vec!["MyController.RunFlag"]);
    }
}
