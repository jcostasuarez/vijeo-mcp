//! Offline OfflineAnalysisOps implementation: validation, diagnostics, simulation, repair, overview, diff, doc export, and batching.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use vijeo_core::*;

use crate::{actions, diff, screens, script, subsystems, swx, validator, vdz_validate};

use crate::backend::{check_vdz_input, Cfb, Vd63Backend};

use super::{
    actions_of, check_vdz_or_swx_input, map_scan_group, open_tagdb, panel_reports_of, target_index,
};

impl OfflineAnalysisOps for Vd63Backend {
    fn vdz_repair(&self, req: &VdzRepairRequest) -> VijeoResult<VdzRepairReport> {
        self.repair_project(req)
    }

    fn vdz_simulate(&self, req: &SimRequest) -> VijeoResult<SimReport> {
        self.require(Capability::OfflineSimulation)?;
        check_vdz_input("path", &req.path)?;
        if let Some(spec) = &req.compare {
            check_vdz_input("compare.path", &spec.path)?;
            let mut original = self.swx_cache.open_vdz(&req.path)?;
            let mut candidate = self.swx_cache.open_vdz(&spec.path)?;
            return validator::simulation::run_pair(&mut original, &mut candidate, req);
        }
        validator::simulation::run(&mut self.swx_cache.open_vdz(&req.path)?, req)
    }

    fn validate_vdz(&self, vdz: &Path, opts: &ValidateOptions) -> VijeoResult<ValidationReport> {
        self.require(Capability::OfflineValidation)?;
        check_vdz_input("path", vdz)?;
        report_progress(1, 2, "Validating project offline...");
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        let vopts = vdz_validate::ValidateOptions {
            target: opts.target.clone(),
            include_unused: opts.include_unused,
            include_scripts: opts.include_scripts,
        };
        let rep = vdz_validate::validate_cfb(&mut cfb, self.catalog.get().ok(), &vopts)?;
        report_progress(2, 2, "Validation complete");
        Ok(map_validation_report(rep))
    }

    fn validate_project(&self, p: ProjectId, opts: &ValidateOptions, sync_from_ui: bool) -> VijeoResult<ValidationReport> {
        self.require(Capability::OfflineValidation)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_validate", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        let vopts = vdz_validate::ValidateOptions {
            target: opts.target.clone(),
            include_unused: opts.include_unused,
            include_scripts: opts.include_scripts,
        };
        let rep = vdz_validate::validate_cfb(&mut cfb, self.catalog.get().ok(), &vopts)?;
        Ok(map_validation_report(rep))
    }

    fn validate_offline(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<BuildResult> {
        self.require(Capability::OfflineValidation)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        self.validate_cfb_offline(&mut cfb, target)
    }

    fn validate_diff(&self, before: &Path, after: &Path, target: Option<&str>) -> VijeoResult<serde_json::Value> {
        self.require(Capability::OfflineValidation)?;
        let b = self.validate_offline(before, target)?;
        let a = self.validate_offline(after, target)?;
        let d = validator::diff::diff_build_results(&b, &a);
        serde_json::to_value(d).map_err(|e| VijeoError::Internal(format!("serializing DiagnosticDiff: {e}")))
    }

    fn diagnose_offline(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<serde_json::Value> {
        self.require(Capability::OfflineValidation)?;
        let res = self.validate_offline(vdz, target)?;
        let rep = validator::autofix::diagnose_from_result(vdz, &res);
        serde_json::to_value(rep).map_err(|e| VijeoError::Internal(format!("serializing DiagnoseReport: {e}")))
    }

    fn audit_unused(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<serde_json::Value> {
        self.require(Capability::OfflineValidation)?;
        check_vdz_input("path", vdz)?;
        let rep = validator::audit::audit_unused(vdz, target)?;
        serde_json::to_value(rep).map_err(|e| VijeoError::Internal(format!("serializing UnusedAuditReport: {e}")))
    }

    fn check_target_migration(&self, vdz: &Path, target: &str, new_model: &str) -> VijeoResult<serde_json::Value> {
        self.require(Capability::OfflineValidation)?;
        check_vdz_input("path", vdz)?;
        let ti = self.inst.frame_dir.join("TargetInfo");
        let models_dir = ti.is_dir().then_some(ti.as_path());
        let rep = validator::audit::check_target_migration(vdz, target, new_model, models_dir)?;
        serde_json::to_value(rep).map_err(|e| VijeoError::Internal(format!("serializing TargetMigrationReport: {e}")))
    }

    fn check_variable_type_impact(&self, vdz: &Path, variable: &str, new_type: &str, target: Option<&str>) -> VijeoResult<serde_json::Value> {
        self.require(Capability::OfflineValidation)?;
        check_vdz_input("path", vdz)?;
        let rep = validator::audit::check_variable_type_impact(vdz, variable, new_type, target)?;
        serde_json::to_value(rep).map_err(|e| VijeoError::Internal(format!("serializing VariableTypeImpactReport: {e}")))
    }

    fn preview_variable_rename(&self, vdz: &Path, old_name: &str, new_name: &str) -> VijeoResult<serde_json::Value> {
        self.require(Capability::OfflineValidation)?;
        check_vdz_input("path", vdz)?;
        let rep = validator::autofix::preview_variable_rename(vdz, old_name, new_name)?;
        serde_json::to_value(rep).map_err(|e| VijeoError::Internal(format!("serializing RenameImpactReport: {e}")))
    }

    fn diff_vdz(&self, path_a: &Path, path_b: &Path, opts: &VdzDiffOptions) -> VijeoResult<VdzDiffResult> {
        self.require(Capability::OfflineAnalysis)?;
        check_vdz_or_swx_input("path_a", path_a)?;
        check_vdz_or_swx_input("path_b", path_b)?;
        let mut cfb_a = self.open_vdz_or_swx(path_a)?;
        let mut cfb_b = self.open_vdz_or_swx(path_b)?;
        let dopts = diff::DiffOptions {
            target: opts.target.clone(),
            include_objects: opts.include_objects,
            include_scripts: opts.include_scripts,
        };
        let rep = diff::diff_cfb(&mut cfb_a, &mut cfb_b, &path_a.display().to_string(), &path_b.display().to_string(), &dopts)?;
        Ok(map_diff_report(rep))
    }

    fn export_file_docs(&self, vdz: &Path, opts: &VdzDocExportOptions) -> VijeoResult<VdzDocExportResult> {
        self.require(Capability::OfflineAnalysis)?;
        check_vdz_or_swx_input("path", vdz)?;
        let save_dest = match &opts.save_to {
            Some(p) => Some(self.validate_safe_output_path("save_to", p, None, opts.overwrite)?),
            None => None,
        };
        let mut cfb = self.open_vdz_or_swx(vdz)?;
        let project_name = if vdz.extension().is_some_and(|e| e.eq_ignore_ascii_case("vdz")) {
            swx::project_name(vdz).unwrap_or_else(|_| vdz.file_stem().and_then(|s| s.to_str()).unwrap_or("Project").to_owned())
        } else {
            vdz.file_stem().and_then(|s| s.to_str()).unwrap_or("Project").to_owned()
        };
        self.export_cfb_docs_inner(&mut cfb, &project_name, opts, save_dest)
    }

    fn export_project_docs(&self, p: ProjectId, opts: &VdzDocExportOptions, sync_from_ui: bool) -> VijeoResult<VdzDocExportResult> {
        self.require(Capability::OfflineAnalysis)?;
        let save_dest = match &opts.save_to {
            Some(p) => Some(self.validate_safe_output_path("save_to", p, None, opts.overwrite)?),
            None => None,
        };
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_doc_export", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        self.export_cfb_docs_inner(&mut cfb, &inst.name(), opts, save_dest)
    }

    fn vdz_batch(&self, req: &VdzBatchRequest) -> VijeoResult<VdzBatchResult> {
        self.run_vdz_batch(req)
    }

    fn overview_file(&self, path: &Path, target: Option<&str>) -> VijeoResult<VdzOverviewResult> {
        self.require(Capability::OfflineAnalysis)?;
        check_vdz_or_swx_input("path", path)?;
        let mut cfb = self.open_vdz_or_swx(path)?;
        self.overview_cfb(&mut cfb, path.to_path_buf(), target)
    }

    fn overview_project(&self, id: ProjectId, target: Option<&str>, sync_from_ui: bool) -> VijeoResult<VdzOverviewResult> {
        self.require(Capability::OfflineAnalysis)?;
        let inst = self.get(id)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_overview", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        self.overview_cfb(&mut cfb, inst.swx_path.clone(), target)
    }
}

fn map_diff_report(r: diff::VdzDiffReport) -> VdzDiffResult {
    VdzDiffResult {
        path_a: r.path_a,
        path_b: r.path_b,
        identical: r.identical,
        summary: VdzDiffSummary {
            targets_added: r.summary.targets_added,
            targets_removed: r.summary.targets_removed,
            targets_modified: r.summary.targets_modified,
            config_changes: r.summary.config_changes,
            variables_added: r.summary.variables_added,
            variables_removed: r.summary.variables_removed,
            variables_modified: r.summary.variables_modified,
            screens_added: r.summary.screens_added,
            screens_removed: r.summary.screens_removed,
            screens_modified: r.summary.screens_modified,
            objects_added: r.summary.objects_added,
            objects_removed: r.summary.objects_removed,
            objects_modified: r.summary.objects_modified,
            actions_added: r.summary.actions_added,
            actions_removed: r.summary.actions_removed,
            actions_modified: r.summary.actions_modified,
            scripts_changed: r.summary.scripts_changed,
        },
        targets_added: r.targets_added,
        targets_removed: r.targets_removed,
        target_diffs: r.target_diffs.into_iter().map(|t| serde_json::to_value(t).unwrap_or_default()).collect(),
    }
}


impl Vd63Backend {
    pub(in crate::backend) fn validate_cfb_offline(&self, cfb: &mut Cfb, target: Option<&str>) -> VijeoResult<BuildResult> {
        let t0 = std::time::Instant::now();
        let mut collected = validator::collect_cfb(cfb, self.catalog.get().ok(), target)?;

        if !collected.script_batches.is_empty() && script::is_available(&self.inst.frame_dir) {
            let norm_sources: Vec<Vec<String>> = collected
                .script_batches
                .iter()
                .map(|b| b.scripts.iter().map(|s| script::normalize(&s.source)).collect())
                .collect();
            let wire_batches: Vec<script::CompileBatch<'_>> = collected
                .script_batches
                .iter()
                .zip(norm_sources.iter())
                .map(|(b, srcs)| script::CompileBatch {
                    symbols: &b.symbols,
                    objects: &b.objects,
                    scripts: srcs,
                })
                .collect();
            match script::compile_batch(&self.inst.frame_dir, &wire_batches) {
                Ok(results) => {
                    for (batch, compiled_list) in collected.script_batches.iter().zip(results) {
                        let sec = validator::catalog::hmi_section(&batch.target);
                        for (es, comp) in batch.scripts.iter().zip(compiled_list) {
                            for e in comp.errors {
                                let body = format!("[{}] ({}:{}) {}", es.location, e.line, e.column, e.message);
                                collected.diagnostics.push(validator::catalog::raw_diag(
                                    validator::catalog::Severity::Error,
                                    e.code,
                                    &sec,
                                    body,
                                ));
                            }
                            for w in comp.warnings {
                                let body = format!("[{}] ({}:{}) {}", es.location, w.line, w.column, w.message);
                                collected.diagnostics.push(validator::catalog::raw_diag(
                                    validator::catalog::Severity::Warning,
                                    w.code,
                                    &sec,
                                    body,
                                ));
                            }
                        }
                    }
                }
                Err(e) => {
                    collected.notes.push(format!("ScriptEngine.dll unavailable during offline validation: {e}"));
                }
            }
        }

        Ok(validator::render_build_result(
            collected.validate_all,
            &collected.targets,
            &collected.diagnostics,
            t0.elapsed().as_millis() as u64,
            collected.notes,
        ))
    }

    fn export_cfb_docs_inner(
        &self,
        cfb: &mut Cfb,
        project_name: &str,
        opts: &VdzDocExportOptions,
        save_dest: Option<PathBuf>,
    ) -> VijeoResult<VdzDocExportResult> {
        let dopts = diff::DocExportOptions {
            target: opts.target.clone(),
            include_system_vars: opts.include_system_vars,
            include_scripts: opts.include_scripts,
            include_xrefs: opts.include_xrefs,
        };
        let doc = diff::export_cfb_docs(cfb, project_name, self.catalog.get().ok(), &dopts)?;
        let markdown_bytes = doc.markdown.len();
        if let Some(dest) = &save_dest {
            Self::write_atomic_bytes(dest, doc.markdown.as_bytes())?;
        }
        let include_markdown = opts.include_markdown.unwrap_or(save_dest.is_none());
        Ok(VdzDocExportResult {
            targets: doc.targets,
            variable_count: doc.variable_count,
            alarm_count: doc.alarm_count,
            screen_count: doc.screen_count,
            action_count: doc.action_count,
            markdown_bytes,
            saved_path: save_dest,
            markdown: include_markdown.then_some(doc.markdown),
        })
    }
    fn overview_cfb(&self, cfb: &mut Cfb, source: PathBuf, target: Option<&str>) -> VijeoResult<VdzOverviewResult> {
        let fmt_info = crate::format::inspect_swx_format(cfb);
        let all_targets = swx::read_targets(cfb, None);
        let names: Vec<String> = all_targets.iter().map(|t| t.name.clone()).collect();
        let wanted: Vec<usize> = match target {
            Some(t) => vec![target_index(&names, Some(t))?],
            None => (0..all_targets.len()).collect(),
        };
        let mut tagdb = open_tagdb(cfb).ok().map(|(db, _)| db);
        let mut out_targets = Vec::with_capacity(wanted.len());
        for k in wanted {
            let t = &all_targets[k];
            let hmi_type = t.model.as_deref().map(|m| self.hmi_type(m, t.resolution.as_deref()));
            let eth2_ip = swx::read_eth2(cfb, &t.storage).map(|e| e.ip_address).filter(|ip| !ip.is_empty());
            let doc_path = format!("/Targets/{}/PrimaryTarget/Document", t.storage);
            let initial_panel_id = swx::stream(cfb, &doc_path).and_then(|d| actions::initial_panel_id(&d));

            // Variables
            let mut var_summary = OverviewVariables {
                total: 0,
                internal: 0,
                external: 0,
                with_alarm: 0,
                folders: 0,
                by_type: BTreeMap::new(),
            };
            if let Some(db) = tagdb.as_mut() {
                if db.select(k).is_ok() {
                    var_summary.folders = db.folders.len();
                    for v in db.variables(&t.name, false, false) {
                        var_summary.total += 1;
                        if v.source.eq_ignore_ascii_case("External") {
                            var_summary.external += 1;
                        } else {
                            var_summary.internal += 1;
                        }
                        if v.extra.contains_key("Alarm") || v.extra.contains_key("AlarmMessage") {
                            var_summary.with_alarm += 1;
                        }
                        *var_summary.by_type.entry(v.data_type).or_default() += 1;
                    }
                }
            }

            // Equipment + scan groups
            let mut equipment = Vec::new();
            for drv in &t.drivers {
                for eq in &drv.equipment {
                    let sg_details = if !eq.scan_group_details.is_empty() {
                        eq.scan_group_details.clone()
                    } else {
                        swx::read_scan_groups(cfb, &t.storage, &drv.storage, &eq.storage)
                            .unwrap_or_default()
                            .into_iter()
                            .map(map_scan_group)
                            .collect()
                    };
                    let scan_groups = if !sg_details.is_empty() {
                        sg_details.iter().map(|sg| sg.name.clone()).collect()
                    } else {
                        eq.scan_groups.clone()
                    };
                    let scan_rate = match sg_details.as_slice() {
                        [only] => only.scan_rate_display.clone(),
                        many if !many.is_empty() => {
                            let parts: Vec<String> = many
                                .iter()
                                .filter_map(|sg| sg.scan_rate_display.as_ref().map(|d| format!("{}={d}", sg.name)))
                                .collect();
                            (!parts.is_empty()).then(|| parts.join(", "))
                        }
                        _ => None,
                    };
                    equipment.push(OverviewEquipment {
                        driver: drv.name.clone(),
                        name: eq.name.clone(),
                        ip_address: eq.ip_address.clone(),
                        scan_groups,
                        scan_rate,
                    });
                }
            }

            // Panels
            let mut base = 0usize;
            let mut popup = 0usize;
            let mut master = 0usize;
            let mut list = Vec::new();
            for s in screens::list_screens(cfb, k, true) {
                let path = if s.group == screens::BASE {
                    base += 1;
                    format!("BP:\\{}", s.path())
                } else if s.group == screens::POPUP {
                    popup += 1;
                    s.path()
                } else if s.group == screens::MASTER {
                    master += 1;
                    s.path()
                } else {
                    s.path()
                };
                list.push(OverviewPanelEntry {
                    group: s.group.to_owned(),
                    path,
                    id: s.id,
                    objects: s.objects,
                });
            }
            let panels = OverviewPanels { total: list.len(), base, popup, master, list };

            // Actions
            let global_actions = actions_of(cfb, Some(&t.name)).map(|v| v.len()).unwrap_or(0);
            let panel_actions = panel_reports_of(cfb, Some(&t.name))
                .map(|reps| reps.iter().map(|r| r.actions.len()).sum())
                .unwrap_or(0);

            // Subsystems
            let subs = match subsystems::read_subsystems(cfb, k) {
                Ok(rep) => OverviewSubsystems {
                    security_enabled: rep.security.enabled,
                    security_groups: rep.security.groups.len(),
                    security_users: rep.security.users.len(),
                    recipe_groups: rep.recipes.groups.len(),
                    recipes: rep.recipes.groups.iter().map(|g| g.recipes.len()).sum(),
                    data_logging_groups: rep.data_logging.groups.len(),
                },
                Err(_) => OverviewSubsystems {
                    security_enabled: false,
                    security_groups: 0,
                    security_users: 0,
                    recipe_groups: 0,
                    recipes: 0,
                    data_logging_groups: 0,
                },
            };

            out_targets.push(OverviewTarget {
                name: t.name.clone(),
                model: t.model.clone(),
                hmi_type,
                resolution: t.resolution.clone(),
                ip_address: t.download.ip_address.clone(),
                eth2_ip,
                initial_panel_id,
                variables: var_summary,
                equipment,
                panels,
                global_actions,
                panel_actions,
                subsystems: subs,
            });
        }
        Ok(VdzOverviewResult {
            source,
            saved_version: fmt_info.saved_version.map(|v| v.to_string()),
            created_version: fmt_info.created_version.map(|v| v.to_string()),
            targets: out_targets,
        })
    }
}

pub(in crate::backend) fn map_validation_report(r: vdz_validate::ValidationReport) -> ValidationReport {
    ValidationReport {
        valid: r.valid,
        errors: r.errors,
        warnings: r.warnings,
        info: r.info,
        targets_checked: r.targets_checked,
        diagnostics: r
            .diagnostics
            .into_iter()
            .map(|d| ValidationDiagnostic {
                severity: match d.severity {
                    vdz_validate::DiagnosticSeverity::Error => DiagnosticSeverity::Error,
                    vdz_validate::DiagnosticSeverity::Warning => DiagnosticSeverity::Warning,
                    vdz_validate::DiagnosticSeverity::Info => DiagnosticSeverity::Info,
                },
                code: d.code,
                rule: d.rule,
                target: d.target,
                location: d.location,
                message: d.message,
                hint: d.hint,
            })
            .collect(),
        notes: r.notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Vd63Factory;

    #[test]
    fn overview_file_returns_compact_summary_on_real_vdz() {
        let backend = Vd63Factory::create_offline(&BackendConfig::default()).expect("offline backend");
        let cfg = backend.offline_analysis().expect("OfflineAnalysisOps");

        // Rejects missing file cleanly.
        let missing = std::env::temp_dir().join("vijeo-overview-nonexistent.vdz");
        assert!(cfg.overview_file(&missing, None).is_err());

        let sample = Path::new(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz");
        if !sample.is_file() {
            return;
        }
        let ov = cfg.overview_file(sample, None).expect("overview_file should succeed");
        assert_eq!(ov.source, sample);
        assert!(!ov.targets.is_empty());
        let t = &ov.targets[0];
        assert!(!t.name.is_empty());
        assert!(t.variables.total > 0);
        assert_eq!(t.variables.total, t.variables.internal + t.variables.external);
        assert!(!t.variables.by_type.is_empty());
        assert!(t.panels.total > 0);
        assert_eq!(t.panels.total, t.panels.base + t.panels.popup + t.panels.master);
        assert_eq!(t.panels.list.len(), t.panels.total);
        assert!(!t.equipment.is_empty());

        // Single-target filter works and matches.
        let filtered = cfg.overview_file(sample, Some(&t.name)).expect("filtered overview");
        assert_eq!(filtered.targets.len(), 1);
        assert_eq!(filtered.targets[0], *t);

        // Output JSON stays compact (well under 32 KB even for a full real project).
        let json = serde_json::to_string(&ov).expect("serialize overview");
        assert!(json.len() < 32 * 1024, "overview JSON unexpectedly large: {} bytes", json.len());
    }
}
