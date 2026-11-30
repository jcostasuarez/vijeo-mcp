//! Pre-flight validations before calling Vijeo: anything Vijeo rejects with a modal dialog must be
//! rejected here first.

use std::path::{Component, Path, PathBuf};

use vijeo_core::{VijeoError, VijeoResult};

/// Characters rejected by `NewProject` with a `MessageBox` (`SpanExcluding`, §12.6).
const FORBIDDEN: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|', '#', ',', ';', '.'];

/// Maximum number of targets: at 32 or more, `NewTarget` opens a modal `AfxMessageBox`.
pub const MAX_TARGETS: usize = 32;

/// Project or target name: non-empty, printable ASCII only, and without [`FORBIDDEN`].
pub fn name(field: &str, value: &str) -> VijeoResult<()> {
    if value.trim().is_empty() {
        return Err(VijeoError::invalid(field, "cannot be empty"));
    }
    if value.len() > 64 {
        return Err(VijeoError::invalid(field, "allows at most 64 characters"));
    }
    if let Some(c) = value.chars().find(|c| !c.is_ascii() || c.is_ascii_control()) {
        return Err(VijeoError::invalid(field, format!("only printable ASCII characters are allowed (found {c:?})")));
    }
    if let Some(c) = value.chars().find(|c| FORBIDDEN.contains(c)) {
        return Err(VijeoError::invalid(field, format!("cannot contain '{c}' (forbidden: \\ / : * ? \" < > | # , ; .)")));
    }
    Ok(())
}

/// Project object name (panel, driver, equipment) following Vijeo's naming convention: a letter followed by
/// letters, digits, or `_` (otherwise Vijeo raises error 2003 "doesn't follow naming convention": verified with
/// base panels named "Mot ores", "1Motor", "Motor-2", and "_Motor").
pub fn identifier(field: &str, value: &str) -> VijeoResult<()> {
    name(field, value)?;
    let mut cs = value.chars();
    let ok = cs.next().is_some_and(|c| c.is_ascii_alphabetic()) && cs.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if ok {
        Ok(())
    } else {
        Err(VijeoError::invalid(field, format!("'{value}' does not follow Vijeo naming convention: a letter followed by letters, digits, or '_', without spaces or hyphens")))
    }
}

/// Normalizes an absolute path without touching disk (resolves `.` and `..`).
fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

fn lower(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// Returns whether `p` is inside any protected folder (case-insensitive comparison on the canonical path if it exists).
pub fn is_protected(p: &Path, protected: &[PathBuf]) -> bool {
    let real = |x: &Path| std::fs::canonicalize(x).map(|c| PathBuf::from(c.to_string_lossy().trim_start_matches(r"\\?\"))).unwrap_or_else(|_| lexical(x));
    // The path may not exist yet: canonicalize the first existing ancestor.
    let mut base = p.to_path_buf();
    let mut rest = Vec::new();
    while !base.exists() {
        match (base.file_name().map(|f| f.to_owned()), base.parent()) {
            (Some(f), Some(parent)) => {
                rest.push(f);
                base = parent.to_path_buf();
            }
            _ => break,
        }
    }
    let mut full = real(&base);
    for f in rest.into_iter().rev() {
        full.push(f);
    }
    let full = lower(&full);
    protected.iter().any(|d| {
        let d = lower(&real(d));
        full == d || full.starts_with(&format!("{d}\\"))
    })
}

/// Path to a `.vdz` file: absolute, with `.vdz` extension, and outside protected folders.
pub fn vdz_path(field: &str, p: &Path, protected: &[PathBuf]) -> VijeoResult<PathBuf> {
    if !p.is_absolute() {
        return Err(VijeoError::invalid(field, "must be an absolute path"));
    }
    if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("vdz")) {
        return Err(VijeoError::invalid(field, "the MCP only works with .vdz files"));
    }
    let p = lexical(p);
    if is_protected(&p, protected) {
        return Err(VijeoError::Refused(format!("{} is in a protected folder (Vijeo-Manager workspace or another configured folder)", p.display())));
    }
    Ok(p)
}

/// Output folder (reports): absolute and outside protected folders.
pub fn output_dir(field: &str, p: &Path, protected: &[PathBuf]) -> VijeoResult<PathBuf> {
    if !p.is_absolute() {
        return Err(VijeoError::invalid(field, "must be an absolute path"));
    }
    let p = lexical(p);
    if is_protected(&p, protected) {
        return Err(VijeoError::Refused(format!("{} is in a protected folder", p.display())));
    }
    Ok(p)
}

/// Escapes text for a `GenericCall` XML element.
pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(name("name", "Proyecto_1 A-b").is_ok());
        for bad in ["", "  ", "a.b", "a/b", "a#b", "año", "a;b", "a\tb"] {
            assert!(name("name", bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn protected_paths() {
        let prot = vec![PathBuf::from(r"C:\Users\Public\Documents\Vijeo-Designer 6.3\Vijeo-Manager")];
        assert!(is_protected(Path::new(r"c:\users\public\documents\vijeo-designer 6.3\vijeo-manager\x\y.vdz"), &prot));
        assert!(is_protected(Path::new(r"C:\Users\Public\Documents\Vijeo-Designer 6.3\Vijeo-Manager"), &prot));
        assert!(!is_protected(Path::new(r"C:\Users\Public\Documents\Vijeo-Designer 6.3\Vijeo-Manager2\a.vdz"), &prot));
        assert!(vdz_path("p", Path::new(r"C:\tmp\..\Users\Public\Documents\Vijeo-Designer 6.3\Vijeo-Manager\a.vdz"), &prot).is_err());
        assert!(vdz_path("p", Path::new(r"C:\tmp\a.vdz"), &prot).is_ok());
        assert!(vdz_path("p", Path::new(r"C:\tmp\a.SwxCF"), &prot).is_err());
        assert!(vdz_path("p", Path::new(r"a.vdz"), &prot).is_err());
    }

    #[test]
    fn escape() {
        assert_eq!(xml_escape("a<b>&\"'"), "a&lt;b&gt;&amp;&quot;&apos;");
    }
}
