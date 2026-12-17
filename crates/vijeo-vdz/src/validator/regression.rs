//! Compare the two offline reports without assuming parity for native Designer rules.
use super::{catalog::Severity, collect_cfb, render_build_result};
use crate::{
    swx,
    vdz_validate::{self, DiagnosticSeverity},
};
use std::{collections::BTreeMap, path::Path};

fn verify(file: &Path) {
    let mut c = swx::open_vdz(file).unwrap();
    let a = collect_cfb(&mut c, None, None).unwrap();
    let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
    assert_eq!(a.targets, b.targets_checked, "{}", file.display());
    let build = render_build_result(true, &a.targets, &a.diagnostics, 0, a.notes);
    assert_eq!(build.messages.len(), a.diagnostics.len(), "{}", file.display());
    let mut feedback = BTreeMap::new();
    for d in &a.diagnostics {
        if (99000..=99999).contains(&d.code) {
            *feedback.entry((d.section.clone(), d.code, d.severity == Severity::Error)).or_insert(0usize) += 1;
        }
    }
    let mut structured = BTreeMap::new();
    for d in &b.diagnostics {
        if let Some(code) = d.code.filter(|c| (99000..=99999).contains(c)) {
            assert_ne!(d.severity, DiagnosticSeverity::Info);
            *structured.entry((super::catalog::hmi_section(&d.target), code, d.severity == DiagnosticSeverity::Error)).or_insert(0usize) +=
                1;
        }
    }
    assert_eq!(feedback, structured, "MCP diagnostic count by target, code and severity for {}", file.display());
    let second = collect_cfb(&mut c, None, None).unwrap();
    assert_eq!(a.diagnostics, second.diagnostics, "Non-repeatable validation for {}", file.display());
}
#[test]
fn seed_reports_agree() {
    verify(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz"));
}
#[test]
fn installed_corpus_reports_agree() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for dir in [
        root.join("docs/reference/vd-6.3/corpus"),
        root.join("docs/Laboratorio-631"),
        Path::new(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples").to_owned(),
    ] {
        if !dir.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(dir).unwrap() {
            let file = entry.unwrap().path();
            if file.extension().is_some_and(|s| s.eq_ignore_ascii_case("vdz")) {
                verify(&file)
            }
        }
    }
}
