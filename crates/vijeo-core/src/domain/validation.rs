use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{default_true, BuildMessage, BuildResult, MessageSeverity};

/// Result of validating an XML file against the installation's `public.xsd`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct XmlValidation {
    pub path: PathBuf,
    pub schema: PathBuf,
    /// No errors (warnings do not count) and well-formed.
    pub valid: bool,
    pub errors: usize,
    pub warnings: usize,
    /// The XML is not well-formed: validation stopped at this point.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fatal: Option<String>,
    /// All errors and warnings grouped by message (the same issue repeats across objects).
    pub summary: Vec<XmlIssueGroup>,
    /// First issues, in file order.
    pub issues: Vec<XmlIssue>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct XmlIssue {
    pub severity: MessageSeverity,
    pub line: u32,
    pub column: u32,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct XmlIssueGroup {
    pub severity: MessageSeverity,
    pub message: String,
    pub count: usize,
    pub first_line: u32,
}

/// A script checked by `script_lint`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ScriptLint {
    pub target: String,
    /// Location (`GraphicalPanels › Panel «Start» › Action 1 › Script`), or `script` for a standalone snippet.
    pub location: String,
    /// `ScriptType` from the XML (`WindowScript`, `GlobalActionScript`…).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_type: Option<String>,
    pub lines: usize,
    /// Result from Vijeo's script compiler: `true` compiles, `false` does not (errors in `issues`), absent
    /// if it could not be checked (see `compiler_note`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compiles: Option<bool>,
    /// Why it was not checked with the compiler (uses objects the MCP does not yet describe to it, or compiler could not be launched).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compiler_note: Option<String>,
    pub issues: Vec<ScriptIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ScriptIssue {
    pub severity: MessageSeverity,
    /// 1-based line and column within the script.
    pub line: u32,
    pub column: u32,
    pub message: String,
}

// ---------------------------------------------------------------- offline static validation (.vdz / .SwxCF)

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ValidationDiagnostic {
    pub severity: DiagnosticSeverity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<u32>,
    pub rule: String,
    pub target: String,
    pub location: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ValidationReport {
    pub valid: bool,
    pub errors: usize,
    pub warnings: usize,
    pub info: usize,
    pub targets_checked: Vec<String>,
    pub diagnostics: Vec<ValidationDiagnostic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ValidateOptions {
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default = "default_true")]
    pub include_unused: bool,
    #[serde(default = "default_true")]
    pub include_scripts: bool,
}

impl Default for ValidateOptions {
    fn default() -> Self {
        Self { target: None, include_unused: true, include_scripts: true }
    }
}

/// Normalized diagnostic entry used in [`DiagnosticDiff`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct DiagnosticItem {
    /// `"error"` or `"warning"`.
    pub severity: String,
    pub code: Option<u32>,
    pub context: Option<String>,
    pub text: String,
}

impl DiagnosticItem {
    pub fn from_build_message(m: &BuildMessage) -> Self {
        Self {
            severity: severity_str(m.severity).to_owned(),
            code: m.code,
            context: m.context.clone(),
            text: m.text.clone(),
        }
    }
}

/// Before/after diagnostic delta between two [`BuildResult`] values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiagnosticDiff {
    pub before_errors: u32,
    pub after_errors: u32,
    pub before_warnings: u32,
    pub after_warnings: u32,
    /// Diagnostics newly introduced (respecting multiset multiplicity).
    pub added: Vec<DiagnosticItem>,
    /// Diagnostics resolved (respecting multiset multiplicity).
    pub resolved: Vec<DiagnosticItem>,
    /// Number of diagnostics present in both `before` and `after`.
    pub unchanged_count: usize,
    /// `true` if at least one new `"error"` diagnostic was introduced.
    pub regression: bool,
}

fn severity_str(sev: MessageSeverity) -> &'static str {
    match sev {
        MessageSeverity::Error => "error",
        MessageSeverity::Warning => "warning",
    }
}

/// Computes a multiset diff on `(severity, code, context, text)` between `before` and `after`,
/// so duplicate diagnostics (e.g. `Error 2841` × 2) are accounted for accurately.
pub fn diff_build_results(before: &BuildResult, after: &BuildResult) -> DiagnosticDiff {
    let mut before_counts: BTreeMap<DiagnosticItem, usize> = BTreeMap::new();
    for m in &before.messages {
        *before_counts.entry(DiagnosticItem::from_build_message(m)).or_insert(0) += 1;
    }

    let mut after_counts: BTreeMap<DiagnosticItem, usize> = BTreeMap::new();
    for m in &after.messages {
        *after_counts.entry(DiagnosticItem::from_build_message(m)).or_insert(0) += 1;
    }

    let mut added = Vec::new();
    let mut resolved = Vec::new();
    let mut unchanged_count = 0usize;

    for (item, &b_cnt) in &before_counts {
        let a_cnt = after_counts.get(item).copied().unwrap_or(0);
        unchanged_count += b_cnt.min(a_cnt);
        if b_cnt > a_cnt {
            for _ in 0..(b_cnt - a_cnt) {
                resolved.push(item.clone());
            }
        }
    }

    for (item, &a_cnt) in &after_counts {
        let b_cnt = before_counts.get(item).copied().unwrap_or(0);
        if a_cnt > b_cnt {
            for _ in 0..(a_cnt - b_cnt) {
                added.push(item.clone());
            }
        }
    }

    let regression = added.iter().any(|d| d.severity == "error");

    DiagnosticDiff {
        before_errors: before.errors.max(0) as u32,
        after_errors: after.errors.max(0) as u32,
        before_warnings: before.warnings.max(0) as u32,
        after_warnings: after.warnings.max(0) as u32,
        added,
        resolved,
        unchanged_count,
        regression,
    }
}
