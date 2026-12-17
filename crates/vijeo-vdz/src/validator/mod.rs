//! Offline static validator with parity to the Vijeo-Designer 6.3 Feedback Zone.
//!
//! Orchestrates all phases in the exact order of `Vijeo-Frame.exe` (`FUN_00463980`):
//! 1. `Validating Services` (TagDatabase / NameServer)
//! 2. For each selected target:
//!    - `Target - <T>` (network, download, download security, variable limit)
//!    - `<T> - HMI` (TagDB, subsystems, panels, widgets, smart objects, `ExprMgr` expressions, actions and scripts)
//!    - `<T> - I/O` (drivers, equipment, addresses)
//! 3. Final summary (`Validation Complete`, `Validation Complete - W Warning(s)` or
//!    `Validation Failed - E Error(s), W Warning(s)` + F4 hint).

pub(crate) mod animations;
pub mod audit;
pub(crate) mod bindings;
pub mod autofix;
pub mod catalog;
pub mod diff;
pub(crate) mod editor;
pub mod expr;
pub(crate) mod java;
mod flow;
pub(crate) mod access;
pub(crate) mod commands;
pub(crate) mod conflicts;
mod communications;
mod freshness;
pub mod simulation;
pub(crate) mod multitarget;
pub(crate) mod alarms;
pub(crate) mod navigation;
pub(crate) mod visual;
pub(crate) mod performance;
pub(crate) mod history;
pub(crate) mod recipes;
pub(crate) mod scaling;
pub(crate) mod synchronization;
pub(crate) mod recovery;
pub(crate) mod writes;
pub(crate) mod numeric;
pub mod rules;
#[cfg(test)]
mod regression;

pub use audit::{
    audit_unused, check_target_migration, check_variable_type_impact, TargetMigrationReport, UnusedAuditReport,
    VariableTypeImpactReport,
};
pub use autofix::{diagnose_from_result, preview_variable_rename, DiagnoseReport, FixSuggestion, RenameImpactReport};
pub use diff::{diff_build_results, DiagnosticDiff, DiagnosticItem};

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::Path;
use std::time::Instant;

use vijeo_core::{BuildMessage, BuildResult, MessageSeverity, TargetConfig, VijeoError, VijeoResult};

use crate::actions::{self, ExtractedScript};
use crate::catalog::Catalog;
use crate::screens;
use crate::script::{self, ObjectSymbol, Symbol};
use crate::subsystems;
use crate::swx;
use crate::tagdb::TagDb;
use crate::vdz_validate::build_lint_context;

use catalog::{RawDiagnostic, Severity};
use rules::hmi::HmiCapabilities;

type Cfb = cfb::CompoundFile<Cursor<Vec<u8>>>;

/// Scripts extracted from a target along with its symbol and object tables for `vijeo-script-x86`.
#[derive(Debug, Clone)]
pub struct TargetScriptBatch {
    pub target: String,
    pub symbols: Vec<Symbol>,
    pub objects: Vec<ObjectSymbol>,
    pub scripts: Vec<ExtractedScript>,
}

/// Intermediate result of static validation (before compiling scripts with `ScriptEngine.dll`).
#[derive(Debug, Clone)]
pub struct CollectedValidation {
    pub validate_all: bool,
    pub targets: Vec<String>,
    pub diagnostics: Vec<RawDiagnostic>,
    pub script_batches: Vec<TargetScriptBatch>,
    pub notes: Vec<String>,
}

/// Validates a `.vdz` file on disk (static rules + `ExprMgr` only, without `ScriptEngine.dll`).
pub fn validate_vdz_offline(vdz: &Path, cat: Option<&Catalog>, target: Option<&str>) -> VijeoResult<BuildResult> {
    let t0 = Instant::now();
    let mut cfb = swx::open_vdz(vdz)?;
    let collected = collect_cfb(&mut cfb, cat, target)?;
    Ok(render_build_result(
        collected.validate_all,
        &collected.targets,
        &collected.diagnostics,
        t0.elapsed().as_millis() as u64,
        collected.notes,
    ))
}

/// Both validators must stop if the shared services are unreadable. Otherwise
/// a skipped variable check can appear as a clean validation or a fixed error.
pub(crate) fn validated_services(cfb: &mut Cfb) -> VijeoResult<TagDb> {
    let read = |c: &mut Cfb, path: &str| {
        swx::stream(c, path).ok_or_else(|| VijeoError::Refused(format!("missing or unreadable {path}")))
    };
    let db = TagDb::parse(read(cfb, "/Services/TagDatabase")?, read(cfb, "/Services/NameServer")?)?;
    db.names.validate_ids(&db.ns).map_err(VijeoError::Refused)?;
    Ok(db)
}

/// Validates an already-open `.SwxCF` in memory and returns diagnostics + extracted scripts so the
/// caller (e.g., `vijeo-backend-vd63`) can run `ScriptEngine.dll` and merge its errors
/// before rendering the final [`BuildResult`].
pub fn collect_cfb(cfb: &mut Cfb, cat: Option<&Catalog>, target_filter: Option<&str>) -> VijeoResult<CollectedValidation> {
    let targets = swx::read_targets(cfb, None);
    let selected: Vec<(usize, TargetConfig)> = match target_filter {
        Some(wanted) => {
            let found: Vec<_> = targets
                .into_iter()
                .enumerate()
                .filter(|(_, t)| t.name.eq_ignore_ascii_case(wanted))
                .collect();
            if found.is_empty() {
                return Err(VijeoError::TargetNotFound(wanted.to_owned()));
            }
            found
        }
        None => targets.into_iter().enumerate().collect(),
    };

    let all_streams: Vec<(String, Vec<u8>)> = swx::all_streams(cfb)
        .into_iter()
        .map(|(p, b)| (p.replace('\\', "/"), b))
        .collect();
    let mut db = validated_services(cfb)?;

    let mut diagnostics = Vec::new();
    let mut notes = Vec::new();
    let mut target_names = Vec::new();
    let mut script_batches = Vec::new();

    let mut cross = (selected.len() > 1).then(multitarget::Audit::default);
    for (idx, target) in &selected {
        target_names.push(target.name.clone());
        let prefix = format!("/Targets/{}/", target.storage);
        let stream_map: BTreeMap<String, Vec<u8>> = all_streams
            .iter()
            .filter(|(p, _)| p.starts_with(&prefix))
            .cloned()
            .collect();
        let doc_bytes = stream_map
            .get(&format!("{prefix}PrimaryTarget/Document"))
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let screen_list = screens::screens(&stream_map);
        db.select(*idx)?;
        if let Some(audit) = &mut cross {
            audit.observe(target, &db, |code, msg| diagnostics.push(RawDiagnostic {
                severity: Severity::Warning,
                code,
                section: catalog::hmi_section(&target.name),
                line: catalog::format_diag(Severity::Warning, code, format!("[MCP] [Targets] {msg}")),
            }));
        }
        notes.extend(editor::check_target(&db, target, &screen_list, &stream_map, all_streams.iter().find(|(p, _)| p == "/Document").map(|(_, b)| b.as_slice()), |severity, code, name, msg| {
            diagnostics.push(catalog::RawDiagnostic {
                severity,
                code,
                section: catalog::hmi_section(&target.name),
                line: catalog::format_diag(severity, code, format!("[MCP] [{name}] {msg}")),
            });
        }));
        let dual_eth = cat
            .and_then(|c| target.model.as_deref().and_then(|m| c.dual_ethernet(m)))
            .unwrap_or(false);
        let subs = subsystems::read_subsystems(cfb, *idx).ok();
        let sec_flags = subsystems::read_security_target_flags(cfb, *idx).ok().flatten();

        let used_vars = db.vars.iter().filter(|v| !v.system).count();

        // 1. Target - <T>
        rules::target::validate_target(
            target,
            doc_bytes,
            dual_eth,
            None,
            used_vars,
            subs.as_ref().map(|s| &s.security),
            &mut diagnostics,
        );

        // 2. <T> - HMI (TagDB, Subsystems, Panels/Widgets/Expressions)
        rules::tagdb::validate_tagdb(target, &db, &mut diagnostics);
        rules::subsystems::validate_subsystems_with_flags(
            target,
            subs.as_ref().map(|s| &s.security),
            sec_flags.as_ref(),
            subs.as_ref().map(|s| &s.recipes),
            subs.as_ref().map(|s| &s.data_logging),
            Some(&db),
            &mut diagnostics,
        );
        let caps = capabilities_for_target(target);
        rules::hmi::validate_hmi_configured(
            rules::hmi::HmiTarget::Config(target),
            doc_bytes,
            &screen_list,
            &stream_map,
            Some(&db),
            &caps,
            &mut diagnostics,
        );

        // 3. <T> - I/O
        rules::io::validate_io(target, &mut diagnostics);

        // 4. Extract user scripts to compile with ScriptEngine.dll if available.
        let extracted = actions::extract_scripts(&stream_map);
        if !extracted.is_empty() {
            let symbols = script::symbols_from_tagdb(&db);
            let objects = build_lint_context(&db, &screen_list, &stream_map, Some(target)).compiler_objects();
            script_batches.push(TargetScriptBatch {
                target: target.name.clone(),
                symbols,
                objects,
                scripts: extracted,
            });
        }
    }

    Ok(CollectedValidation {
        validate_all: target_filter.is_none(),
        targets: target_names,
        diagnostics,
        script_batches,
        notes,
    })
}

/// Builds a [`BuildResult`] 100% compatible with `project_build` / `target_build` and `feedback::parse`,
/// grouping diagnostics into the exact Vijeo-Designer 6.3 Feedback Zone sections.
pub fn render_build_result(
    validate_all: bool,
    targets: &[String],
    diags: &[RawDiagnostic],
    duration_ms: u64,
    notes: Vec<String>,
) -> BuildResult {
    let mut output = Vec::new();
    let mut messages = Vec::new();

    output.push(catalog::header_line(validate_all).to_owned());
    output.push(catalog::services_line().to_owned());

    // 1. Global service diagnostics (section == "")
    for d in diags.iter().filter(|d| d.section.is_empty()) {
        output.push(d.line.clone());
        messages.push(raw_to_build_message(d));
    }

    // 2. Per target: Target - <T>, <T> - HMI, <T> - I/O
    let mut emitted_sections = std::collections::BTreeSet::new();
    emitted_sections.insert(String::new());

    for t in targets {
        let sections = [
            catalog::target_section(t),
            catalog::hmi_section(t),
            catalog::io_section(t),
        ];
        for (i, sec) in sections.iter().enumerate() {
            // Exact duplicate target names share a section. Render its diagnostics once.
            if emitted_sections.contains(sec) { continue; }
            let sec_diags: Vec<&RawDiagnostic> = diags.iter().filter(|d| d.section == *sec).collect();
            // "Target - <T>" is always printed; "<T> - HMI" and "<T> - I/O" are printed if they have diagnostics
            // (to match Vijeo-Frame section parity).
            if i == 0 || !sec_diags.is_empty() {
                output.push(sec.clone());
                for d in sec_diags {
                    output.push(d.line.clone());
                    messages.push(raw_to_build_message(d));
                }
            }
            emitted_sections.insert(sec.clone());
        }
    }

    // 3. Any diagnostic with another section not covered above (defensive)
    let mut extra_sections: Vec<String> = diags
        .iter()
        .map(|d| d.section.clone())
        .filter(|s| !emitted_sections.contains(s))
        .collect();
    extra_sections.sort();
    extra_sections.dedup();
    for sec in extra_sections {
        output.push(sec.clone());
        for d in diags.iter().filter(|d| d.section == sec) {
            output.push(d.line.clone());
            messages.push(raw_to_build_message(d));
        }
    }

    let errors = diags.iter().filter(|d| d.severity == Severity::Error).count() as u32;
    let warnings = diags.iter().filter(|d| d.severity == Severity::Warning).count() as u32;

    output.push(catalog::summary_line(errors, warnings));
    if errors > 0 || warnings > 0 {
        output.push(catalog::F4_HINT.to_owned());
    }

    BuildResult {
        errors: errors as i32,
        warnings: warnings as i32,
        duration_ms,
        messages,
        output,
        output_note: None,
        notes,
    }
}

/// Converts a [`RawDiagnostic`] into the `vijeo-core` [`BuildMessage`] produced by `feedback::parse`.
pub fn raw_to_build_message(d: &RawDiagnostic) -> BuildMessage {
    let severity = match d.severity {
        Severity::Error => MessageSeverity::Error,
        Severity::Warning => MessageSeverity::Warning,
    };
    let text = d
        .line
        .split_once(':')
        .map(|(_, rest)| rest.trim().to_owned())
        .unwrap_or_else(|| d.line.clone());
    let context = if d.section.is_empty() { None } else { Some(d.section.clone()) };
    BuildMessage {
        severity,
        code: Some(d.code),
        text,
        context,
    }
}

/// Derives known HMI capabilities from the target model (`TargetInfo\Models_*.dat`).
fn capabilities_for_target(target: &TargetConfig) -> HmiCapabilities {
    // In VD 6.3 TargetInfo\Models_*.dat, almost all TFT panels (HMIGTO, HMIGTU, HMISTU, iPC, etc.)
    // have `<BacklightColor>false</BacklightColor>`. Only monochrome models with tri-color backlight
    // (e.g. XBTGC1100, HMISTO5xx, XBTGT11xx) support backlight color control.
    HmiCapabilities {
        supports_backlight_color: target.model.as_deref().is_some_and(|m| {
            let upper = m.to_ascii_uppercase();
            upper.contains("HMISTO5") || upper.contains("XBTGC1") || upper.contains("XBTGT11") || upper.contains("XBTGK2120")
        }),
        ..Default::default()
    }
}
