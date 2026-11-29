//! Multiset diagnostic diffing for transactional edits and before/after build comparisons.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use vijeo_core::{BuildMessage, BuildResult, MessageSeverity};

/// Normalized diagnostic entry used in [`DiagnosticDiff`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

    // Walk all items in `before`
    for (item, &b_cnt) in &before_counts {
        let a_cnt = after_counts.get(item).copied().unwrap_or(0);
        unchanged_count += b_cnt.min(a_cnt);
        if b_cnt > a_cnt {
            for _ in 0..(b_cnt - a_cnt) {
                resolved.push(item.clone());
            }
        }
    }

    // Walk all items in `after`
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

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_msg(sev: MessageSeverity, code: Option<u32>, ctx: Option<&str>, text: &str) -> BuildMessage {
        BuildMessage {
            severity: sev,
            code,
            context: ctx.map(str::to_owned),
            text: text.to_owned(),
        }
    }

    fn mk_result(messages: Vec<BuildMessage>) -> BuildResult {
        let errors = messages.iter().filter(|m| m.severity == MessageSeverity::Error).count() as i32;
        let warnings = messages.iter().filter(|m| m.severity == MessageSeverity::Warning).count() as i32;
        BuildResult {
            errors,
            warnings,
            duration_ms: 10,
            messages,
            output: Vec::new(),
            output_note: None,
            notes: Vec::new(),
        }
    }

    #[test]
    fn diff_tracks_added_resolved_unchanged_and_regression() {
        let m_warn = mk_msg(MessageSeverity::Warning, Some(2131), Some("T1 - HMI"), "Enable Download Security.");
        let m_err_old = mk_msg(MessageSeverity::Error, Some(1331), Some("T1 - I/O"), "[Driver] [PLC1] requires Equipment Address.");
        let m_err_new = mk_msg(MessageSeverity::Error, Some(4335), Some("T1 - HMI"), "[P1] [Obj] [Expr] undefined variable before position [1].");

        let before = mk_result(vec![m_warn.clone(), m_err_old.clone()]);
        let after = mk_result(vec![m_warn.clone(), m_err_new.clone()]);

        let d = diff_build_results(&before, &after);
        assert_eq!(d.before_errors, 1);
        assert_eq!(d.after_errors, 1);
        assert_eq!(d.before_warnings, 1);
        assert_eq!(d.after_warnings, 1);
        assert_eq!(d.unchanged_count, 1);
        assert_eq!(d.added.len(), 1);
        assert_eq!(d.added[0].code, Some(4335));
        assert_eq!(d.resolved.len(), 1);
        assert_eq!(d.resolved[0].code, Some(1331));
        assert!(d.regression);
    }

    #[test]
    fn diff_handles_duplicate_multiset_counts() {
        let dup = mk_msg(
            MessageSeverity::Error,
            Some(2841),
            Some("T1 - HMI"),
            "[Actions][Conditional][Actions][Backlight Color] Target does not support Backlight Color control.",
        );
        let before = mk_result(vec![dup.clone(), dup.clone()]);
        let after = mk_result(vec![dup.clone()]);

        let d = diff_build_results(&before, &after);
        assert_eq!(d.unchanged_count, 1);
        assert!(d.added.is_empty());
        assert_eq!(d.resolved.len(), 1);
        assert!(!d.regression);
    }

    #[test]
    fn diff_warning_only_addition_is_not_regression() {
        let before = mk_result(vec![]);
        let after = mk_result(vec![mk_msg(MessageSeverity::Warning, Some(2111), Some("T1 - HMI"), "[Target] [T1] [Panel1] Panel is empty.")]);

        let d = diff_build_results(&before, &after);
        assert_eq!(d.added.len(), 1);
        assert_eq!(d.added[0].severity, "warning");
        assert!(!d.regression);
    }
}
