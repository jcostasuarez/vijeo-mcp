//! Ejecución transaccional multi-paso en memoria de `vdz_batch`.

use vijeo_core::*;

use crate::{actions, panel_ops, screens, subsystems, swx, validator};

use super::offline_ops::{
    apply_initial_panel_id, apply_variables_on_cfb, clone_panel_dispatch, map_action_edit_op, map_datalog_edit_op,
    map_recipe_edit_op, resolve_scan_group_location, select_single_target,
    swx_changes_from_extended, sync_scan_group_to_tagdb, target_index,
};
use super::{check_vdz_input, Cfb, Vd63Backend};

fn batch_step_kind(step: &VdzBatchStep) -> &'static str {
    match step {
        VdzBatchStep::Variables { .. } => "variables",
        VdzBatchStep::Config { .. } => "config",
        VdzBatchStep::PanelCreate { .. } => "panel_create",
        VdzBatchStep::PanelClone { .. } => "panel_clone",
        VdzBatchStep::PanelRename { .. } => "panel_rename",
        VdzBatchStep::PanelDelete { .. } => "panel_delete",
        VdzBatchStep::PanelFolderCreate { .. } => "panel_folder_create",
        VdzBatchStep::PanelEdit { .. } => "panel_edit",
        VdzBatchStep::PanelInsert { .. } => "panel_insert",
        VdzBatchStep::Actions { .. } => "actions",
        VdzBatchStep::EquipmentAdd { .. } => "equipment_add",
        VdzBatchStep::EquipmentRemove { .. } => "equipment_remove",
        VdzBatchStep::ScanGroupEdit { .. } => "scan_group_edit",
        VdzBatchStep::SecurityUsers { .. } => "security_users",
        VdzBatchStep::Recipes { .. } => "recipes",
        VdzBatchStep::DataLogging { .. } => "data_logging",
    }
}

fn build_result_to_validation_report(res: &BuildResult, target_name: &str) -> ValidationReport {
    let diagnostics: Vec<ValidationDiagnostic> = res
        .messages
        .iter()
        .map(|m| ValidationDiagnostic {
            severity: match m.severity {
                MessageSeverity::Error => DiagnosticSeverity::Error,
                MessageSeverity::Warning => DiagnosticSeverity::Warning,
            },
            code: m.code,
            rule: m.code.map(|c| format!("VD{c}")).unwrap_or_else(|| "VD0000".to_owned()),
            target: target_name.to_owned(),
            location: m.context.clone().unwrap_or_else(|| target_name.to_owned()),
            message: m.text.clone(),
            hint: None,
        })
        .collect();
    let errors = res.errors.max(0) as usize;
    let warnings = res.warnings.max(0) as usize;
    ValidationReport {
        valid: errors == 0,
        errors,
        warnings,
        info: 0,
        targets_checked: vec![target_name.to_owned()],
        diagnostics,
        notes: res.notes.clone(),
    }
}

fn enrich_step_error(idx: usize, total: usize, kind: &str, err: VijeoError) -> VijeoError {
    let prefix = format!("paso {}/{total} ({kind}) falló tras {idx} paso(s) previo(s) OK", idx + 1);
    match err {
        VijeoError::InvalidArgument { field, reason } => VijeoError::InvalidArgument {
            field,
            reason: format!("{prefix}: {reason}"),
        },
        other => VijeoError::invalid(format!("steps[{idx}]"), format!("{prefix}: {other}")),
    }
}

impl Vd63Backend {
    pub(super) fn run_vdz_batch(&self, req: &VdzBatchRequest) -> VijeoResult<VdzBatchResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        if req.steps.is_empty() {
            return Err(VijeoError::invalid("steps", "no hay ningún paso que ejecutar"));
        }
        let (dest, mut warnings) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let total_steps = req.steps.len();
        let total_progress = (total_steps + if req.validate_after { 2 } else { 1 }) as u64;
        report_progress(0, total_progress, "Abriendo .vdz en memoria...");
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let mut target_name = names[k].clone();

        // Capturar diagnóstico offline previo (paridad 100% + ScriptEngine.dll) para calcular delta/regresión.
        let pre_build = if req.validate_after {
            Some(self.validate_cfb_offline(&mut cfb, Some(target_name.as_str()))?)
        } else {
            None
        };

        let mut step_summaries = Vec::with_capacity(total_steps);
        for (idx, step) in req.steps.iter().enumerate() {
            report_progress((idx + 1) as u64, total_progress, &format!("Ejecutando paso {}/{total_steps}...", idx + 1));
            let summary = self
                .execute_batch_step(&mut cfb, k, &mut target_name, idx, step, &mut warnings)
                .map_err(|e| enrich_step_error(idx, total_steps, batch_step_kind(step), e))?;
            step_summaries.push(summary);
        }

        let (validation, validation_diff) = if let Some(pre) = pre_build {
            report_progress((total_steps + 1) as u64, total_progress, "Validando resultado del lote...");
            let post = self.validate_cfb_offline(&mut cfb, Some(target_name.as_str()))?;
            let diff = validator::diff::diff_build_results(&pre, &post);
            let rep = build_result_to_validation_report(&post, &target_name);
            if req.fail_on_validation_errors && diff.regression {
                let err_msgs: Vec<String> = diff
                    .added
                    .iter()
                    .filter(|d| d.severity.eq_ignore_ascii_case("error"))
                    .take(5)
                    .map(|d| {
                        let code = d.code.map(|c| format!("VD{c}")).unwrap_or_else(|| "VD".to_owned());
                        match &d.context {
                            Some(ctx) => format!("[{code}] {ctx}: {}", d.text),
                            None => format!("[{code}] {}", d.text),
                        }
                    })
                    .collect();
                let new_errs = diff.after_errors.saturating_sub(diff.before_errors).max(err_msgs.len() as u32);
                return Err(VijeoError::invalid(
                    "validate_after",
                    format!(
                        "la validación tras el lote introdujo {new_errs} error(es) nuevo(s) (total: {}): {}; no se escribió nada",
                        diff.after_errors,
                        err_msgs.join("; ")
                    ),
                ));
            }
            (Some(rep), serde_json::to_value(&diff).ok())
        } else {
            (None, None)
        };

        let written = if req.dry_run {
            warnings.push("dry_run: no se escribió nada".into());
            false
        } else {
            report_progress(total_progress, total_progress, "Escribiendo .vdz atómicamente...");
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            true
        };

        Ok(VdzBatchResult {
            path: dest,
            written,
            target: target_name,
            steps_executed: step_summaries.len(),
            step_summaries,
            validation,
            validation_diff,
            warnings,
        })
    }

    fn execute_batch_step(
        &self,
        cfb: &mut Cfb,
        k: usize,
        target_name: &mut String,
        idx: usize,
        step: &VdzBatchStep,
        warnings: &mut Vec<String>,
    ) -> VijeoResult<String> {
        let step_field = format!("steps[{idx}]");
        match step {
            VdzBatchStep::Variables { operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations está vacío"));
                }
                let (_, changes, _, _) =
                    apply_variables_on_cfb(cfb, Some(target_name.as_str()), operations, &format!("{step_field}.operations"), warnings, true)?;
                Ok(format!("variables: {} operación(es) ({})", changes.len(), changes.join("; ")))
            }
            VdzBatchStep::Config { changes } => {
                if changes.download.is_none()
                    && changes.eth2.is_none()
                    && changes.props.is_none()
                    && changes.drivers.is_empty()
                    && changes.equipment.is_empty()
                {
                    return Err(VijeoError::invalid(&step_field, "config no tiene cambios"));
                }
                let targets = swx::read_targets(cfb, None);
                let t = select_single_target(targets, Some(target_name.as_str()))?;
                let dual = t.model.as_deref().and_then(|m| self.catalog.get().ok()?.dual_ethernet(m)).unwrap_or(false);
                let swx_changes = swx_changes_from_extended(changes);
                let mut edit = swx::edit_target_extended(cfb, &t, &swx_changes, dual)?;
                if let Some(ch) = apply_initial_panel_id(cfb, &t, changes)? {
                    edit.changes.push(ch);
                }
                if let Some(new_name) = changes.props.as_ref().and_then(|p| p.new_name.as_deref()) {
                    let trimmed = new_name.trim();
                    if !trimmed.is_empty() {
                        *target_name = trimmed.to_owned();
                    }
                }
                Ok(format!("config: {} cambio(s)", edit.changes.len()))
            }
            VdzBatchStep::PanelCreate { name, folder } => {
                let created = screens::create_panel(cfb, k, name, folder.as_deref()).map_err(|e| VijeoError::invalid(&step_field, e))?;
                Ok(format!("panel_create: BP:\\{} (id={})", created.path, created.id))
            }
            VdzBatchStep::PanelClone {
                group,
                source_panel,
                new_name,
                dest_folder,
                empty,
                panel_id,
                master_panel_id,
            } => {
                let created = clone_panel_dispatch(
                    cfb,
                    k,
                    group.as_deref(),
                    source_panel,
                    new_name,
                    dest_folder.as_deref(),
                    *empty,
                    *panel_id,
                    *master_panel_id,
                )
                .map_err(|e| VijeoError::invalid(&step_field, e))?;
                let disp = if created.group == screens::BASE {
                    format!("BP:\\{}", created.path)
                } else {
                    created.path
                };
                Ok(format!("panel_clone: {disp} (id={})", created.id))
            }
            VdzBatchStep::PanelRename { group, panel, new_name } => {
                let renamed = screens::rename_panel(cfb, k, group.as_deref(), panel, new_name).map_err(|e| VijeoError::invalid(&step_field, e))?;
                Ok(format!("panel_rename: {} → {}", renamed.old_path, renamed.path))
            }
            VdzBatchStep::PanelDelete { group, panel, force } => {
                let deleted = screens::delete_panel(cfb, k, group.as_deref(), panel, *force).map_err(|e| VijeoError::invalid(&step_field, e))?;
                if !deleted.dangling_references.is_empty() {
                    warnings.push(format!("{step_field}: {} referencia(s) colgante(s) al borrar {}", deleted.dangling_references.len(), deleted.path));
                }
                Ok(format!("panel_delete: {} (id={})", deleted.path, deleted.id))
            }
            VdzBatchStep::PanelFolderCreate { path } => {
                let created = screens::create_folder(cfb, k, path).map_err(|e| VijeoError::invalid(&step_field, e))?;
                Ok(format!("panel_folder_create: {}", created.path))
            }
            VdzBatchStep::PanelEdit { group, panel, operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations está vacío"));
                }
                let res = panel_ops::edit_panel_offline_with_frame(
                    cfb,
                    k,
                    group.as_deref(),
                    panel,
                    operations,
                    Some(&self.inst.frame_dir),
                    false,
                )
                .map_err(|e| VijeoError::invalid(&step_field, e))?;
                warnings.extend(res.warnings);
                Ok(format!("panel_edit ({}): {} cambio(s)", res.screen.path(), res.changes.len()))
            }
            VdzBatchStep::PanelInsert { group, panel, items } => {
                if items.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "items está vacío"));
                }
                let res = panel_ops::insert_panel_offline(
                    cfb,
                    k,
                    group.as_deref(),
                    panel,
                    items,
                    Some(&self.inst.frame_dir),
                    false,
                )
                .map_err(|e| VijeoError::invalid(&step_field, e))?;
                warnings.extend(res.warnings);
                Ok(format!("panel_insert ({}): {} cambio(s)", res.screen.path(), res.changes.len()))
            }
            VdzBatchStep::Actions { operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations está vacío"));
                }
                let ops: Vec<actions::ActionEditOp> = operations.iter().map(map_action_edit_op).collect();
                let outcome = actions::edit_actions_offline(cfb, k, &ops, Some(&self.inst.frame_dir), false)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?;
                warnings.extend(outcome.warnings);
                Ok(format!("actions: {} cambio(s) (global_count={})", outcome.changes.len(), outcome.global_count))
            }
            VdzBatchStep::EquipmentAdd {
                driver,
                name,
                ip,
                port,
                unit_id,
                scan_rate_ms,
            } => {
                let targets = swx::read_targets(cfb, None);
                let t = select_single_target(targets, Some(target_name.as_str()))?;
                let swx_req = swx::OfflineEquipmentAdd {
                    driver: driver.clone(),
                    name: name.clone(),
                    clone_from: None,
                    ip_address: ip.clone(),
                    port: *port,
                    unit_id: *unit_id,
                    scan_group_name: None,
                    scan_rate_ms: *scan_rate_ms,
                };
                let added = swx::add_equipment_offline(cfb, &t.storage, &swx_req)?;
                sync_scan_group_to_tagdb(cfb, &t.name, added.ns_scan_group_id, &added.scan_group.name)?;
                Ok(format!("equipment_add: {}/{} (SG {})", added.driver, added.equipment.name, added.scan_group.name))
            }
            VdzBatchStep::EquipmentRemove { driver, name } => {
                let targets = swx::read_targets(cfb, None);
                let t = select_single_target(targets, Some(target_name.as_str()))?;
                let removed = swx::remove_equipment_offline(cfb, &t.storage, driver, name)?;
                Ok(format!("equipment_remove: {}/{}", removed.driver, removed.equipment))
            }
            VdzBatchStep::ScanGroupEdit {
                driver,
                equipment,
                scan_group,
                scan_rate_ms,
                new_name,
            } => {
                let targets = swx::read_targets(cfb, None);
                let t = select_single_target(targets, Some(target_name.as_str()))?;
                let sg_needle = scan_group.trim();
                let (_, drv_storage, _, eq_storage) =
                    resolve_scan_group_location(cfb, &t, driver.as_deref(), equipment.as_deref(), sg_needle)?;
                let swx_changes = swx::ScanGroupChanges { new_name: new_name.clone(), scan_rate_ms: *scan_rate_ms };
                let changes = swx::edit_scan_group(cfb, &t.storage, &drv_storage, &eq_storage, sg_needle, &swx_changes)?;
                Ok(format!("scan_group_edit ({sg_needle}): {} cambio(s)", changes.len()))
            }
            VdzBatchStep::SecurityUsers { operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations está vacío"));
                }
                let mut count = 0usize;
                for (oi, op) in operations.iter().enumerate() {
                    match op {
                        SecurityUserEditOp::Add { name, password, description, group } => {
                            subsystems::add_user(cfb, k, name, password, description, group.as_deref())?;
                            count += 1;
                        }
                        SecurityUserEditOp::Set { name, password, description, group } => {
                            let grp = group.as_ref().map(|g| g.as_deref());
                            subsystems::set_user(cfb, k, name, password.as_deref(), description.as_deref(), grp)?;
                            count += 1;
                        }
                        SecurityUserEditOp::Remove { name } => {
                            if !subsystems::remove_user(cfb, k, name)? {
                                return Err(VijeoError::invalid(
                                    format!("{step_field}.operations[{oi}]"),
                                    format!("no existe ningún usuario «{}»", name.trim()),
                                ));
                            }
                            count += 1;
                        }
                        SecurityUserEditOp::AddGroup { name, level } => {
                            subsystems::add_group(cfb, k, name, *level)?;
                            count += 1;
                        }
                        SecurityUserEditOp::RemoveGroup { name } => {
                            if !subsystems::remove_group(cfb, k, name)? {
                                return Err(VijeoError::invalid(
                                    format!("{step_field}.operations[{oi}]"),
                                    format!("no existe ningún grupo de seguridad «{}»", name.trim()),
                                ));
                            }
                            count += 1;
                        }
                    }
                }
                Ok(format!("security_users: {count} operación(es)"))
            }
            VdzBatchStep::Recipes { operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations está vacío"));
                }
                let ops: Vec<subsystems::RecipeEditOp> = operations.iter().map(map_recipe_edit_op).collect();
                let outcome = subsystems::edit_recipes_offline(cfb, k, &ops, false)?;
                warnings.extend(outcome.warnings);
                Ok(format!("recipes: {} cambio(s)", outcome.changes.len()))
            }
            VdzBatchStep::DataLogging { operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations está vacío"));
                }
                let ops: Vec<subsystems::DataLogEditOp> = operations.iter().map(map_datalog_edit_op).collect();
                let outcome = subsystems::edit_data_logging_offline(cfb, k, &ops, false)?;
                warnings.extend(outcome.warnings);
                Ok(format!("data_logging: {} cambio(s)", outcome.changes.len()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enriches_batch_step_errors_with_position_and_kind() {
        let err = enrich_step_error(2, 5, "panel_edit", VijeoError::invalid("steps[2]", "no existe el panel «Foo»"));
        match err {
            VijeoError::InvalidArgument { field, reason } => {
                assert_eq!(field, "steps[2]");
                assert_eq!(reason, "paso 3/5 (panel_edit) falló tras 2 paso(s) previo(s) OK: no existe el panel «Foo»");
            }
            other => panic!("expected InvalidArgument, got {other:?}"),
        }

        let err2 = enrich_step_error(0, 3, "config", VijeoError::TargetNotFound("Missing".into()));
        let msg = err2.to_string();
        assert!(msg.contains("paso 1/3 (config) falló tras 0 paso(s) previo(s) OK"), "{msg}");
        assert!(msg.contains("Missing"), "{msg}");
    }

    #[test]
    fn vdz_batch_rolls_back_on_parity_regression() {
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
        if !corpus.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join("vijeo-batch-parity-rollback");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let work = dir.join("work.vdz");
        std::fs::copy(&corpus, &work).unwrap();
        let before_bytes = std::fs::read(&work).unwrap();

        let backend = crate::Vd63Factory::create_offline(&BackendConfig::default()).unwrap();
        let cfg = backend.config().unwrap();

        // Borrar un panel referenciado con force=true deja referencias colgantes (Error 2010),
        // lo que provoca una regresión en el validador de paridad y debe hacer rollback atómico.
        let req = VdzBatchRequest {
            path: work.clone(),
            target: None,
            steps: vec![VdzBatchStep::PanelDelete {
                group: None,
                panel: "Energy".into(),
                force: true,
            }],
            save_as: None,
            overwrite: true,
            validate_after: true,
            fail_on_validation_errors: true,
            dry_run: false,
        };
        let err = cfg.vdz_batch(&req).expect_err("debería hacer rollback por regresión de validación");
        let msg = err.to_string();
        assert!(msg.contains("no se escribió nada") && msg.contains("error(es) nuevo(s)"), "{msg}");
        assert_eq!(std::fs::read(&work).unwrap(), before_bytes, "el .vdz no debe modificarse tras rollback");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
