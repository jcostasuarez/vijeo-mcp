//! Informes (`ReportOps`), análisis/compilación de scripts y consulta/importación de variables (`VariableOps`).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

use vijeo_core::*;

use crate::{actions, lint, reports, script, screens, swx, validate, vdz, vdz_validate, vxml};

use super::offline_ops::{actions_of, open_tagdb, panel_reports_of, read_tagdb, target_index};
use super::{check_vdz_input, rename_exported_project, select_target, Cfb, Vd63Backend};

impl ReportOps for Vd63Backend {
    fn export_xml(&self, p: ProjectId, dir: &Path, overwrite: bool) -> VijeoResult<XmlExportResult> {
        self.require(Capability::Reports)?;
        let dir = validate::output_dir("dir", dir, &self.protected)?;
        std::fs::create_dir_all(&dir).map_err(|e| VijeoError::io(&dir, e))?;
        let inst = self.get(p)?;
        let name = inst.name();
        let out = dir.join(format!("{name}.vxml"));
        let images_dir = dir.join(&name);
        if (out.exists() || images_dir.exists()) && !overwrite {
            return Err(VijeoError::invalid("dir", format!("ya existe {} o la carpeta {} (usa overwrite=true)", out.display(), images_dir.display())));
        }
        report_progress(1, 2, "Exportando proyecto a .vxml...");
        let temp = inst.with_ui("Export Project", |u| {
            u.export_xml(&out)?;
            Ok(u.temp_name().to_owned())
        })?;
        // La copia de trabajo se llama como el proyecto temporal: el XML lleva el nombre del proyecto.
        let text = reports::decode_text(&std::fs::read(&out).map_err(|e| VijeoError::io(&out, e))?);
        let text = rename_exported_project(&text, &temp, &name);
        std::fs::write(&out, text.as_bytes()).map_err(|e| VijeoError::io(&out, e))?;
        let doc = vxml::parse(&text)?;
        let targets = vxml::targets(&doc);
        let images = std::fs::read_dir(&images_dir).map(|rd| rd.filter_map(Result::ok).filter(|e| e.path().is_file()).count()).unwrap_or(0);
        report_progress(2, 2, "Exportación completada");
        Ok(XmlExportResult {
            path: out,
            images_dir: images_dir.is_dir().then_some(images_dir),
            images,
            targets: targets.len(),
            panels: targets.iter().map(|t| vxml::base_panel_refs(*t).len()).sum(),
        })
    }

    fn panels(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<Vec<PanelReport>> {
        self.require(Capability::Reports)?;
        let inst = self.get(p)?;
        if inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("report_panels", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        panel_reports_of(&mut cfb, target)
    }

    fn actions(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<Vec<ActionInfo>> {
        self.require(Capability::Reports)?;
        let inst = self.get(p)?;
        if inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("report_actions", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        actions_of(&mut cfb, target)
    }

    fn lint_scripts(&self, p: ProjectId, target: Option<&str>, script: Option<&str>) -> VijeoResult<Vec<ScriptLint>> {
        self.require(Capability::ScriptLint)?;
        let inst = self.get(p)?;
        if inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("lint_scripts", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        self.lint_cfb_scripts(&mut cfb, target, script)
    }

    fn lint_file_scripts(&self, vdz: &Path, target: Option<&str>, script: Option<&str>) -> VijeoResult<Vec<ScriptLint>> {
        self.require(Capability::ScriptLint)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        self.lint_cfb_scripts(&mut cfb, target, script)
    }
}

impl Vd63Backend {
    /// Revisa scripts directamente desde un `.SwxCF` (offline o copia de trabajo) en un solo lote `compile_batch`.
    fn lint_cfb_scripts(&self, cfb: &mut Cfb, target: Option<&str>, script: Option<&str>) -> VijeoResult<Vec<ScriptLint>> {
        let (mut db, names) = open_tagdb(cfb)?;
        let wanted: Vec<usize> = match target {
            Some(t) => vec![target_index(&names, Some(t))?],
            None => (0..names.len()).collect(),
        };
        if script.is_some() && wanted.len() > 1 {
            return Err(VijeoError::invalid("target", "el proyecto tiene varios targets: indica contra cuál revisar el script"));
        }
        let target_cfgs = swx::read_targets(cfb, None);

        struct TargetWork {
            name: String,
            ctx: lint::Context,
            symbols: Vec<script::Symbol>,
            objects: Vec<script::ObjectSymbol>,
            locations: Vec<String>,
            raw_scripts: Vec<String>,
            norm_scripts: Vec<String>,
        }

        let mut works = Vec::new();
        for k in wanted {
            db.select(k)?;
            let streams: BTreeMap<String, Vec<u8>> = vdz::target_streams_matching(cfb, k, |p| {
                let name = p.rsplit('/').next().unwrap_or("");
                matches!(
                    name,
                    "ActionsManagerStream" | "GraphicalObject" | "WindowList" | "FolderList" | "WindowEditorProperties" | "WindowObject" | "PopupWindows" | "PageListProperties"
                )
            })
            .into_iter()
            .collect();
            let screen_list = screens::screens(&streams);
            let tcfg = target_cfgs.iter().find(|t| t.name.eq_ignore_ascii_case(&names[k]));
            let ctx = vdz_validate::build_lint_context(&db, &screen_list, &streams, tcfg);
            let symbols = script::symbols_from_tagdb(&db);
            let objects = ctx.compiler_objects();
            let (locations, raw_scripts): (Vec<String>, Vec<String>) = match script {
                Some(code) => (vec!["script".to_owned()], vec![code.to_owned()]),
                None => actions::extract_scripts(&streams).into_iter().map(|s| (s.location, s.source)).unzip(),
            };
            let norm_scripts: Vec<String> = raw_scripts.iter().map(|s| script::normalize(s)).collect();
            works.push(TargetWork { name: names[k].clone(), ctx, symbols, objects, locations, raw_scripts, norm_scripts });
        }

        let batches: Vec<script::CompileBatch<'_>> = works
            .iter()
            .map(|w| script::CompileBatch { symbols: &w.symbols, objects: &w.objects, scripts: &w.norm_scripts })
            .collect();
        let compiled_all = if script::is_available(&self.inst.frame_dir) {
            Some(script::compile_batch(&self.inst.frame_dir, &batches))
        } else {
            None
        };

        let mut out = Vec::new();
        for (ti, w) in works.into_iter().enumerate() {
            for (si, (location, code)) in w.locations.into_iter().zip(w.raw_scripts).enumerate() {
                let mut issues = lint::lint(&code, &w.ctx);
                let (compiles, compiler_note) = match &compiled_all {
                    Some(Ok(results)) => {
                        let check = lint::merge_compiler(&issues, &results[ti][si], &w.ctx);
                        issues.extend(check.issues);
                        issues.sort_by_key(|x| (x.line, x.column));
                        (check.compiles, check.note)
                    }
                    Some(Err(e)) => (None, Some(format!("no se pudo usar el compilador de Vijeo: {e}"))),
                    None => (None, Some("compilador de scripts de Vijeo no disponible en esta instalación (sólo análisis estático)".into())),
                };
                out.push(ScriptLint {
                    target: w.name.clone(),
                    location,
                    script_type: None,
                    lines: code.lines().count(),
                    compiles,
                    compiler_note,
                    issues,
                });
            }
        }
        Ok(out)
    }
}

impl VariableOps for Vd63Backend {
    fn lookup(&self, p: ProjectId, target: &str, name: &str) -> VijeoResult<VariableLookup> {
        self.require(Capability::VariableLookup)?;
        let inst = self.get(p)?;
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        lookup_in_cfb(&mut cfb, Some(target), name)
    }

    fn file_lookup(&self, vdz: &Path, target: Option<&str>, name: &str) -> VijeoResult<VariableLookup> {
        self.require(Capability::VariableLookup)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        lookup_in_cfb(&mut cfb, target, name)
    }

    fn import_csv(&self, req: &VariableImportRequest) -> VijeoResult<VariableImportResult> {
        self.require(Capability::VariableImport)?;
        let inst = self.get(req.project)?;
        let targets = self.targets_of(&inst)?;
        let t = match req.target.as_deref() {
            Some(n) => select_target(targets, Some(n))?.remove(0),
            None if targets.len() == 1 => targets.into_iter().next().unwrap(),
            None => {
                let names: Vec<&str> = targets.iter().map(|t| t.name.as_str()).collect();
                return Err(VijeoError::invalid("target", format!("el proyecto tiene {} targets ({}): indica cuál", names.len(), names.join(", "))));
            }
        };
        let mut warnings = Vec::new();
        let mut notes = Vec::new();
        let (csv, expected) = match (&req.csv, &req.variables) {
            (Some(_), Some(_)) => return Err(VijeoError::invalid("csv", "indica csv o variables, no los dos")),
            (None, None) => return Err(VijeoError::invalid("variables", "falta csv o variables")),
            (Some(path), None) => {
                if req.language.is_some() {
                    return Err(VijeoError::invalid("language", "sólo con variables"));
                }
                if !path.is_absolute() || !path.is_file() || !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv")) {
                    return Err(VijeoError::invalid("csv", format!("{} no es la ruta absoluta de un .csv que exista", path.display())));
                }
                (path.clone(), None)
            }
            (None, Some(vars)) => {
                // El CSV OEM es el único formato probado a importar.
                let g = self.generate_csv(vars, req.language.as_deref(), CsvEncoding::Oem, Some((req.project, Some(&t.name))))?;
                warnings.extend(g.warnings);
                notes.extend(g.notes);
                if !g.repeated.is_empty() {
                    let what = if req.replace_existing { "se reemplazan" } else { "no se tocan (replace_existing=false)" };
                    warnings.push(format!(
                        "{} variable(s) ya existen en el target y {what}: {}",
                        g.repeated.len(),
                        g.repeated.iter().take(20).cloned().collect::<Vec<_>>().join(", ")
                    ));
                }
                let dir = inst.work.join("import");
                std::fs::create_dir_all(&dir).map_err(|e| VijeoError::io(&dir, e))?;
                let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or_default();
                let path = dir.join(format!("variables-{stamp}.csv"));
                std::fs::write(&path, &g.bytes).map_err(|e| VijeoError::io(&path, e))?;
                (path, Some(g.variables))
            }
        };
        report_progress(1, 2, "Importando variables en Vijeo-Designer...");
        let r = inst.with_ui("Import Variables", |u| u.import_variables(&t.name, &csv, req.replace_existing));
        self.swx_cache.invalidate(&inst.swx_path);
        // Aunque falle, Vijeo puede haber cambiado algo antes de pararse.
        inst.mark_unsaved();
        // Las líneas de la ventana de salida empiezan con caracteres de control (`\u{1}\u{2}`, `\u{1}\u{c}`).
        let feedback: Vec<String> = r?.lines().map(|l| l.trim_start_matches(char::is_control).to_owned()).collect();
        report_progress(2, 2, "Importación completada");
        let imported = feedback.iter().find_map(|l| l.strip_suffix(" variables were imported.").or_else(|| l.strip_suffix(" variable was imported.")).and_then(|n| n.trim().parse().ok()));
        if let (Some(n), Some(want)) = (imported, expected) {
            if n != want {
                warnings.push(format!("se pidieron {want} variables y Vijeo dice haber importado {n}"));
            }
        }
        if imported.is_none() {
            warnings.push("Vijeo no dijo cuántas variables importó: compruébalo con vdz_variable_list".into());
        }
        notes.push("el proyecto queda con cambios sin guardar en el .vdz: project_save para conservarlos".into());
        Ok(VariableImportResult { target: t.name, csv, imported, feedback, warnings, notes })
    }
}

fn lookup_in_cfb(cfb: &mut Cfb, target: Option<&str>, name: &str) -> VijeoResult<VariableLookup> {
    let (db, tname) = read_tagdb(cfb, target)?;
    let want = name.trim();
    let v = db.variables(&tname, true, true).into_iter().find(|v| v.name.eq_ignore_ascii_case(want));
    Ok(VariableLookup {
        name: name.to_owned(),
        exists: v.is_some(),
        data_type: v.map(|v| v.data_type).filter(|t| !t.is_empty()),
    })
}
