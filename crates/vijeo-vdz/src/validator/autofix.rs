//! Actionable diagnostic fix suggestions (`diagnose_from_result`) and safe variable rename
//! impact analysis (`preview_variable_rename`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::Path;

use serde::{Deserialize, Serialize};
use vijeo_core::{BuildMessage, BuildResult, MessageSeverity, VijeoError, VijeoResult};

use crate::actions;
use crate::screens;
use crate::swx;
use crate::tagdb::TagDb;
use crate::usage;

type Cfb = cfb::CompoundFile<Cursor<Vec<u8>>>;

/// An actionable remediation suggestion paired with a Vijeo-Designer 6.3 diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixSuggestion {
    pub code: Option<u32>,
    /// `"error"` or `"warning"`.
    pub severity: String,
    pub context: Option<String>,
    pub message: String,
    /// Machine-readable diagnostic category (e.g. `"unresolved_variable"`, `"unsupported_backlight_color"`).
    pub kind: String,
    /// Human-readable actionable fix guidance.
    pub suggestion: String,
    /// Suggested `vijeo-mcp` tool name to apply the fix, when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_tool: Option<String>,
    /// Closest matching candidate identifiers (e.g. TagDB variables within Levenshtein distance <= 3,
    /// or valid panel names/IDs for `2008`/`2010`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<String>,
}

/// Full diagnostic report with actionable remediation suggestions for every diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnoseReport {
    pub errors: u32,
    pub warnings: u32,
    pub duration_ms: u64,
    pub suggestions: Vec<FixSuggestion>,
}

/// Impact analysis for renaming a variable from `old_name` to `new_name`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameImpactReport {
    pub old_name: String,
    pub new_name: String,
    pub valid_new_name: bool,
    pub collision: bool,
    /// All reference locations across TagDB, panels/widgets/expressions, actions, alarms, recipes, logs, and scripts.
    pub references: Vec<String>,
    /// Explanatory notes (naming rule violations, collisions, missing `old_name`, indirect pattern hints).
    pub notes: Vec<String>,
}

fn open_project(path: &Path) -> VijeoResult<Cfb> {
    let is_swx = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("swxcf"));
    if is_swx {
        swx::open_swx(path)
    } else {
        swx::open_vdz(path)
    }
}

/// Computes classic Levenshtein edit distance (case-insensitive ASCII/Unicode chars).
pub fn levenshtein_ci(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.to_lowercase().chars().collect();
    let b_chars: Vec<char> = b.to_lowercase().chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();
    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }
    let mut prev: Vec<usize> = (0..=n).collect();
    let mut curr = vec![0usize; n + 1];
    for i in 1..=m {
        curr[0] = i;
        for j in 1..=n {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            curr[j] = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[n]
}

/// Returns up to `max_results` closest variable names within `max_dist` (sorted by distance, then name).
pub fn top_variable_candidates(needle: &str, all_vars: &[String], max_dist: usize, max_results: usize) -> Vec<String> {
    if needle.is_empty() || all_vars.is_empty() {
        return Vec::new();
    }
    let needle_leaf = needle.rsplit('.').next().unwrap_or(needle);
    let mut scored: Vec<(usize, &str)> = Vec::new();
    for v in all_vars {
        let d_full = levenshtein_ci(needle, v);
        let v_leaf = v.rsplit('.').next().unwrap_or(v.as_str());
        let d_leaf = levenshtein_ci(needle_leaf, v_leaf);
        let d = d_full.min(d_leaf);
        if d <= max_dist {
            scored.push((d, v.as_str()));
        }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    scored.dedup_by(|a, b| a.1 == b.1);
    scored.into_iter().take(max_results).map(|(_, s)| s.to_owned()).collect()
}

/// Best-effort loader for all user variable names and panel labels from a `.vdz`/`.SwxCF`.
fn load_project_symbols(path: &Path) -> (Vec<String>, Vec<String>) {
    let Ok(mut cfb) = open_project(path) else {
        return (Vec::new(), Vec::new());
    };
    let mut var_names = BTreeSet::new();
    if let (Some(t), Some(ns)) = (swx::stream(&mut cfb, "/Services/TagDatabase"), swx::stream(&mut cfb, "/Services/NameServer")) {
        if let Ok(mut db) = TagDb::parse(t, ns) {
            for idx in 0..db.targets {
                if db.select(idx).is_ok() {
                    for v in &db.vars {
                        if !v.system {
                            var_names.insert(v.name.clone());
                        }
                    }
                }
            }
        }
    }

    let mut panel_labels = BTreeSet::new();
    let all_streams: BTreeMap<String, Vec<u8>> = swx::all_streams(&mut cfb)
        .into_iter()
        .map(|(p, b)| (p.replace('\\', "/"), b))
        .collect();
    for s in screens::screens(&all_streams) {
        panel_labels.insert(format!("P{}: {}", s.id, s.name));
    }

    (var_names.into_iter().collect(), panel_labels.into_iter().collect())
}

/// Best-effort extraction of an unresolved identifier token from a Feedback Zone message text.
fn extract_missing_ident(text: &str) -> Option<String> {
    // Pattern 1: quoted or bracketed identifier in custom/script messages: `'Foo'` or `"Foo"` or `«Foo»`
    for (open, close) in [('«', '»'), ('\'', '\''), ('"', '"')] {
        if let Some(start) = text.find(open) {
            let rest = &text[start + open.len_utf8()..];
            if let Some(end) = rest.find(close) {
                let tok = rest[..end].trim();
                if !tok.is_empty() && tok.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.')) {
                    return Some(tok.to_owned());
                }
            }
        }
    }
    // Pattern 2: `[Panel] [Obj] [Prop]` -> try last bracketed segment if it looks like an identifier
    let mut brackets = Vec::new();
    let mut rest = text;
    while let Some(s) = rest.find('[') {
        rest = &rest[s + 1..];
        if let Some(e) = rest.find(']') {
            brackets.push(rest[..e].trim());
            rest = &rest[e + 1..];
        } else {
            break;
        }
    }
    brackets
        .iter()
        .rev()
        .find(|b| !b.is_empty() && b.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.')))
        .map(|s| (*s).to_owned())
}

fn suggest_for_message(msg: &BuildMessage, all_vars: &[String], all_panels: &[String]) -> FixSuggestion {
    let severity = match msg.severity {
        MessageSeverity::Error => "error",
        MessageSeverity::Warning => "warning",
    }
    .to_owned();

    let (kind, suggestion, suggested_tool, candidates) = match msg.code {
        Some(4310) | Some(4335) => {
            let needle = extract_missing_ident(&msg.text).unwrap_or_default();
            let cands = top_variable_candidates(&needle, all_vars, 3, 3);
            let sugg = if cands.is_empty() {
                "Variable or expression reference could not be resolved in TagDatabase. Create the missing variable or update the widget/action expression.".to_owned()
            } else {
                format!(
                    "Unresolved variable reference. Did you mean one of: {}? Otherwise create the missing variable in TagDatabase.",
                    cands.join(", ")
                )
            };
            ("unresolved_variable", sugg, Some("vdz_variable_add".to_owned()), cands)
        }
        Some(4336) => (
            "missing_variable",
            "Property requires a valid variable binding. Assign an existing TagDatabase variable to this widget/action/trigger property.".to_owned(),
            Some("vdz_variable_list".to_owned()),
            Vec::new(),
        ),
        Some(2841) | Some(2842) => (
            "unsupported_backlight_color",
            "The selected target hardware model does not support Backlight Color control (or the chosen color ID). Remove the Backlight Color action or switch to a target model with multi-color backlight support.".to_owned(),
            Some("target_config_set".to_owned()),
            Vec::new(),
        ),
        Some(1125) => {
            if msg.severity == MessageSeverity::Warning {
                (
                    "empty_target_ip",
                    "Target Ethernet IP Address is empty (0.0.0.0). Configure a valid static IPv4 address using target_config_set to avoid losing network connectivity.".to_owned(),
                    Some("target_config_set".to_owned()),
                    Vec::new(),
                )
            } else {
                (
                    "invalid_ip_address",
                    "Invalid IPv4 address or overlapping ETH1/ETH2 subnets. Set a valid non-overlapping IPv4 address and subnet mask via target_config_set.".to_owned(),
                    Some("target_config_set".to_owned()),
                    Vec::new(),
                )
            }
        }
        Some(1126) => (
            "invalid_network_setting",
            "Subnet Mask or Default Gateway is invalid or outside the target subnet. Set Gateway to 0.0.0.0 or an IPv4 address within the target subnet via target_config_set.".to_owned(),
            Some("target_config_set".to_owned()),
            Vec::new(),
        ),
        Some(1331) => (
            "missing_equipment_address",
            "I/O driver equipment is missing its Equipment Address (e.g. PLC IP address is 0.0.0.0). Configure the equipment IP/address using target_config_set.".to_owned(),
            Some("target_config_set".to_owned()),
            Vec::new(),
        ),
        Some(2131) => (
            "download_security_disabled",
            "Download Security is disabled. Enable Target Security and grant download permission to at least one security group to protect the HMI against unauthorized downloads.".to_owned(),
            Some("vdz_subsystems_edit".to_owned()),
            Vec::new(),
        ),
        Some(2133) => (
            "runtime_ethernet_download_enabled",
            "Target allows Ethernet download and upload at run time without security. Disable 'Allow Ethernet Download & Upload at Run Time' or enable Target Security.".to_owned(),
            Some("target_config_set".to_owned()),
            Vec::new(),
        ),
        Some(2111) => (
            "empty_panel",
            "Panel has no graphical objects or actions. Add content to the panel or delete it if unused.".to_owned(),
            Some("vdz_panel_delete".to_owned()),
            Vec::new(),
        ),
        Some(4340) => (
            "expression_type_mismatch",
            "Expression data type mismatch. Ensure operands and return type match the property's expected type (e.g. INT/REAL/BOOL/STRING) and avoid mixing incompatible types.".to_owned(),
            None,
            Vec::new(),
        ),
        Some(4313) => (
            "expression_syntax_error",
            "Expression syntax error (or '%' modulo applied to a non-integer). Check operator precedence, parentheses, and integer operand types.".to_owned(),
            None,
            Vec::new(),
        ),
        Some(8060) => (
            "invalid_method_name",
            "Unknown or unsupported method name in expression (e.g. '.X()'/'XW()' only apply to plain INT tags without struct/array path). Verify method name against Vijeo MathMethodDefine.xml.".to_owned(),
            None,
            Vec::new(),
        ),
        Some(8061) => (
            "invalid_method_param",
            "Invalid method argument or bit index out of range in expression (valid bit index is 0..15 for 16-bit INT or 0..31 for 32-bit DINT). Adjust the argument to the valid range.".to_owned(),
            None,
            Vec::new(),
        ),
        Some(8065) => (
            "invalid_array_index",
            "Array index is out of bounds or non-integer. Use an integer index within 0..(array_len - 1).".to_owned(),
            None,
            Vec::new(),
        ),
        Some(8080) => (
            "divide_by_zero",
            "Constant division or modulo by zero detected in expression. Replace the zero divisor with a non-zero value or guard against zero.".to_owned(),
            None,
            Vec::new(),
        ),
        Some(2008) | Some(2010) => {
            let cands: Vec<String> = all_panels.iter().take(10).cloned().collect();
            let sugg = if cands.is_empty() {
                "Invalid panel/popup or InitialPanelID reference. Update the target PanelID to an existing panel.".to_owned()
            } else {
                format!("Invalid panel/popup reference. Valid panels in this project: {}.", cands.join(", "))
            };
            ("invalid_panel_reference", sugg, Some("vdz_panel_list".to_owned()), cands)
        }
        Some(2003) => (
            "naming_convention",
            "Identifier violates Vijeo naming rules (must start with an ASCII letter, contain only ASCII letters/digits/'_', not be a reserved word, and be unique case-insensitively).".to_owned(),
            Some("vdz_variable_edit".to_owned()),
            Vec::new(),
        ),
        Some(1110) => (
            "invalid_selection",
            "Invalid variable property selection (e.g. internal UDINT variable or missing/nonexistent Scan Group on an external variable). Change data type or assign a valid Scan Group.".to_owned(),
            Some("vdz_variable_edit".to_owned()),
            Vec::new(),
        ),
        Some(1392) => (
            "unlogged_trend_variable",
            "TrendGraph channel references a variable without a Logging Group. Assign a Data Logging group to the variable via vdz_variable_edit.".to_owned(),
            Some("vdz_variable_edit".to_owned()),
            Vec::new(),
        ),
        Some(4330) => (
            "invalid_device_address",
            "Malformed or incompatible PLC device address. Verify IEC/Modbus address syntax (e.g. %MW10, %M0, 40001) and register width.".to_owned(),
            Some("vdz_variable_edit".to_owned()),
            Vec::new(),
        ),
        _ => (
            "general_diagnostic",
            "Review the diagnostic context and message in Vijeo-Designer 6.3 documentation or inspect the referenced object.".to_owned(),
            None,
            Vec::new(),
        ),
    };

    FixSuggestion {
        code: msg.code,
        severity,
        context: msg.context.clone(),
        message: msg.text.clone(),
        kind: kind.to_owned(),
        suggestion,
        suggested_tool,
        candidates,
    }
}

/// Maps every [`BuildMessage`] in `result` to an actionable [`FixSuggestion`], enriching
/// unresolved variables with Levenshtein candidates and panel errors with valid panel IDs
/// loaded best-effort from `path`.
pub fn diagnose_from_result(path: &Path, result: &BuildResult) -> DiagnoseReport {
    let (all_vars, all_panels) = load_project_symbols(path);
    let suggestions = result
        .messages
        .iter()
        .map(|m| suggest_for_message(m, &all_vars, &all_panels))
        .collect();

    DiagnoseReport {
        errors: result.errors.max(0) as u32,
        warnings: result.warnings.max(0) as u32,
        duration_ms: result.duration_ms,
        suggestions,
    }
}

/// Checks whether `name` is a valid Vijeo-Designer 6.3 variable identifier (possibly dotted `Folder.Var`).
pub fn is_valid_vijeo_var_name(name: &str) -> Result<(), String> {
    vijeo_core::validate::vijeo_var_name(name).map_err(|e| e.to_string())
}

/// Performs a safe offline blast-radius preview for renaming variable `old_name` to `new_name`.
pub fn preview_variable_rename(path: &Path, old_name: &str, new_name: &str) -> VijeoResult<RenameImpactReport> {
    let mut cfb = open_project(path)?;
    let mut notes = Vec::new();

    let valid_new_name = match is_valid_vijeo_var_name(new_name) {
        Ok(()) => true,
        Err(reason) => {
            notes.push(reason);
            false
        }
    };

    let tagdb_bytes = swx::stream(&mut cfb, "/Services/TagDatabase")
        .ok_or_else(|| VijeoError::Internal("Project does not contain /Services/TagDatabase".to_owned()))?;
    let ns_bytes = swx::stream(&mut cfb, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("Project does not contain /Services/NameServer".to_owned()))?;
    let mut db = TagDb::parse(tagdb_bytes, ns_bytes)?;

    let targets = swx::read_targets(&mut cfb, None);
    let all_streams: Vec<(String, Vec<u8>)> = swx::all_streams(&mut cfb)
        .into_iter()
        .map(|(p, b)| (p.replace('\\', "/"), b))
        .collect();

    let mut found_old = false;
    let mut collision = false;
    let mut references = BTreeSet::new();

    for (idx, target) in targets.iter().enumerate() {
        if idx >= db.targets || db.select(idx).is_err() {
            continue;
        }
        if db.vars.iter().any(|v| v.name.eq_ignore_ascii_case(old_name)) {
            found_old = true;
            references.insert(format!("{} › TagDatabase › {}", target.name, old_name));
        }
        if db.vars.iter().any(|v| v.name.eq_ignore_ascii_case(new_name)) && !old_name.eq_ignore_ascii_case(new_name) {
            collision = true;
            notes.push(format!(
                "Target '{}' already defines a variable colliding (case-insensitively) with '{}'.",
                target.name, new_name
            ));
        }

        let prefix = format!("/Targets/{}/", target.storage);
        let target_streams: Vec<(String, Vec<u8>)> = all_streams
            .iter()
            .filter(|(p, _)| p.starts_with(&prefix))
            .cloned()
            .collect();

        // 1. Structural & expression references via `usage::scan` (widgets, expressions, actions, alarms, recipes, logs)
        let u = usage::scan(&db, &target_streams);
        let dot_prefix = format!("{old_name}.");
        for (var, locs) in &u.references {
            if var.eq_ignore_ascii_case(old_name) || var.to_ascii_lowercase().starts_with(&dot_prefix.to_ascii_lowercase()) {
                for loc in locs {
                    references.insert(format!("{} › {}", target.name, loc));
                }
            }
        }

        // 2. Script source references (word-boundary scan)
        let stream_map: BTreeMap<String, Vec<u8>> = target_streams.into_iter().collect();
        for script in actions::extract_scripts(&stream_map) {
            if contains_identifier(&script.source, old_name) {
                references.insert(format!("{} › Script › {}", target.name, script.location));
            }
        }
    }

    if !found_old {
        notes.push(format!("Variable '{old_name}' was not found in TagDatabase."));
    }
    if old_name.eq_ignore_ascii_case(new_name) {
        notes.push("old_name and new_name differ only in casing (or are identical).".to_owned());
    }

    Ok(RenameImpactReport {
        old_name: old_name.to_owned(),
        new_name: new_name.to_owned(),
        valid_new_name,
        collision,
        references: references.into_iter().collect(),
        notes,
    })
}

/// Checks if `source` contains `ident` bounded by non-identifier characters.
fn contains_identifier(source: &str, ident: &str) -> bool {
    if ident.is_empty() {
        return false;
    }
    let bytes = source.as_bytes();
    let mut start = 0;
    while let Some(pos) = source[start..].find(ident) {
        let abs = start + pos;
        let before_ok = abs == 0 || !is_ident_byte(bytes[abs - 1]);
        let after = abs + ident.len();
        let after_ok = after == bytes.len() || !is_ident_byte(bytes[after]);
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corpus_vdz(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus")
            .join(name)
    }

    #[test]
    fn levenshtein_and_candidates_match_closest_vars() {
        assert_eq!(levenshtein_ci("Temp_SP", "Temp_SP"), 0);
        assert_eq!(levenshtein_ci("Temp_SP", "temp_sp"), 0);
        assert_eq!(levenshtein_ci("Temp_SP", "Temp_PV"), 2);
        assert_eq!(levenshtein_ci("MotorRun", "Motor_Run"), 1);

        let vars = vec![
            "Folder.Motor_Run".to_owned(),
            "Folder.Motor_Stop".to_owned(),
            "Folder.Pump_Speed".to_owned(),
            "Alarm_Active".to_owned(),
        ];
        let cands = top_variable_candidates("MotorRun", &vars, 3, 3);
        assert_eq!(cands.first().map(String::as_str), Some("Folder.Motor_Run"));
        assert!(!cands.contains(&"Alarm_Active".to_owned()));
    }

    #[test]
    fn diagnose_maps_all_key_error_and_warning_codes() {
        let result = BuildResult {
            errors: 5,
            warnings: 3,
            duration_ms: 12,
            messages: vec![
                BuildMessage {
                    severity: MessageSeverity::Error,
                    code: Some(4335),
                    context: Some("T1 - HMI".to_owned()),
                    text: "[Panel1] [NumDisp] [Value] undefined variable before position [1].".to_owned(),
                },
                BuildMessage {
                    severity: MessageSeverity::Error,
                    code: Some(2841),
                    context: Some("T1 - HMI".to_owned()),
                    text: "[Actions][Conditional][Actions][Backlight Color] Target does not support Backlight Color control.".to_owned(),
                },
                BuildMessage {
                    severity: MessageSeverity::Error,
                    code: Some(1331),
                    context: Some("T1 - I/O".to_owned()),
                    text: "[Driver] [PLC1] requires Equipment Address.".to_owned(),
                },
                BuildMessage {
                    severity: MessageSeverity::Error,
                    code: Some(8080),
                    context: Some("T1 - HMI".to_owned()),
                    text: "[Panel1] [Obj] [Expr] attempt to divide by zero before position [5].".to_owned(),
                },
                BuildMessage {
                    severity: MessageSeverity::Error,
                    code: Some(8061),
                    context: Some("T1 - HMI".to_owned()),
                    text: "[Panel1] [Obj] [Expr] invalid method parameter before position [9].".to_owned(),
                },
                BuildMessage {
                    severity: MessageSeverity::Warning,
                    code: Some(1125),
                    context: Some("Target - T1".to_owned()),
                    text: "[Target] [T1] [Target IP Address] IP Address is empty. You may lose connection with this network port".to_owned(),
                },
                BuildMessage {
                    severity: MessageSeverity::Warning,
                    code: Some(2131),
                    context: Some("T1 - HMI".to_owned()),
                    text: "Enable Download Security to reduce unauthorized access to the target machine.".to_owned(),
                },
                BuildMessage {
                    severity: MessageSeverity::Warning,
                    code: Some(2111),
                    context: Some("T1 - HMI".to_owned()),
                    text: "[Target] [T1] [Panel1] Panel is empty.".to_owned(),
                },
            ],
            output: Vec::new(),
            output_note: None,
            notes: Vec::new(),
        };

        let report = diagnose_from_result(Path::new("nonexistent.vdz"), &result);
        assert_eq!(report.errors, 5);
        assert_eq!(report.warnings, 3);
        assert_eq!(report.suggestions.len(), 8);
        assert_eq!(report.suggestions[0].kind, "unresolved_variable");
        assert_eq!(report.suggestions[1].kind, "unsupported_backlight_color");
        assert_eq!(report.suggestions[2].kind, "missing_equipment_address");
        assert_eq!(report.suggestions[2].suggested_tool.as_deref(), Some("target_config_set"));
        assert_eq!(report.suggestions[3].kind, "divide_by_zero");
        assert_eq!(report.suggestions[4].kind, "invalid_method_param");
        assert_eq!(report.suggestions[5].kind, "empty_target_ip");
        assert_eq!(report.suggestions[6].kind, "download_security_disabled");
        assert_eq!(report.suggestions[7].kind, "empty_panel");
    }

    #[test]
    fn variable_name_validation_catches_reserved_and_invalid() {
        assert!(is_valid_vijeo_var_name("Motor_01").is_ok());
        assert!(is_valid_vijeo_var_name("Area1.Motor_01").is_ok());
        assert!(is_valid_vijeo_var_name("").is_err());
        assert!(is_valid_vijeo_var_name("123Bad").is_err());
        assert!(is_valid_vijeo_var_name("int").is_err());
        assert!(is_valid_vijeo_var_name("Area.HMI").is_err());
        assert!(is_valid_vijeo_var_name("Bad Name").is_err());
    }

    #[test]
    fn preview_variable_rename_detects_invalid_and_collision_on_corpus() {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return;
        }
        // Invalid new name (reserved word)
        let r = preview_variable_rename(&p, "NoSuchVar", "while").unwrap();
        assert!(!r.valid_new_name);
        assert!(!r.collision);
        assert!(r.notes.iter().any(|n| n.contains("reserved word")));
        assert!(r.notes.iter().any(|n| n.contains("was not found")));

        // Valid rename of an existing variable in McpAlarmas.vdz
        let (vars, _) = load_project_symbols(&p);
        if let Some(first) = vars.first() {
            let r2 = preview_variable_rename(&p, first, "SafeRenamedVar_01").unwrap();
            assert!(r2.valid_new_name);
            assert!(!r2.collision);
            assert!(!r2.references.is_empty());

            // Collision against another existing variable
            if let Some(second) = vars.get(1) {
                let r3 = preview_variable_rename(&p, first, second).unwrap();
                assert!(r3.collision);
            }
        }
    }
}
