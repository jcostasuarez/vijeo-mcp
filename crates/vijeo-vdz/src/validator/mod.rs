//! Validador estático offline con paridad con la Feedback Zone de Vijeo-Designer 6.3.
//!
//! Orquesta todas las fases en el orden exacto de `Vijeo-Frame.exe` (`FUN_00463980`):
//! 1. `Validating Services` (TagDatabase / NameServer)
//! 2. Por cada target seleccionado:
//!    - `Target - <T>` (red, descarga, seguridad de descarga, límite de variables)
//!    - `<T> - HMI` (TagDB, subsistemas, paneles, widgets, smart objects, expresiones `ExprMgr`, acciones y scripts)
//!    - `<T> - I/O` (drivers, equipos, direcciones)
//! 3. Resumen final (`Validation Complete`, `Validation Complete - W Warning(s)` o
//!    `Validation Failed - E Error(s), W Warning(s)` + aviso F4).

pub mod audit;
pub mod autofix;
pub mod catalog;
pub mod diff;
pub mod expr;
pub mod rules;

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

/// Scripts extraídos de un target junto con su tabla de símbolos y objetos para `vijeo-script-x86`.
#[derive(Debug, Clone)]
pub struct TargetScriptBatch {
    pub target: String,
    pub symbols: Vec<Symbol>,
    pub objects: Vec<ObjectSymbol>,
    pub scripts: Vec<ExtractedScript>,
}

/// Resultado intermedio de la validación estática (antes de compilar scripts con `ScriptEngine.dll`).
#[derive(Debug, Clone)]
pub struct CollectedValidation {
    pub validate_all: bool,
    pub targets: Vec<String>,
    pub diagnostics: Vec<RawDiagnostic>,
    pub script_batches: Vec<TargetScriptBatch>,
    pub notes: Vec<String>,
}

/// Valida un `.vdz` en disco (sólo reglas estáticas + `ExprMgr`, sin `ScriptEngine.dll`).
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

/// Valida un `.SwxCF` ya abierto en memoria y devuelve diagnósticos + scripts extraídos para que el
/// llamador (p. ej. `vijeo-backend-vd63`) pueda ejecutar `ScriptEngine.dll` y fusionar sus errores
/// antes de renderizar el [`BuildResult`] final.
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
    let tagdb_bytes = swx::stream(cfb, "/Services/TagDatabase");
    let ns_bytes = swx::stream(cfb, "/Services/NameServer");

    let mut notes = Vec::new();
    let mut db = match (tagdb_bytes, ns_bytes) {
        (Some(t), Some(ns)) => match TagDb::parse(t, ns) {
            Ok(d) => Some(d),
            Err(e) => {
                notes.push(format!("No se pudo leer TagDatabase: {e}"));
                None
            }
        },
        _ => {
            notes.push("El proyecto no contiene /Services/TagDatabase o /Services/NameServer".to_owned());
            None
        }
    };

    let mut diagnostics = Vec::new();
    let mut target_names = Vec::new();
    let mut script_batches = Vec::new();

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
        let dual_eth = cat
            .and_then(|c| target.model.as_deref().and_then(|m| c.dual_ethernet(m)))
            .unwrap_or(false);
        let subs = subsystems::read_subsystems(cfb, *idx).ok();

        let has_tag_block = match db.as_mut() {
            Some(tag_db) if *idx < tag_db.targets => tag_db.select(*idx).is_ok(),
            _ => false,
        };
        let active_db = if has_tag_block { db.as_ref() } else { None };
        let used_vars = active_db.map(|d| d.vars.iter().filter(|v| !v.system).count()).unwrap_or(0);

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

        // 2. <T> - HMI (TagDB, Subsistemas, Paneles/Widgets/Expresiones)
        if let Some(tag_db) = active_db {
            rules::tagdb::validate_tagdb(target, tag_db, &mut diagnostics);
        }
        rules::subsystems::validate_subsystems(
            target,
            subs.as_ref().map(|s| &s.security),
            subs.as_ref().map(|s| &s.recipes),
            subs.as_ref().map(|s| &s.data_logging),
            active_db,
            &mut diagnostics,
        );
        let caps = capabilities_for_target(target);
        rules::hmi::validate_hmi(
            &target.name,
            doc_bytes,
            &screen_list,
            &stream_map,
            active_db,
            &caps,
            &mut diagnostics,
        );

        // 3. <T> - I/O
        rules::io::validate_io(target, &mut diagnostics);

        // 4. Extraer scripts de usuario para compilar con ScriptEngine.dll si está disponible.
        let extracted = actions::extract_scripts(&stream_map);
        if !extracted.is_empty() {
            let (symbols, objects) = match active_db {
                Some(tag_db) => {
                    let syms = script::symbols_from_tagdb(tag_db);
                    let ctx = build_lint_context(tag_db, &screen_list, &stream_map, Some(target));
                    (syms, ctx.compiler_objects())
                }
                None => (Vec::new(), Vec::new()),
            };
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

/// Construye un [`BuildResult`] 100% compatible con `project_build` / `target_build` y `feedback::parse`,
/// agrupando los diagnósticos en las secciones exactas de la Feedback Zone de Vijeo-Designer 6.3.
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

    // 1. Diagnósticos globales de servicios (section == "")
    for d in diags.iter().filter(|d| d.section.is_empty()) {
        output.push(d.line.clone());
        messages.push(raw_to_build_message(d));
    }

    // 2. Por cada target: Target - <T>, <T> - HMI, <T> - I/O
    let mut emitted_sections = std::collections::BTreeSet::new();
    emitted_sections.insert(String::new());

    for t in targets {
        let sections = [
            catalog::target_section(t),
            catalog::hmi_section(t),
            catalog::io_section(t),
        ];
        for (i, sec) in sections.iter().enumerate() {
            let sec_diags: Vec<&RawDiagnostic> = diags.iter().filter(|d| d.section == *sec).collect();
            // "Target - <T>" siempre se imprime; "<T> - HMI" y "<T> - I/O" se imprimen si tienen diagnósticos
            // (o siempre para mantener paridad de sección con Vijeo-Frame).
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

    // 3. Cualquier diagnóstico con otra sección no cubierta arriba (defensivo)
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

/// Convierte un [`RawDiagnostic`] en el [`BuildMessage`] de `vijeo-core` que produce `feedback::parse`.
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

/// Deriva capacidades HMI conocidas a partir del modelo del target (`TargetInfo\Models_*.dat`).
fn capabilities_for_target(target: &TargetConfig) -> HmiCapabilities {
    // En TargetInfo\Models_*.dat de VD 6.3, casi todos los paneles TFT (HMIGTO, HMIGTU, HMISTU, iPC, etc.)
    // tienen `<BacklightColor>false</BacklightColor>`. Sólo los modelos monocromo con retroiluminación
    // tricolor (p. ej. XBTGC1100, HMISTO5xx, XBTGT11xx) soportan control de color de retroiluminación.
    HmiCapabilities {
        supports_backlight_color: target.model.as_deref().is_some_and(|m| {
            let upper = m.to_ascii_uppercase();
            upper.contains("HMISTO5") || upper.contains("XBTGC1") || upper.contains("XBTGT11") || upper.contains("XBTGK2120")
        }),
        ..Default::default()
    }
}
