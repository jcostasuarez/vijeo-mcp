//! Multiset diagnostic diffing for transactional edits and before/after build comparisons.
//!
//! Implemented in `vijeo_core` so the MCP layer can diff [`vijeo_core::BuildResult`] values
//! without depending on a specific backend crate; re-exported here for backwards compatibility.

pub use vijeo_core::{diff_build_results, DiagnosticDiff, DiagnosticItem};

#[cfg(test)]
mod tests {
    use super::*;
    use vijeo_core::{BuildMessage, BuildResult, MessageSeverity};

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
