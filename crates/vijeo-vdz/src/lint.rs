//! Static analysis of Vijeo scripts (Java, script help §18.3-18.4), without compiling.
//!
//! Checks for common mistakes documented in the help and issues rejected by Vijeo's validator:
//! - basic syntax: unclosed quotes and comments, mismatched parentheses, brackets, and braces;
//! - `Var.method()` calls on variables that do not exist in the target (or with wrong casing: scripts are
//!   case-sensitive), suggesting the closest matching variable;
//! - methods not belonging to Vijeo variables, `X`/`XW` on non-integer types, unknown `Sys` methods;
//! - using a Vijeo variable directly in an expression (without `getIntValue()`, etc.) or shadowing it with a
//!   local variable;
//! - `float x = 0.5;` without `(float)` and leading-dot decimals like `.5`.
//!
//! Non-variable project objects (equipment, alarm groups, popup windows, etc.) are recognized by name and
//! skipped as variables; those with a script type (`LPopupWindow`, `LAlarmGroup`, `LRecipe`, `LPanel`,
//! `LProtocol`, `LVideo`) are passed to the Vijeo compiler.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use vijeo_core::{MessageSeverity, ScriptIssue};

/// Variable methods (help §18.9.1.6 + ScriptEngine table).
pub const VARIABLE_METHODS: [&str; 22] = [
    "ack",
    "add",
    "continueDisplay",
    "enableScaling",
    "flushToStorage",
    "getIntValue",
    "getIntValues",
    "getFloatValue",
    "getFloatValues",
    "getMax",
    "getMin",
    "getSize",
    "getStringValue",
    "isDataQualityGood",
    "sendData",
    "setLabel",
    "setMinMaxValues",
    "toString",
    "trigger",
    "write",
    "X",
    "XW",
];

/// `Sys` methods (help §18.9.1, System Methods + ScriptEngine table).
const SYS_METHODS: [&str; 27] = [
    "beep",
    "clearAllDataLoggingInMemory",
    "clearBiometricSwitch",
    "computeMD5byData",
    "computeMD5byString",
    "controllerStart",
    "controllerStop",
    "createProcess",
    "dataLoggingFlushAll",
    "exitRuntime",
    "flushAllDataLogging",
    "getInfoInt",
    "getInfoString",
    "getLastFieldRequested",
    "getLastFieldUpdated",
    "getTemperature",
    "isPlatform",
    "login",
    "logout",
    "removeProcess",
    "setDate",
    "setTargetIPAddress",
    "setTime",
    "systemWindowShow",
    "validateUser",
    "vibrationOff",
    "vibrationOn",
];

/// `Sys` constants (`CgpSystemConst` / `MathMethodDefine.xml`). `Sys.INFO_*` constants are also accepted.
const SYS_FIELDS: [&str; 32] = [
    "HMI",
    "PROEVIEW",
    "WEBGATE",
    "IP_ADDRESS_1",
    "IP_ADDRESS_2",
    "SUBNET_MASK",
    "SUBNET_MASK_1",
    "SUBNET_MASK_2",
    "DEFAULT_GTWY",
    "DEFAULT_GTWY_1",
    "DEFAULT_GTWY_2",
    "MAC_ADDRESS_1",
    "MAC_ADDRESS_2",
    "DNS_ADDRESS_1",
    "DNS_ADDRESS_2",
    "BUILD_NUM",
    "VERSION_NUM",
    "PROJECT_NAME",
    "TARGET_NAME",
    "TARGET_TYPE",
    "TOTAL_DRAM_USAGE",
    "FREE_KBYTE_MAIN",
    "FREE_KBYTE_SECONDARY",
    "FREE_KBYTE_OPTIONAL",
    "APPLICATION_BUILD_DATE",
    "APPLICATION_BUILD_TIME",
    "HMI_APPLICATION_CHECKSUM",
    "STATION_NUMBER",
    "DRAM",
    "MAIN",
    "SECONDARY",
    "OPTIONAL",
];

const INTEGER_TYPES: [&str; 5] = ["INT", "UINT", "DINT", "UDINT", "Integer"];

/// Java classes and runtime global objects that are not variables.
const GLOBALS: [&str; 18] = [
    "Math",
    "Sys",
    "String",
    "StringBuffer",
    "Integer",
    "Float",
    "Double",
    "Long",
    "Short",
    "Byte",
    "Boolean",
    "Character",
    "Object",
    "DiagBuffer",
    "Sound",
    "TextFile",
    "System",
    "Thread",
];

const PRIMITIVES: [&str; 8] = ["int", "long", "short", "byte", "float", "double", "boolean", "char"];

const KEYWORDS: [&str; 30] = [
    "if", "else", "for", "while", "do", "switch", "case", "default", "break", "continue", "return", "new", "null", "true", "false", "this", "try", "catch",
    "finally", "throw", "instanceof", "final", "static", "void", "class", "public", "private", "import", "package", "integer",
];

/// Known target symbols used to lint its scripts.
#[derive(Debug, Default, Clone)]
pub struct Context {
    /// Full name (`Folder.Var`, `Struct.Member`) → data type.
    vars: BTreeMap<String, String>,
    /// Preserve array element types and explicit HMI limits when a TagDb is available.
    write_targets: BTreeMap<String, crate::validator::numeric::Target>,
    /// Lowercase name → canonical name.
    lower: BTreeMap<String, String>,
    /// Variable folders, lowercased.
    folders: BTreeSet<String>,
    /// Other target names (panels, objects, equipment, alarm groups, etc.), lowercased.
    objects: BTreeSet<String>,
    /// Target objects with a ScriptEngine type (`name` → `LPopupWindow`, `LAlarmGroup`, `LRecipe`, etc.).
    typed_objects: BTreeMap<String, String>,
}

impl Context {
    pub fn add_variable(&mut self, name: &str, data_type: &str) {
        let parts: Vec<&str> = name.split('.').collect();
        for k in 1..parts.len() {
            self.folders.insert(parts[..k].join(".").to_lowercase());
        }
        self.lower.insert(name.to_lowercase(), name.to_owned());
        self.write_targets.remove(name);
        self.vars.insert(name.to_owned(), data_type.to_owned());
    }

    pub fn add_object(&mut self, name: &str) {
        self.objects.insert(name.to_lowercase());
    }

    /// Registers a target object with its `ScriptEngine.dll` type (`LPopupWindow`, `LAlarmGroup`, `LAlarm`,
    /// `LRecipe`, `LPanel`, `LProtocol`, `LVideo`) so the compiler can validate calls on it.
    pub fn add_typed_object(&mut self, name: &str, script_type: &str) {
        self.objects.insert(name.to_lowercase());
        self.typed_objects.insert(name.to_owned(), script_type.to_owned());
    }

    /// Returns the context's typed objects ready to pass to `script::compile_with_objects` / `compile_batch`.
    pub fn compiler_objects(&self) -> Vec<crate::script::ObjectSymbol> {
        self.typed_objects.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    /// Builds a lint context directly from `TagDb` (without exporting `.vxml`):
    /// includes variables (simple, system, and structure members) and alarm groups (`LAlarmGroup`).
    pub fn from_tagdb(db: &crate::tagdb::TagDb) -> Self {
        let mut ctx = Self::default();
        for v in &db.vars {
            let code = v.props.iter().find(|p| p.id == crate::tagdb::prop::TYPE).and_then(crate::tagdb::Prop::int);
            let dtype = db.data_type_name(code);
            ctx.add_variable(&v.name, &dtype);
            if let Some(target) = crate::validator::writes::resolver(db)(&v.name) {
                ctx.write_targets.insert(v.name.clone(), target);
            }
            let struct_ty = code.and_then(|c| db.types.iter().find(|t| t.key == c));
            if let Some(ty) = struct_ty.filter(|t| !t.members.is_empty()) {
                for (_, mname, mcode) in &ty.members {
                    let mtype = db.data_type_name(Some(*mcode));
                    let member = format!("{}.{mname}", v.name);
                    ctx.add_variable(&member, &mtype);
                    if let Some(target) = crate::validator::writes::resolver(db)(&member) {
                        ctx.write_targets.insert(member, target);
                    }
                }
            } else {
                for e in db.elements(v) {
                    let ename = e
                        .props
                        .iter()
                        .find(|p| p.id == crate::tagdb::prop::NAME)
                        .and_then(crate::tagdb::Prop::int)
                        .and_then(|id| db.names.name(id))
                        .map(str::to_owned)
                        .unwrap_or_else(|| e.index.to_string());
                    let ecode = e.props.iter().find(|p| p.id == crate::tagdb::prop::TYPE).and_then(crate::tagdb::Prop::int);
                    let etype = db.data_type_name(ecode);
                    ctx.add_variable(&format!("{}.{ename}", v.name), &etype);
                }
            }
        }
        if let Some(alarm_groups) = db.groups.get("alarm") {
            for name in alarm_groups.values() {
                ctx.add_typed_object(name, "LAlarmGroup");
            }
        }
        ctx
    }

    fn has_typed_object(&self, name: &str) -> bool {
        self.typed_objects.contains_key(name) || self.typed_objects.keys().any(|k| k.eq_ignore_ascii_case(name))
    }

    /// Variable with the closest name (small edit distance), used for suggestions.
    fn closest(&self, name: &str) -> Option<&str> {
        let want = name.to_lowercase();
        let limit = (want.chars().count() / 3).clamp(1, 3);
        self.lower.iter().map(|(l, real)| (edit_distance(&want, l), real)).filter(|(d, _)| *d <= limit).min_by_key(|(d, _)| *d).map(|(_, r)| r.as_str())
    }
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > 3 {
        return usize::MAX;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Ident,
    Number,
    Str,
    Punct(char),
}

#[derive(Debug, Clone)]
struct Tok {
    kind: Kind,
    text: String,
    line: u32,
    col: u32,
}

impl Tok {
    fn is(&self, c: char) -> bool {
        self.kind == Kind::Punct(c)
    }
    fn ident(&self) -> Option<&str> {
        (self.kind == Kind::Ident).then_some(self.text.as_str())
    }
}

struct Out(Vec<ScriptIssue>);

impl Out {
    fn push(&mut self, severity: MessageSeverity, line: u32, col: u32, message: impl Into<String>) {
        let i = ScriptIssue { severity, line, column: col, message: message.into() };
        if !self.0.contains(&i) {
            self.0.push(i);
        }
    }
    fn error(&mut self, t: &Tok, m: impl Into<String>) {
        self.push(MessageSeverity::Error, t.line, t.col, m);
    }
    fn warning(&mut self, t: &Tok, m: impl Into<String>) {
        self.push(MessageSeverity::Warning, t.line, t.col, m);
    }
}

/// Tokenizes the script, stripping comments. Lexical errors (unclosed quotes or comments) are pushed to `out`.
fn lex(src: &str, out: &mut Out, verbatim: bool) -> Vec<Tok> {
    let chars: Vec<char> = src.chars().collect();
    let mut toks = Vec::new();
    let (mut i, mut line, mut col) = (0usize, 1u32, 1u32);
    let advance = |i: &mut usize, line: &mut u32, col: &mut u32, c: char| {
        *i += 1;
        if c == '\n' {
            *line += 1;
            *col = 1;
        } else {
            *col += 1;
        }
    };
    while i < chars.len() {
        let c = chars[i];
        let (l0, c0, start) = (line, col, i);
        let next = chars.get(i + 1).copied();
        if c.is_whitespace() {
            advance(&mut i, &mut line, &mut col, c);
        } else if c == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                let d = chars[i];
                advance(&mut i, &mut line, &mut col, d);
            }
        } else if c == '/' && next == Some('*') {
            advance(&mut i, &mut line, &mut col, c);
            advance(&mut i, &mut line, &mut col, '*');
            let mut closed = false;
            while i < chars.len() {
                if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    advance(&mut i, &mut line, &mut col, '*');
                    advance(&mut i, &mut line, &mut col, '/');
                    closed = true;
                    break;
                }
                let d = chars[i];
                advance(&mut i, &mut line, &mut col, d);
            }
            if !closed {
                out.push(MessageSeverity::Error, l0, c0, "unclosed /* comment");
            }
        } else if c == '"' || c == '\'' {
            advance(&mut i, &mut line, &mut col, c);
            let mut text = String::new();
            let mut closed = false;
            while i < chars.len() && chars[i] != '\n' {
                let d = chars[i];
                advance(&mut i, &mut line, &mut col, d);
                if d == '\\' {
                    if let Some(&e) = chars.get(i) {
                        text.push(e);
                        advance(&mut i, &mut line, &mut col, e);
                    }
                } else if d == c {
                    closed = true;
                    break;
                } else {
                    text.push(d);
                }
            }
            if !closed {
                out.push(
                    MessageSeverity::Error,
                    l0,
                    c0,
                    if c == '"' {
                        "unclosed string literal (missing closing double quote on the same line)"
                    } else {
                        "unclosed character literal (missing closing single quote)"
                    },
                );
            }
            if verbatim {
                // Retain quotes and escapes for source/compiled comparison.
                text = chars[start..i].iter().collect();
            }
            toks.push(Tok { kind: Kind::Str, text, line: l0, col: c0 });
        } else if c.is_ascii_digit() || (c == '.' && next.is_some_and(|n| n.is_ascii_digit())) {
            let mut text = String::new();
            while i < chars.len() {
                let d = chars[i];
                let exp_sign = (d == '+' || d == '-') && text.ends_with(['e', 'E']) && !text.starts_with("0x");
                if d.is_ascii_alphanumeric() || d == '.' || d == '_' || exp_sign {
                    text.push(d);
                    advance(&mut i, &mut line, &mut col, d);
                } else {
                    break;
                }
            }
            toks.push(Tok { kind: Kind::Number, text, line: l0, col: c0 });
        } else if c.is_alphabetic() || c == '_' || c == '$' {
            let mut text = String::new();
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$') {
                let d = chars[i];
                text.push(d);
                advance(&mut i, &mut line, &mut col, d);
            }
            toks.push(Tok { kind: Kind::Ident, text, line: l0, col: c0 });
        } else {
            toks.push(Tok { kind: Kind::Punct(c), text: c.to_string(), line: l0, col: c0 });
            advance(&mut i, &mut line, &mut col, c);
        }
    }
    toks
}

/// Preserve literal spelling and distinguish ++/-- from adjacent unary operators.
pub(crate) fn comparison_tokens(src: &str) -> Option<Vec<String>> {
    positioned_tokens(src).map(|(words, _)| words)
}

type PositionedTokens = (Vec<String>, Vec<(u32, u32)>);

pub(crate) fn positioned_tokens(src: &str) -> Option<PositionedTokens> {
    let mut out = Out(Vec::new());
    let tokens = lex(src, &mut out, true);
    if !out.0.is_empty() { return None; }
    check_brackets(&tokens, &mut out);
    if !out.0.is_empty() { return None; }
    let mut iter = tokens.into_iter().peekable();
    let mut result = Vec::new();
    let mut positions = Vec::new();
    while let Some(mut t) = iter.next() {
        positions.push((t.line, t.col));
        if (t.is('+') || t.is('-')) && iter.peek().is_some_and(|n| n.kind == t.kind && n.line == t.line && n.col == t.col + 1) {
            t.text.push_str(&iter.next().unwrap().text);
        }
        result.push(t.text);
    }
    Some((result, positions))
}

fn check_brackets(toks: &[Tok], out: &mut Out) {
    let mut stack: Vec<&Tok> = Vec::new();
    for t in toks {
        let Kind::Punct(c) = t.kind else { continue };
        match c {
            '(' | '[' | '{' => stack.push(t),
            ')' | ']' | '}' => {
                let open = match c {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                match stack.pop() {
                    Some(o) if o.is(open) => {}
                    Some(o) => {
                        out.error(t, format!("«{c}» does not close «{}» from line {}", o.text, o.line));
                        return;
                    }
                    None => {
                        out.error(t, format!("«{c}» has no matching «{open}»"));
                        return;
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(o) = stack.last() {
        out.error(o, format!("unclosed «{}»", o.text));
    }
}

/// A dotted name (`Folder.Var[3].method`): its identifier parts (without indices) and the following token.
struct Chain<'a> {
    parts: Vec<&'a Tok>,
    next: Option<&'a Tok>,
    end: usize,
}

/// Skips a `[ … ]` index expression starting at `i` and returns the next token index.
fn skip_index(toks: &[Tok], mut i: usize) -> usize {
    let mut depth = 0;
    while i < toks.len() {
        if toks[i].is('[') {
            depth += 1;
        } else if toks[i].is(']') {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    i
}

fn chain_at(toks: &[Tok], start: usize) -> Chain<'_> {
    let mut parts = vec![&toks[start]];
    let mut i = start + 1;
    loop {
        if toks.get(i).is_some_and(|t| t.is('[')) {
            i = skip_index(toks, i);
        }
        match (toks.get(i), toks.get(i + 1)) {
            (Some(d), Some(n)) if d.is('.') && n.kind == Kind::Ident => {
                parts.push(n);
                i += 2;
            }
            _ => break,
        }
    }
    Chain { parts, next: toks.get(i), end: i }
}

fn join(parts: &[&Tok]) -> String {
    parts.iter().map(|t| t.text.as_str()).collect::<Vec<_>>().join(".")
}

/// Declared local variables (`int a, b = 0;`, `String s;`, `for (int i = 0; …)`).
fn locals(toks: &[Tok], ctx: &Context, out: &mut Out) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let is_type = |t: &Tok| t.ident().is_some_and(|s| PRIMITIVES.contains(&s) || matches!(s, "String" | "StringBuffer" | "Object" | "integer"));
    let declare = |t: &Tok, found: &mut BTreeSet<String>, out: &mut Out| {
        if ctx.vars.contains_key(&t.text) {
            out.error(t, format!("a local variable cannot have the same name as Vijeo variable «{}»", t.text));
        }
        found.insert(t.text.clone());
    };
    let mut i = 0;
    while i + 1 < toks.len() {
        // `int[] a`, `char f[]`.
        let mut j = i + 1;
        if is_type(&toks[i]) {
            while toks.get(j).is_some_and(|t| t.is('[')) && toks.get(j + 1).is_some_and(|t| t.is(']')) {
                j += 2;
            }
        }
        let named = toks.get(j).is_some_and(|t| t.kind == Kind::Ident && !KEYWORDS.contains(&t.text.as_str()));
        let after_ok = toks.get(j + 1).is_some_and(|t| t.is('=') || t.is(';') || t.is(',') || t.is('[') || t.is(')'));
        if is_type(&toks[i]) && named && after_ok {
            declare(&toks[j], &mut found, out);
            // Additional comma-separated names up to `;`, outside parentheses.
            let mut depth = 0i32;
            let mut k = j + 1;
            while k < toks.len() && !(depth == 0 && toks[k].is(';')) {
                let t = &toks[k];
                if t.is('(') || t.is('[') || t.is('{') {
                    depth += 1;
                } else if t.is(')') || t.is(']') || t.is('}') {
                    depth -= 1;
                    if depth < 0 {
                        break;
                    }
                } else if depth == 0 && t.is(',') && toks.get(k + 1).is_some_and(|n| n.kind == Kind::Ident) {
                    declare(&toks[k + 1], &mut found, out);
                }
                k += 1;
            }
            i = j + 1;
        } else {
            i += 1;
        }
    }
    found
}

/// `float x = 0.5;`: in scripts, decimal literals are `double` and require a `(float)` cast.
fn check_float_literals(toks: &[Tok], out: &mut Out) {
    for w in toks.windows(4) {
        if w[0].ident() == Some("float") && w[1].kind == Kind::Ident && w[2].is('=') && w[3].kind == Kind::Number {
            let n = w[3].text.to_ascii_lowercase();
            if (n.contains('.') || n.contains('e')) && !n.ends_with('f') {
                out.error(&w[3], format!("{} is a double literal: write (float){} or {}f", w[3].text, w[3].text, w[3].text));
            }
        }
    }
    for t in toks {
        if t.kind == Kind::Number && t.text.starts_with('.') {
            out.warning(t, format!("write 0{} (Vijeo does not accept decimals starting with a dot)", t.text));
        }
    }
}

/// Runtime classes that the MCP compiler (`script.rs`) does not yet describe to the engine.
const NOT_COMPILABLE: [&str; 2] = ["Object", "Thread"];

/// Vijeo compiler result for a script, used by `script_lint`.
pub struct CompilerCheck {
    /// `Some(true)` compiles; `Some(false)` fails to compile; `None` could not be checked.
    pub compiles: Option<bool>,
    /// Reason why compilation was skipped or unavailable, if applicable.
    pub note: Option<String>,
    /// Compiler errors and warnings not already reported on that line by the static linter.
    pub issues: Vec<ScriptIssue>,
}

/// Full result of linting a script offline (pure-Rust static rules + compiler if available).
#[derive(Debug, Clone)]
pub struct LintOutcome {
    pub compiles: Option<bool>,
    pub compiler_note: Option<String>,
    pub issues: Vec<ScriptIssue>,
}

/// Merges the compiler output (`compiled`) with the static linter output (`own`) for a script.
///
/// - If the script references names unknown to the MCP compiler (project objects without a known type or
///   undescribed classes), the compiler result is unreliable and none of its errors are emitted.
/// - Otherwise, emits the first compiler error per line (subsequent ones are usually cascades: «Foo»,
///   «Foo.write», «write»…), unless the static linter already reported an error on that line, plus all warnings.
pub fn merge_compiler(own: &[ScriptIssue], compiled: &crate::script::Compiled, ctx: &Context) -> CompilerCheck {
    let unknown: BTreeSet<String> = compiled.errors.iter().filter(|m| m.code == 8020 || m.code == 8016).filter_map(|m| quoted(&m.message)).filter(|n| !compilable(n, ctx)).collect();
    if !unknown.is_empty() {
        let names: Vec<&str> = unknown.iter().map(String::as_str).collect();
        return CompilerCheck {
            compiles: None,
            note: Some(format!(
                "not compiled: uses {}, which the MCP compiler does not yet know about (project objects without a declared type); checked with static rules only",
                names.join(", ")
            )),
            issues: Vec::new(),
        };
    }
    let own_error_lines: BTreeSet<u32> = own.iter().filter(|i| i.severity == MessageSeverity::Error).map(|i| i.line).collect();
    let mut issues = Vec::new();
    let mut lines = BTreeSet::new();
    let mut errors: Vec<&crate::script::Message> = compiled.errors.iter().collect();
    errors.sort_by_key(|m| (m.line, m.column));
    for m in errors {
        if own_error_lines.contains(&m.line) || !lines.insert(m.line) {
            continue;
        }
        issues.push(ScriptIssue { severity: MessageSeverity::Error, line: m.line, column: m.column, message: format!("{} (Vijeo compiler, {})", m.message, m.code) });
    }
    for m in &compiled.warnings {
        let i = ScriptIssue { severity: MessageSeverity::Warning, line: m.line, column: m.column, message: format!("{} (Vijeo compiler, {})", m.message, m.code) };
        if !issues.contains(&i) {
            issues.push(i);
        }
    }
    let compiles = compiled.compiled.is_some() && compiled.errors.is_empty();
    CompilerCheck { compiles: Some(compiles), note: None, issues }
}

/// Lints a list of scripts offline: always runs `lint::lint` (pure Rust) and, if `frame_dir` contains
/// `ScriptEngine.dll`, compiles them in a single call to the persistent worker (passing `symbols` and the typed
/// objects from `ctx`). If `frame_dir` is `None` or lacks `ScriptEngine.dll`, falls back to pure-Rust mode without failing.
pub fn lint_scripts_offline(
    scripts: &[String],
    ctx: &Context,
    symbols: &[crate::script::Symbol],
    frame_dir: Option<&Path>,
) -> Vec<LintOutcome> {
    if scripts.is_empty() {
        return Vec::new();
    }
    let compiled_res = match frame_dir.filter(|d| crate::script::is_available(d)) {
        Some(dir) => {
            let sources: Vec<String> = scripts.iter().map(|s| crate::script::normalize(s)).collect();
            let objs = ctx.compiler_objects();
            Some(crate::script::compile_with_objects(dir, symbols, &objs, &sources))
        }
        None => None,
    };
    scripts
        .iter()
        .enumerate()
        .map(|(i, code)| {
            let mut issues = lint(code, ctx);
            let (compiles, compiler_note) = match &compiled_res {
                Some(Ok(results)) => {
                    let check = merge_compiler(&issues, &results[i], ctx);
                    issues.extend(check.issues);
                    issues.sort_by_key(|x| (x.line, x.column));
                    (check.compiles, check.note)
                }
                Some(Err(e)) => (None, Some(format!("could not run the Vijeo compiler: {e}"))),
                None => (None, Some("checked with pure Rust static rules only (without ScriptEngine.dll)".to_owned())),
            };
            LintOutcome { compiles, compiler_note, issues }
        })
        .collect()
}

/// Single-script convenience wrapper around [`lint_scripts_offline`].
pub fn lint_script_offline(
    src: &str,
    ctx: &Context,
    symbols: &[crate::script::Symbol],
    frame_dir: Option<&Path>,
) -> LintOutcome {
    let list = [src.to_owned()];
    lint_scripts_offline(&list, ctx, symbols, frame_dir).pop().unwrap_or(LintOutcome {
        compiles: None,
        compiler_note: None,
        issues: Vec::new(),
    })
}

/// Extracts the quoted identifier from a compiler message (`Undeclared method "write"`).
fn quoted(msg: &str) -> Option<String> {
    let a = msg.find('"')?;
    let b = msg[a + 1..].find('"')?;
    Some(msg[a + 1..a + 1 + b].to_owned())
}

/// Whether a name rejected by the compiler is a real error: it is not if it is (or starts with) a project
/// object not declared with a type to the compiler, or an undescribed runtime class.
fn compilable(name: &str, ctx: &Context) -> bool {
    let root = name.split('.').next().unwrap_or(name);
    if NOT_COMPILABLE.contains(&root) {
        return false;
    }
    if root == "Sys" {
        let rest = name[root.len()..].trim_start_matches('.');
        return rest.is_empty() || SYS_METHODS.contains(&rest) || SYS_FIELDS.contains(&rest) || rest.starts_with("INFO_");
    }
    if ctx.has_typed_object(root) {
        return true;
    }
    let lower = root.to_lowercase();
    let is_var = ctx.lower.contains_key(&lower) || ctx.folders.contains(&lower);
    is_var || !ctx.objects.contains(&lower)
}

/// Lints a script. Positions refer to `src` (1-based line and column).
pub fn lint(src: &str, ctx: &Context) -> Vec<ScriptIssue> {
    use crate::validator::{catalog::Severity, writes};
    let mut issues = lint_base(src, ctx);
    let resolve = |name: &str| ctx.write_targets.get(name).copied().or_else(|| ctx.vars.get(name).and_then(|s| writes::scalar(s)));
    writes::script(src, false, &resolve, &mut |line, column, level, code, msg| {
        let severity = if level == Severity::Error { MessageSeverity::Error } else { MessageSeverity::Warning };
        issues.push(ScriptIssue { severity, line, column, message: format!("[{code}] {msg}") });
    });
    issues
}

pub(crate) fn lint_base(src: &str, ctx: &Context) -> Vec<ScriptIssue> {
    let mut out = Out(Vec::new());
    let toks = lex(src, &mut out, false);
    check_brackets(&toks, &mut out);
    check_float_literals(&toks, &mut out);
    let locals = locals(&toks, ctx, &mut out);
    let mut i = 0;
    while i < toks.len() {
        let t = &toks[i];
        let starts_chain = t.kind == Kind::Ident && !(i > 0 && toks[i - 1].is('.')) && !KEYWORDS.contains(&t.text.as_str()) && !PRIMITIVES.contains(&t.text.as_str());
        if !starts_chain {
            i += 1;
            continue;
        }
        let c = chain_at(&toks, i);
        i = c.end.max(i + 1);
        let first = c.parts[0].text.as_str();
        // Declaration (`String s`) or local variable: not a Vijeo variable.
        if locals.contains(first) || c.next.is_some_and(|n| n.kind == Kind::Ident) {
            continue;
        }
        let call = c.next.is_some_and(|n| n.is('('));
        if call && c.parts.len() == 1 {
            continue; // standalone function call or constructor
        }
        let (receiver, method) = if call { (&c.parts[..c.parts.len() - 1], Some(*c.parts.last().unwrap())) } else { (&c.parts[..], None) };
        let name = join(receiver);
        if GLOBALS.contains(&first) {
            if first == "Sys" && receiver.len() == 1 {
                if let Some(m) = method.filter(|m| !SYS_METHODS.contains(&m.text.as_str())) {
                    out.warning(m, format!("Sys.{} is not a documented Vijeo Sys method", m.text));
                }
            }
            continue;
        }
        if let Some(ty) = ctx.vars.get(&name) {
            match method {
                Some(m) => check_method(m, &name, ty, &mut out),
                None => out.error(c.parts[0], format!("Vijeo variable «{name}» cannot be used directly in an expression: use {name}.getIntValue(), getFloatValue(), or getStringValue()")),
            }
            continue;
        }
        if let Some(real) = ctx.lower.get(&name.to_lowercase()) {
            out.error(c.parts[0], format!("«{name}»: scripts are case-sensitive; the variable is named «{real}»"));
            continue;
        }
        // A prefix that is a variable: `Var.method.something` or a non-existent structure member.
        if let Some(k) = (1..receiver.len()).rev().find(|&k| ctx.vars.contains_key(&join(&receiver[..k]))) {
            let var = join(&receiver[..k]);
            out.error(receiver[k], format!("«{}» is not a member of variable «{var}»", receiver[k].text));
            continue;
        }
        let looks_like_variable = method.is_some_and(|m| VARIABLE_METHODS.iter().any(|v| v.eq_ignore_ascii_case(&m.text)));
        let in_folder = receiver.len() > 1 && ctx.folders.contains(&join(&receiver[..receiver.len() - 1]).to_lowercase());
        let known_object = ctx.objects.contains(&name.to_lowercase()) || ctx.objects.contains(&first.to_lowercase());
        if known_object && !in_folder {
            continue;
        }
        if looks_like_variable || in_folder {
            let hint = ctx.closest(&name).map(|s| format!(" Did you mean «{s}»?")).unwrap_or_default();
            out.error(c.parts[0], format!("«{name}» is neither a target variable nor a local script variable.{hint}"));
        }
    }
    out.0.sort_by_key(|i| (i.line, i.column));
    out.0
}

fn check_method(m: &Tok, var: &str, ty: &str, out: &mut Out) {
    let name = m.text.as_str();
    if !VARIABLE_METHODS.contains(&name) {
        match VARIABLE_METHODS.iter().find(|v| v.eq_ignore_ascii_case(name)) {
            Some(real) => out.error(m, format!("«{name}»: scripts are case-sensitive; the method is «{real}»")),
            None => out.error(m, format!("«{name}» is not a Vijeo variable method ({})", VARIABLE_METHODS.join(", "))),
        }
        return;
    }
    let block = ty.to_ascii_lowercase().starts_with("block");
    if (name == "X" || name == "XW" && crate::validator::writes::scalar(ty).is_none()) && !INTEGER_TYPES.contains(&ty) && !block {
        out.warning(m, format!("{name}() is for bits of integer variables, but «{var}» is {ty}"));
    }
    if matches!(name, "getIntValues" | "getFloatValues" | "getSize" | "sendData") && !block && !ty.is_empty() {
        out.warning(m, format!("{name}() is for block variables, but «{var}» is {ty}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Context {
        let mut c = Context::default();
        for (n, t) in [("HMI_Local_SET", "INT"), ("Ctl.Sec", "INT"), ("Ctl.Run", "BOOL"), ("Temp", "REAL"), ("Auth", "Authorization"), ("Auth.UserName", "STRING")] {
            c.add_variable(n, t);
        }
        c.add_object("ModbusEquipment01");
        c.add_typed_object("PopupWindow1", "LPopupWindow");
        c
    }

    fn msgs(src: &str) -> Vec<String> {
        lint(src, &ctx()).into_iter().map(|i| format!("{}:{} {}", i.line, i.column, i.message)).collect()
    }

    #[test]
    fn clean_script_has_no_issues() {
        let src = r#"//-------------------------------------
// Description: "quotes" in comment
int x = 0, y;
float f = (float)0.5;
String s = "Ctl.Bad.write(1)";
x = Ctl.Sec.getIntValue();
if (x <= 10) { HMI_Local_SET.write(x + 1); }
for (int i = 0; i < 3; i++) { y = i; }
Temp.write(Math.sin(90));
ModbusEquipment01.openConfig();
PopupWindow1.open();
Sys.setTime(Ctl.Sec.getIntValue());
Sys.vibrationOn();
Sys.getInfoString(IP_ADDRESS_1);
Auth.UserName.getStringValue();
HMI_Local_SET.XW(3, true);
"#;
        assert_eq!(msgs(src), Vec::<String>::new());
    }

    #[test]
    fn finds_unknown_and_miscased_variables() {
        let m = msgs("HMI_Local_SEt.write(1);\nCtl.Secs.getIntValue();\nCtl.Run.getintvalue();\nMotor.write(1);");
        assert_eq!(m.len(), 4, "{m:?}");
        assert!(m[0].starts_with("1:1 ") && m[0].contains("is named «HMI_Local_SET»"), "{}", m[0]);
        assert!(m[1].starts_with("2:1 ") && m[1].contains("Did you mean «Ctl.Sec»?"), "{}", m[1]);
        assert!(m[2].starts_with("3:9 ") && m[2].contains("the method is «getIntValue»"), "{}", m[2]);
        assert!(m[3].contains("«Motor» is neither a target variable"), "{}", m[3]);
    }

    #[test]
    fn finds_direct_use_and_bad_members() {
        let m = msgs("int a = 0;\nif (HMI_Local_SET == 1) { a = 1; }\nAuth.Password.getStringValue();\nTemp.X(1);");
        assert_eq!(m.len(), 3, "{m:?}");
        assert!(m[0].starts_with("2:5 ") && m[0].contains("cannot be used directly"));
        assert!(m[1].starts_with("3:6 ") && m[1].contains("is not a member of variable «Auth»"));
        assert!(m[2].starts_with("4:6 ") && m[2].contains("bits of integer variables"));
    }

    #[test]
    fn finds_syntax_problems() {
        assert!(msgs("if (a { b(); }")[0].contains("unclosed «(»"));
        assert!(msgs("x = (a]; ")[0].contains("does not close"));
        assert!(msgs("String s = \"abc;\nint b;")[0].contains("unclosed string literal"));
        assert!(msgs("/* hello")[0].contains("unclosed /* comment"));
        assert!(msgs("int a = 0; }")[0].contains("no matching «{»"));
        let m = msgs("float f = 0.5;\ndouble d = .25;");
        assert!(m[0].contains("(float)0.5"), "{m:?}");
        assert!(m[1].contains("write 0.25"), "{m:?}");
        assert!(msgs("Sys.reboot();")[0].contains("not a documented Vijeo Sys method"));
        assert!(msgs("int Temp = 0;")[0].contains("cannot have the same name as Vijeo variable"));
    }

    #[test]
    fn array_indices_are_skipped() {
        let mut c = ctx();
        c.add_variable("Arr", "INT");
        assert!(lint("int k = 2;\nArr[k].write(Arr[0].getIntValue());", &c).is_empty());
    }

    #[test]
    fn offline_lint_falls_back_to_pure_rust_without_script_engine() {
        let c = ctx();
        let r = lint_script_offline("HMI_Local_SEt.write(1);", &c, &[], None);
        assert_eq!(r.compiles, None);
        assert!(r.compiler_note.as_deref().is_some_and(|n| n.contains("Rust")));
        assert_eq!(r.issues.len(), 1);
        assert!(r.issues[0].message.contains("HMI_Local_SET"));
    }
}
