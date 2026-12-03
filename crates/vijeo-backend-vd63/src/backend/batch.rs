//! In-memory multi-step transactional execution for `vdz_batch`.

use vijeo_core::*;

use crate::{actions, panel_ops, screens, subsystems, swx, validator, vdz};

use super::offline_ops::{
    apply_extended_target_settings, apply_initial_panel_id, apply_language_edit_ops_on_cfb,
    apply_security_user_edit_op, apply_variables_on_cfb, build_panel_props_edit_changes, check_vdz_or_swx_input,
    clone_panel_dispatch, collect_welcome_screen_data_ops, insert_panel_items_offline, map_action_edit_op,
    map_datalog_edit_op, map_recipe_edit_op, resolve_scan_group_location, resolve_src_vdz_target_index,
    select_single_target, swx_changes_from_extended, sync_equipment_remove_in_tagdb, sync_equipment_renames_in_tagdb,
    sync_scan_group_rename_in_tagdb, sync_scan_group_to_tagdb, target_index,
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
        VdzBatchStep::PanelFolderRename { .. } => "panel_folder_rename",
        VdzBatchStep::PanelEdit { .. } => "panel_edit",
        VdzBatchStep::PanelInsert { .. } => "panel_insert",
        VdzBatchStep::Actions { .. } => "actions",
        VdzBatchStep::EquipmentAdd { .. } => "equipment_add",
        VdzBatchStep::EquipmentRemove { .. } => "equipment_remove",
        VdzBatchStep::EquipmentRename { .. } => "equipment_rename",
        VdzBatchStep::ScanGroupEdit { .. } => "scan_group_edit",
        VdzBatchStep::SecurityUsers { .. } => "security_users",
        VdzBatchStep::Recipes { .. } => "recipes",
        VdzBatchStep::DataLogging { .. } => "data_logging",
        VdzBatchStep::PopupWindowEdit { .. } => "popup_window_edit",
        VdzBatchStep::TargetMigrate { .. } => "target_migrate",
        VdzBatchStep::PanelPropsEdit { .. } => "panel_props_edit",
        VdzBatchStep::PanelMove { .. } => "panel_move",
        VdzBatchStep::PanelFolderDelete { .. } => "panel_folder_delete",
        VdzBatchStep::PanelImport { .. } => "panel_import",
        VdzBatchStep::Languages { .. } => "languages",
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
    let prefix = format!("step {}/{total} ({kind}) failed after {idx} previous OK step(s)", idx + 1);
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
            return Err(VijeoError::invalid("steps", "no steps to execute"));
        }
        let (dest, mut warnings) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let total_steps = req.steps.len();
        let total_progress = (total_steps + if req.validate_after { 2 } else { 1 }) as u64;
        report_progress(0, total_progress, "Opening .vdz in memory...");
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let mut target_name = names[k].clone();

        // Capture prior offline diagnostics (100% parity + ScriptEngine.dll) to compute delta/regression.
        let pre_build = if req.validate_after {
            Some(self.validate_cfb_offline(&mut cfb, Some(target_name.as_str()))?)
        } else {
            None
        };

        let mut step_summaries = Vec::with_capacity(total_steps);
        let mut data_ops: Vec<vdz::DataFileOp> = Vec::new();
        for (idx, step) in req.steps.iter().enumerate() {
            report_progress((idx + 1) as u64, total_progress, &format!("Executing step {}/{total_steps}...", idx + 1));
            let summary = self
                .execute_batch_step(&mut cfb, k, &mut target_name, idx, step, &mut warnings, &mut data_ops)
                .map_err(|e| enrich_step_error(idx, total_steps, batch_step_kind(step), e))?;
            step_summaries.push(summary);
        }

        let (validation, validation_diff) = if let Some(pre) = pre_build {
            report_progress((total_steps + 1) as u64, total_progress, "Validating batch result...");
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
                        "post-batch validation introduced {new_errs} new error(s) (total: {}): {}; nothing was written",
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
            warnings.push("dry_run: nothing was written".into());
            false
        } else {
            report_progress(total_progress, total_progress, "Writing .vdz atomically...");
            self.write_modified_vdz_with_data_files(&req.path, &dest, cfb, &data_ops)?;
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

    #[allow(clippy::too_many_arguments)]
    fn execute_batch_step(
        &self,
        cfb: &mut Cfb,
        k: usize,
        target_name: &mut String,
        idx: usize,
        step: &VdzBatchStep,
        warnings: &mut Vec<String>,
        data_ops: &mut Vec<vdz::DataFileOp>,
    ) -> VijeoResult<String> {
        let step_field = format!("steps[{idx}]");
        match step {
            VdzBatchStep::Variables { operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations is empty"));
                }
                let (_, changes, _, _) =
                    apply_variables_on_cfb(cfb, Some(target_name.as_str()), operations, &format!("{step_field}.operations"), warnings, true)?;
                Ok(format!("variables: {} operation(s) ({})", changes.len(), changes.join("; ")))
            }
            VdzBatchStep::Config { changes } => {
                if changes.download.is_none()
                    && changes.eth2.is_none()
                    && changes.props.is_none()
                    && changes.extended.is_none()
                    && changes.drivers.is_empty()
                    && changes.equipment.is_empty()
                {
                    return Err(VijeoError::invalid(&step_field, "config has no changes"));
                }
                let targets = swx::read_targets(cfb, None);
                let t = select_single_target(targets, Some(target_name.as_str()))?;
                let dual = t.model.as_deref().and_then(|m| self.catalog.get().ok()?.dual_ethernet(m)).unwrap_or(false);
                let (splash_override, ops) = collect_welcome_screen_data_ops(&t, changes)?;
                let mut swx_changes = swx_changes_from_extended(changes)?;
                if let Some(fname) = splash_override {
                    let p = swx_changes.props.get_or_insert_with(Default::default);
                    p.welcome_screen_file = Some(fname);
                    if p.welcome_screen_enabled.is_none() {
                        p.welcome_screen_enabled = Some(true);
                    }
                }
                let data_count = ops.len();
                data_ops.extend(ops);
                let mut edit = swx::edit_target_extended(cfb, &t, &swx_changes, dual)?;
                if !edit.renamed_equipment.is_empty() {
                    sync_equipment_renames_in_tagdb(cfb, k, &edit.expected.name, &edit.renamed_equipment, warnings)?;
                }
                if let Some(ch) = apply_initial_panel_id(cfb, &t, changes)? {
                    edit.changes.push(ch);
                }
                let ext_changes = apply_extended_target_settings(cfb, &t, changes)?;
                edit.changes.extend(ext_changes);
                if let Some(new_name) = changes.props.as_ref().and_then(|p| p.new_name.as_deref()) {
                    let trimmed = new_name.trim();
                    if !trimmed.is_empty() {
                        *target_name = trimmed.to_owned();
                    }
                }
                Ok(format!("config: {} change(s)", edit.changes.len() + data_count))
            }
            VdzBatchStep::PanelCreate { kind, name, folder } => {
                let created = match kind {
                    PanelKind::Base => screens::create_panel(cfb, k, name, folder.as_deref())
                        .map_err(|e| VijeoError::invalid(&step_field, e))?,
                    PanelKind::Master => screens::create_master_panel(cfb, k, name, folder.as_deref())
                        .map_err(|e| VijeoError::invalid(&step_field, e))?,
                    PanelKind::Popup => {
                        if folder.as_deref().is_some_and(|f| !f.trim().is_empty()) {
                            return Err(VijeoError::invalid(
                                &step_field,
                                "folder is only supported when creating base or master panels (not popup windows)",
                            ));
                        }
                        screens::create_popup_window(cfb, k, name)
                            .map_err(|e| VijeoError::invalid(&step_field, e))?
                    }
                };
                let disp = if created.group == screens::BASE {
                    format!("BP:\\{}", created.path)
                } else {
                    created.path
                };
                Ok(format!("panel_create: {disp} (id={})", created.id))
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
            VdzBatchStep::PanelRename { kind, group, panel, new_name } => {
                let popup_window = *kind == Some(PanelKind::Popup) && !panel.contains('\\') && !panel.contains('/');
                let renamed = screens::rename_panel_with_kind(cfb, k, group.as_deref(), popup_window, panel, new_name)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?;
                if renamed.group == screens::POPUP && !renamed.path.contains('\\') && !renamed.old_path.is_empty() {
                    let script_hits = screens::popup_window_script_references(cfb, k, &renamed.old_path);
                    if !script_hits.is_empty() {
                        warnings.push(format!(
                            "{step_field}: script(s) still reference old popup window «{}» (LPopupWindow, not rewritten): {}",
                            renamed.old_path,
                            script_hits.join("; ")
                        ));
                    }
                }
                Ok(format!("panel_rename: {} → {}", renamed.old_path, renamed.path))
            }
            VdzBatchStep::PanelDelete { group, panel, force } => {
                let deleted = screens::delete_panel(cfb, k, group.as_deref(), panel, *force).map_err(|e| VijeoError::invalid(&step_field, e))?;
                if !deleted.dangling_references.is_empty() {
                    warnings.push(format!("{step_field}: {} dangling reference(s) left after deleting {}", deleted.dangling_references.len(), deleted.path));
                }
                Ok(format!("panel_delete: {} (id={})", deleted.path, deleted.id))
            }
            VdzBatchStep::PanelFolderCreate { path } => {
                let created = screens::create_folder(cfb, k, path).map_err(|e| VijeoError::invalid(&step_field, e))?;
                Ok(format!("panel_folder_create: {}", created.path))
            }
            VdzBatchStep::PanelFolderRename { group, path, new_name } => {
                let renamed = screens::rename_folder(cfb, k, group.as_deref(), path, new_name)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?;
                Ok(format!("panel_folder_rename: {} → {}", path, renamed.path))
            }
            VdzBatchStep::PanelEdit { group, panel, operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations is empty"));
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
                Ok(format!("panel_edit ({}): {} change(s)", res.screen.path(), res.changes.len()))
            }
            VdzBatchStep::PanelInsert { group, panel, items } => {
                if items.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "items is empty"));
                }
                let res = insert_panel_items_offline(
                    cfb,
                    k,
                    group.as_deref(),
                    panel,
                    items,
                    Some(&self.inst.frame_dir),
                    false,
                )?;
                warnings.extend(res.warnings);
                Ok(format!("panel_insert ({}): {} change(s)", res.screen.path(), res.changes.len()))
            }
            VdzBatchStep::Actions { operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations is empty"));
                }
                let ops: Vec<actions::ActionEditOp> = operations.iter().map(map_action_edit_op).collect();
                let outcome = actions::edit_actions_offline(cfb, k, &ops, Some(&self.inst.frame_dir), false)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?;
                warnings.extend(outcome.warnings);
                Ok(format!("actions: {} change(s) (global_count={})", outcome.changes.len(), outcome.global_count))
            }
            VdzBatchStep::EquipmentAdd {
                driver,
                name,
                clone_from,
                ip,
                port,
                unit_id,
                scan_mode,
                scan_interval,
                scan_rate_ms,
            } => {
                let targets = swx::read_targets(cfb, None);
                let t = select_single_target(targets, Some(target_name.as_str()))?;
                let resolved_rate = resolve_scan_rate_ms(*scan_mode, scan_interval.as_deref(), *scan_rate_ms)?;
                let swx_req = swx::OfflineEquipmentAdd {
                    driver: driver.clone(),
                    name: name.clone(),
                    clone_from: clone_from.clone(),
                    ip_address: ip.clone(),
                    port: *port,
                    unit_id: *unit_id,
                    scan_group_name: None,
                    scan_rate_ms: resolved_rate,
                };
                let added = swx::add_equipment_offline(cfb, &t.storage, &swx_req)?;
                sync_scan_group_to_tagdb(cfb, &t.name, added.ns_scan_group_id, &added.equipment.name)?;
                warnings.extend(added.warnings);
                let tpl = added
                    .cloned_from
                    .as_deref()
                    .map(|s| format!(", cloned_from={s}"))
                    .unwrap_or_default();
                let rate_txt = added
                    .scan_group
                    .scan_rate_ms
                    .map(|ms| format!(", {}", format_scan_rate(ms)))
                    .unwrap_or_default();
                Ok(format!(
                    "equipment_add: {}/{} (SG {}{rate_txt}{tpl})",
                    added.driver, added.equipment.name, added.scan_group.name
                ))
            }
            VdzBatchStep::EquipmentRemove { driver, name } => {
                let targets = swx::read_targets(cfb, None);
                let t = select_single_target(targets, Some(target_name.as_str()))?;
                let removed = swx::remove_equipment_offline(cfb, &t.storage, driver, name)?;
                sync_equipment_remove_in_tagdb(
                    cfb,
                    &t.name,
                    &removed.equipment,
                    &removed.removed_scan_groups,
                    &removed.removed_scan_group_ns_ids,
                )?;
                Ok(format!("equipment_remove: {}/{}", removed.driver, removed.equipment))
            }
            VdzBatchStep::EquipmentRename { driver, name, new_name } => {
                let targets = swx::read_targets(cfb, None);
                let t = select_single_target(targets, Some(target_name.as_str()))?;
                let renamed = swx::rename_equipment_offline(cfb, &t.storage, driver.as_deref(), name, new_name)?;
                if renamed.old_name != renamed.new_name {
                    sync_equipment_renames_in_tagdb(cfb, k, &t.name, std::slice::from_ref(&renamed), warnings)?;
                }
                Ok(format!(
                    "equipment_rename: {}/{} → {}",
                    renamed.driver, renamed.old_name, renamed.new_name
                ))
            }
            VdzBatchStep::ScanGroupEdit {
                driver,
                equipment,
                scan_group,
                scan_mode,
                scan_interval,
                scan_rate_ms,
                new_name,
            } => {
                let targets = swx::read_targets(cfb, None);
                let t = select_single_target(targets, Some(target_name.as_str()))?;
                let resolved_rate = resolve_scan_rate_ms(*scan_mode, scan_interval.as_deref(), *scan_rate_ms)?;
                let (_, drv_storage, eq_name, eq_storage, resolved_sg) = resolve_scan_group_location(
                    cfb,
                    &t,
                    driver.as_deref(),
                    equipment.as_deref(),
                    scan_group.as_deref(),
                )?;
                let swx_changes = swx::ScanGroupChanges { new_name: new_name.clone(), scan_rate_ms: resolved_rate };
                let changes = swx::edit_scan_group(cfb, &t.storage, &drv_storage, &eq_storage, &resolved_sg, &swx_changes)?;
                if let Some(nn) = new_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    if !resolved_sg.eq_ignore_ascii_case(nn) || resolved_sg != nn {
                        sync_scan_group_rename_in_tagdb(cfb, &t.name, &resolved_sg, nn)?;
                    }
                }
                Ok(format!("scan_group_edit ({eq_name}/{resolved_sg}): {} change(s)", changes.len()))
            }
            VdzBatchStep::SecurityUsers { operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations is empty"));
                }
                let mut count = 0usize;
                for (oi, op) in operations.iter().enumerate() {
                    apply_security_user_edit_op(cfb, k, op, &format!("{step_field}.operations[{oi}]"))?;
                    count += 1;
                }
                Ok(format!("security_users: {count} operation(s)"))
            }
            VdzBatchStep::Recipes { operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations is empty"));
                }
                let ops: Vec<subsystems::RecipeEditOp> = operations.iter().map(map_recipe_edit_op).collect();
                let outcome = subsystems::edit_recipes_offline(cfb, k, &ops, false)?;
                warnings.extend(outcome.warnings);
                Ok(format!("recipes: {} change(s)", outcome.changes.len()))
            }
            VdzBatchStep::DataLogging { operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations is empty"));
                }
                let ops: Vec<subsystems::DataLogEditOp> = operations.iter().map(map_datalog_edit_op).collect();
                let outcome = subsystems::edit_data_logging_offline(cfb, k, &ops, false)?;
                warnings.extend(outcome.warnings);
                Ok(format!("data_logging: {} change(s)", outcome.changes.len()))
            }
            VdzBatchStep::PopupWindowEdit {
                window,
                width,
                height,
                top,
                left,
                mode,
                always_on_top,
                window_style,
                lock_out_base_panel,
                description,
            } => {
                let parsed_mode = match mode {
                    Some(m) => Some(screens::PageListProps::parse_mode(m).map_err(|e| VijeoError::invalid(&step_field, e))?),
                    None => None,
                };
                let parsed_style = match window_style {
                    Some(s) => Some(screens::PageListProps::parse_style(s).map_err(|e| VijeoError::invalid(&step_field, e))?),
                    None => None,
                };
                let spec = screens::PopupWindowEditChanges {
                    width: *width,
                    height: *height,
                    top: *top,
                    left: *left,
                    mode: parsed_mode,
                    always_on_top: *always_on_top,
                    window_style: parsed_style,
                    lock_out_base_panel: *lock_out_base_panel,
                    description: description.clone(),
                };
                let edited = screens::edit_popup_window(cfb, k, window, &spec, false)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?;
                Ok(format!(
                    "popup_window_edit ({}): {} change(s) ({}x{})",
                    edited.window.name,
                    edited.changes.len(),
                    edited.window.width,
                    edited.window.height
                ))
            }
            VdzBatchStep::TargetMigrate { model, display, family, resolution } => {
                let outcome = self.apply_target_migrate_on_cfb(
                    cfb,
                    k,
                    model,
                    display.as_deref(),
                    family.as_deref(),
                    resolution.as_deref(),
                )?;
                Ok(format!(
                    "target_migrate: {} ({}) → {} ({})",
                    outcome.before_model.as_deref().unwrap_or("?"),
                    outcome.before_resolution.as_deref().unwrap_or("?"),
                    outcome.after_model,
                    outcome.after_resolution
                ))
            }
            VdzBatchStep::PanelPropsEdit {
                group,
                panel,
                back_color,
                description,
                security_group,
                publish_to_webgate,
                publish_to,
                panel_id,
            } => {
                let changes_spec = build_panel_props_edit_changes(
                    back_color.as_deref(),
                    description.as_deref(),
                    security_group.as_deref(),
                    *publish_to_webgate,
                    publish_to.as_deref(),
                    *panel_id,
                )?;
                let edited = screens::edit_panel_props(cfb, k, group.as_deref(), panel, &changes_spec, false)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?;
                Ok(format!(
                    "panel_props_edit ({}): {} change(s)",
                    edited.panel.path,
                    edited.changes.len()
                ))
            }
            VdzBatchStep::PanelMove { group, panel, dest_folder } => {
                let dest = dest_folder.as_deref().map(str::trim).filter(|s| !s.is_empty());
                let moved = screens::move_panel(cfb, k, group.as_deref(), panel, dest)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?;
                Ok(format!("panel_move: {} → {} (id={})", moved.old_path, moved.path, moved.id))
            }
            VdzBatchStep::PanelFolderDelete { group, path, recursive, force } => {
                let deleted = screens::delete_panel_folder(cfb, k, group.as_deref(), path, *recursive, *force)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?;
                if !deleted.dangling_references.is_empty() {
                    warnings.push(format!(
                        "{step_field}: {} dangling reference(s) left after deleting folder {}",
                        deleted.dangling_references.len(),
                        deleted.path
                    ));
                }
                Ok(format!(
                    "panel_folder_delete: {} ({} panel(s), {} subfolder(s))",
                    deleted.path,
                    deleted.deleted_panels.len(),
                    deleted.deleted_subfolders.len()
                ))
            }
            VdzBatchStep::PanelImport {
                from_vdz,
                from_target,
                from_group,
                from_panel,
                name,
                folder,
                replace,
            } => {
                check_vdz_or_swx_input(&format!("{step_field}.from_vdz"), from_vdz)?;
                let src_k = resolve_src_vdz_target_index(from_vdz, from_target.as_deref(), &format!("{step_field}.from_target"))?;
                let replacements: Vec<(String, String)> = replace.iter().map(|r| (r.old.clone(), r.new.clone())).collect();
                let opts = panel_ops::CrossVdzPanelImportOptions {
                    src_vdz_path: from_vdz,
                    src_target_index: src_k,
                    src_group: from_group.as_deref(),
                    src_panel: from_panel,
                    dst_name: name.as_deref(),
                    dst_folder: folder.as_deref(),
                    replacements: &replacements,
                    dry_run: false,
                };
                let res = panel_ops::import_panel_from_vdz(cfb, k, &opts)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?;
                warnings.extend(res.insert.warnings);
                let disp = if res.created.group == screens::BASE {
                    format!("BP:\\{}", res.created.path)
                } else {
                    res.created.path
                };
                Ok(format!(
                    "panel_import: {disp} (id={}, {} object(s))",
                    res.created.id,
                    res.insert.objects.len()
                ))
            }
            VdzBatchStep::Languages { operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations is empty"));
                }
                let (changes, info) =
                    apply_language_edit_ops_on_cfb(cfb, k, operations, &format!("{step_field}.operations"), false)?;
                Ok(format!(
                    "languages: {} operation(s) ({} language(s))",
                    changes.len(),
                    info.languages.len()
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enriches_batch_step_errors_with_position_and_kind() {
        let err = enrich_step_error(2, 5, "panel_edit", VijeoError::invalid("steps[2]", "panel \"Foo\" does not exist"));
        match err {
            VijeoError::InvalidArgument { field, reason } => {
                assert_eq!(field, "steps[2]");
                assert_eq!(reason, "step 3/5 (panel_edit) failed after 2 previous OK step(s): panel \"Foo\" does not exist");
            }
            other => panic!("expected InvalidArgument, got {other:?}"),
        }

        let err2 = enrich_step_error(0, 3, "config", VijeoError::TargetNotFound("Missing".into()));
        let msg = err2.to_string();
        assert!(msg.contains("step 1/3 (config) failed after 0 previous OK step(s)"), "{msg}");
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

        // Deleting a referenced panel with force=true leaves dangling references (Error 2010),
        // which triggers a regression in the parity validator and must perform an atomic rollback.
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
        let err = cfg.vdz_batch(&req).expect_err("should roll back on validation regression");
        let msg = err.to_string();
        assert!(msg.contains("nothing was written") && msg.contains("new error(s)"), "{msg}");
        assert_eq!(std::fs::read(&work).unwrap(), before_bytes, "the .vdz must not be modified after rollback");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vdz_batch_equipment_add_wires_clone_from_and_rejects_heterogeneous_omission() {
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
        if !corpus.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join("vijeo-batch-equip-clone-from");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let work = dir.join("work.vdz");
        std::fs::copy(&corpus, &work).unwrap();

        let backend = crate::Vd63Factory::create_offline(&BackendConfig::default()).unwrap();
        let cfg = backend.config().unwrap();

        // 1. Add SET3_PLC_MT and give it a different word_order (4 vs 6) via ExtendedTargetConfigChanges.
        let step_add_set3: VdzBatchStep = serde_json::from_value(serde_json::json!({
            "step": "equipment_add",
            "driver": "ModbusTCP",
            "name": "SET3_PLC_MT",
            "ip": "10.0.3.10",
            "port": 502,
            "unit_id": 1
        }))
        .unwrap();
        let step_edit_set3: VdzBatchStep = serde_json::from_value(serde_json::json!({
            "step": "config",
            "changes": {
                "equipment": [{
                    "name": "SET3_PLC_MT",
                    "word_order": 4
                }]
            }
        }))
        .unwrap();
        let res1 = cfg
            .vdz_batch(&VdzBatchRequest {
                path: work.clone(),
                target: None,
                steps: vec![step_add_set3, step_edit_set3],
                save_as: None,
                overwrite: true,
                validate_after: false,
                fail_on_validation_errors: false,
                dry_run: false,
            })
            .unwrap();
        assert!(res1.written);

        // 2. Omitting `clone_from` now fails cleanly in vdz_batch.
        let step_ambiguous: VdzBatchStep = serde_json::from_value(serde_json::json!({
            "step": "equipment_add",
            "driver": "ModbusTCP",
            "name": "SET5_PLC_MT",
            "ip": "10.0.5.10"
        }))
        .unwrap();
        let err = cfg
            .vdz_batch(&VdzBatchRequest {
                path: work.clone(),
                target: None,
                steps: vec![step_ambiguous],
                save_as: None,
                overwrite: true,
                validate_after: false,
                fail_on_validation_errors: false,
                dry_run: true,
            })
            .unwrap_err();
        assert!(err.to_string().contains("clone_from"), "{err}");

        // 3. Passing `clone_from: "SET3_PLC_MT"` succeeds and copies SET3's word_order=4 profile.
        let step_cloned: VdzBatchStep = serde_json::from_value(serde_json::json!({
            "step": "equipment_add",
            "driver": "ModbusTCP",
            "name": "SET5_PLC_MT",
            "clone_from": "SET3_PLC_MT",
            "ip": "10.0.5.10",
            "unit_id": 2
        }))
        .unwrap();
        let res2 = cfg
            .vdz_batch(&VdzBatchRequest {
                path: work.clone(),
                target: None,
                steps: vec![step_cloned],
                save_as: None,
                overwrite: true,
                validate_after: false,
                fail_on_validation_errors: false,
                dry_run: false,
            })
            .unwrap();
        assert!(res2.written);
        assert!(res2.step_summaries[0].contains("cloned_from=SET3_PLC_MT"), "{:?}", res2.step_summaries);

        let after = cfg.file_config(&work, None).unwrap();
        let set5 = after.targets[0].drivers[0]
            .equipment
            .iter()
            .find(|e| e.name == "SET5_PLC_MT")
            .unwrap();
        let set3 = after.targets[0].drivers[0]
            .equipment
            .iter()
            .find(|e| e.name == "SET3_PLC_MT")
            .unwrap();
        assert!(set5.address.as_deref().unwrap().contains(":1:4:3:"), "{:?}", set5.address);
        assert_eq!(set5.ip_address.as_deref(), Some("10.0.5.10"));
        assert_eq!(set5.unit_id, Some(2));
        assert!(set3.address.as_deref().unwrap().contains(":1:4:3:"), "{:?}", set3.address);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vdz_batch_and_offline_ops_create_popup_and_rename_panel_folders() {
        let corpus = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(r"..\..\docs\reference\vd-6.3\corpus\McpCarpetas.vdz");
        if !corpus.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("vijeo-batch-popup-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let work = dir.join("work.vdz");
        std::fs::copy(&corpus, &work).unwrap();

        let backend = crate::Vd63Factory::create_offline(&BackendConfig::default()).unwrap();
        let cfg = backend.config().unwrap();

        // 1. Direct offline `vdz_panel_create` with kind = Popup (and verify folder rejection).
        let err = cfg
            .vdz_panel_create(&VdzPanelCreateRequest {
                path: work.clone(),
                target: None,
                kind: PanelKind::Popup,
                name: "BadPopup".into(),
                folder: Some("SomeFolder".into()),
                save_as: None,
                overwrite: true,
                dry_run: true,
            })
            .unwrap_err();
        assert!(err.to_string().contains("folder"), "{err}");

        let pop_res = cfg
            .vdz_panel_create(&VdzPanelCreateRequest {
                path: work.clone(),
                target: None,
                kind: PanelKind::Popup,
                name: "PopupDirect".into(),
                folder: None,
                save_as: None,
                overwrite: true,
                dry_run: false,
            })
            .unwrap();
        assert!(pop_res.written);
        assert_eq!(pop_res.group, "Popup Windows");
        assert_eq!(pop_res.name, "PopupDirect");
        assert_eq!(pop_res.panel_path, "PopupDirect\\Panel1");
        assert!(pop_res.id >= 10_001);

        // 2. Direct offline `vdz_panel_folder_rename` targeting existing `Folder1` by storage name `Folder0`.
        let ren_res = cfg
            .vdz_panel_folder_rename(&VdzPanelFolderRenameRequest {
                path: work.clone(),
                target: None,
                group: Some("base".into()),
                folder: "Folder0".into(),
                new_name: "CarpetaRenombrada".into(),
                save_as: None,
                overwrite: true,
                dry_run: false,
            })
            .unwrap();
        assert!(ren_res.written);
        assert_eq!(ren_res.group.as_deref(), Some("Base Panels"));
        assert_eq!(ren_res.old_folder.as_deref(), Some("Folder0"));
        assert_eq!(ren_res.folder, "CarpetaRenombrada");
        assert_eq!(ren_res.name, "CarpetaRenombrada");

        // 3. Batch step `panel_create` (popup) + `panel_folder_create` + `panel_folder_rename` + `validate_after`.
        let steps: Vec<VdzBatchStep> = serde_json::from_value(serde_json::json!([
            { "step": "panel_create", "kind": "popup", "name": "PopupBatch" },
            { "step": "panel_folder_create", "path": "TempDir" },
            { "step": "panel_folder_rename", "group": "base", "path": "TempDir", "new_name": "DirFinal" }
        ]))
        .unwrap();
        let batch_res = cfg
            .vdz_batch(&VdzBatchRequest {
                path: work.clone(),
                target: None,
                steps,
                save_as: None,
                overwrite: true,
                validate_after: true,
                fail_on_validation_errors: false,
                dry_run: false,
            })
            .unwrap();
        assert!(batch_res.written);
        assert_eq!(batch_res.steps_executed, 3);
        assert!(batch_res.step_summaries[0].contains("PopupBatch\\Panel1"), "{:?}", batch_res.step_summaries);
        assert!(batch_res.step_summaries[2].contains("DirFinal"), "{:?}", batch_res.step_summaries);

        let screens = cfg.file_screens(&work, None).unwrap();
        assert!(screens.iter().any(|s| s.group == "Popup Windows" && s.window.as_deref() == Some("PopupDirect")));
        assert!(screens.iter().any(|s| s.group == "Popup Windows" && s.window.as_deref() == Some("PopupBatch")));
        assert!(screens.iter().any(|s| s.group == "Base Panels" && s.path == "CarpetaRenombrada\\Panel5"));

        // 4. Make PopupDirect a multi-panel popup window, test dry_run + direct vdz_panel_rename + batch panel_rename with kind="popup".
        cfg.vdz_panel_clone(&VdzPanelCloneRequest {
            path: work.clone(),
            target: None,
            group: Some("Popup Windows".into()),
            source_panel: "PopupDirect\\Panel1".into(),
            new_name: "Panel2".into(),
            dest_folder: None,
            empty: false,
            panel_id: None,
            master_panel_id: None,
            save_as: None,
            overwrite: true,
            dry_run: false,
        })
        .unwrap();

        let dry = cfg
            .vdz_panel_rename(&VdzPanelRenameRequest {
                path: work.clone(),
                target: None,
                kind: Some(PanelKind::Popup),
                group: Some("Popup Windows".into()),
                panel: "PopupDirect".into(),
                new_name: "PopupDryRun".into(),
                save_as: None,
                overwrite: true,
                dry_run: true,
            })
            .unwrap();
        assert!(!dry.written);
        assert_eq!(dry.old_path, "PopupDirect");
        assert_eq!(dry.name, "PopupDryRun");

        let direct_ren = cfg
            .vdz_panel_rename(&VdzPanelRenameRequest {
                path: work.clone(),
                target: None,
                kind: Some(PanelKind::Popup),
                group: Some("Popup Windows".into()),
                panel: "PopupDirect".into(),
                new_name: "PopupDirectRenamed".into(),
                save_as: None,
                overwrite: true,
                dry_run: false,
            })
            .unwrap();
        assert!(direct_ren.written);
        assert_eq!(direct_ren.old_path, "PopupDirect");
        assert_eq!(direct_ren.panel_path, "PopupDirectRenamed");
        assert_eq!(direct_ren.name, "PopupDirectRenamed");

        let batch_ren_steps: Vec<VdzBatchStep> = serde_json::from_value(serde_json::json!([
            { "step": "panel_rename", "kind": "popup", "panel": format!("W{}", direct_ren.id), "new_name": "PopupBatchRenamed" },
            { "step": "panel_rename", "kind": "popup", "panel": "PopupBatchRenamed\\Panel2", "new_name": "Panel2Renamed" }
        ]))
        .unwrap();
        let batch_ren = cfg
            .vdz_batch(&VdzBatchRequest {
                path: work.clone(),
                target: None,
                steps: batch_ren_steps,
                save_as: None,
                overwrite: true,
                validate_after: true,
                fail_on_validation_errors: false,
                dry_run: false,
            })
            .unwrap();
        assert!(batch_ren.written);
        assert_eq!(batch_ren.steps_executed, 2);
        let screens_after = cfg.file_screens(&work, None).unwrap();
        assert_eq!(
            screens_after
                .iter()
                .filter(|s| s.group == "Popup Windows" && s.window.as_deref() == Some("PopupBatchRenamed"))
                .count(),
            2
        );
        assert!(screens_after
            .iter()
            .any(|s| s.group == "Popup Windows" && s.path == "PopupBatchRenamed\\Panel2Renamed"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_modes_equipment_targeting_target_config_set_and_tagdb_sync() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
        if !src.is_file() {
            return;
        }
        let backend = crate::Vd63Factory::create_offline(&BackendConfig::default()).unwrap();
        let cfg = backend.config().unwrap();
        let dir = std::env::temp_dir().join("vijeo-mcp-test-scan-modes");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let work = dir.join("scan_modes.vdz");
        std::fs::copy(&src, &work).unwrap();

        // 1. vdz_scangroup_edit targeting by equipment alone (omitting scan_group) + UserDefined MM:SS + dry_run.
        let dry: VdzScanGroupEditRequest = serde_json::from_value(serde_json::json!({
            "path": work,
            "equipment": "M221_Controller",
            "scan_mode": "user_defined",
            "scan_interval": "01:30",
            "dry_run": true
        }))
        .unwrap();
        let dry_res = cfg.vdz_scangroup_edit(&dry).unwrap();
        assert!(!dry_res.written);
        assert_eq!(dry_res.scan_group.scan_rate_ms, Some(90_000));
        assert_eq!(dry_res.scan_group.scan_mode, Some(ScanRateMode::UserDefined));
        assert_eq!(dry_res.scan_group.scan_interval.as_deref(), Some("01:30"));

        // 2. Write UserDefined 00:10 via equipment-only targeting (even passing equipment name as scan_group fallback!).
        let edit_req: VdzScanGroupEditRequest = serde_json::from_value(serde_json::json!({
            "path": work,
            "scan_group": "M221_Controller",
            "scan_interval": "00:10"
        }))
        .unwrap();
        let edit_res = cfg.vdz_scangroup_edit(&edit_req).unwrap();
        assert!(edit_res.written);
        assert_eq!(edit_res.scan_group.scan_rate_ms, Some(10_000));
        assert_eq!(edit_res.scan_group.scan_rate_display.as_deref(), Some("UserDefined (00:10)"));

        // 3. target_config_set updates equipment scan rate to Fast (50 ms) with re-read verification.
        let cfg_changes: ExtendedTargetConfigChanges = serde_json::from_value(serde_json::json!({
            "equipment": [{ "name": "M221_Controller", "scan_mode": "fast" }]
        }))
        .unwrap();
        let cfg_res = cfg.edit_file_config_extended(&work, None, &cfg_changes, None, true, false).unwrap();
        assert!(cfg_res.written);
        assert_eq!(cfg_res.target.drivers[0].equipment[0].scan_group_details[0].scan_rate_ms, Some(50));
        assert_eq!(cfg_res.target.drivers[0].equipment[0].scan_group_details[0].scan_mode, Some(ScanRateMode::Fast));

        // 4. vdz_overview reports real scan group name and formatted scan rate (not raw "ScanGroup1").
        let ov = cfg.overview_file(&work, None).unwrap();
        assert_eq!(ov.targets[0].equipment[0].scan_groups, vec!["ModbusEquipment01SG01"]);
        assert_eq!(ov.targets[0].equipment[0].scan_rate.as_deref(), Some("Fast (50 ms)"));

        // 5. vdz_batch: equipment_add (registers equipment name in TagDB!) + external variable using equipment name
        //    + scan_group_edit by equipment name to Slow (1000 ms), with validate_after=true.
        let steps: Vec<VdzBatchStep> = serde_json::from_value(serde_json::json!([
            {
                "step": "equipment_add",
                "driver": "ModbusTCP",
                "name": "SET5_PLC_MT",
                "ip": "10.0.5.10",
                "port": 502,
                "unit_id": 1,
                "scan_mode": "user_defined"
            },
            {
                "step": "variables",
                "operations": [{
                    "op": "add",
                    "name": "SET5_Status",
                    "data_type": "BOOL",
                    "source": "External",
                    "scan_group": "SET5_PLC_MT",
                    "address": "%M10"
                }]
            },
            {
                "step": "scan_group_edit",
                "equipment": "SET5_PLC_MT",
                "scan_mode": "slow"
            }
        ]))
        .unwrap();
        let batch_res = cfg
            .vdz_batch(&VdzBatchRequest {
                path: work.clone(),
                target: None,
                steps,
                save_as: None,
                overwrite: true,
                validate_after: true,
                fail_on_validation_errors: true,
                dry_run: false,
            })
            .unwrap();
        assert!(batch_res.written, "{batch_res:?}");
        assert_eq!(batch_res.steps_executed, 3);

        // 6. vdz_equipment_remove refuses while SET5_Status still references SET5_PLC_MT (prevents Error 1110).
        let rem_err = cfg
            .vdz_equipment_remove(&VdzEquipmentRemoveRequest {
                path: work.clone(),
                target: None,
                driver: "ModbusTCP".into(),
                equipment: "SET5_PLC_MT".into(),
                save_as: None,
                overwrite: true,
                dry_run: false,
            })
            .unwrap_err();
        assert!(rem_err.to_string().contains("SET5_Status"), "expected variable guard error, got: {rem_err}");

        // 7. After deleting SET5_Status, vdz_equipment_remove succeeds and cleans up TagDatabase block 4010.
        let del_req: VariablesEditRequest = serde_json::from_value(serde_json::json!({
            "path": work,
            "edits": [{ "op": "delete", "name": "SET5_Status", "force": true }]
        }))
        .unwrap();
        cfg.edit_file_variables(&del_req).unwrap();
        let rem_ok = cfg
            .vdz_equipment_remove(&VdzEquipmentRemoveRequest {
                path: work.clone(),
                target: None,
                driver: "ModbusTCP".into(),
                equipment: "SET5_PLC_MT".into(),
                save_as: None,
                overwrite: true,
                dry_run: false,
            })
            .unwrap();
        assert!(rem_ok.written);

        // Confirm TagDatabase no longer lists SET5_PLC_MT in scan groups.
        let mut cfb = swx::open_vdz(&work).unwrap();
        let db = crate::tagdb::TagDb::parse(
            swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .unwrap();
        assert!(
            !db.groups.get("scan").is_some_and(|g| g.values().any(|n| n == "SET5_PLC_MT")),
            "TagDatabase still contains removed equipment scan group: {:?}",
            db.groups.get("scan")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vdz_batch_full_hmi_adaptation_workflow() {
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
        if !corpus.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("vijeo-batch-hmi-adapt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let work = dir.join("adapted_55.vdz");
        let splash = dir.join("airport_logo.jpg");
        std::fs::copy(&corpus, &work).unwrap();
        std::fs::write(&splash, b"\xFF\xD8\xFF\xE0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\xFF\xD9").unwrap();

        let backend = crate::Vd63Factory::create_offline(&BackendConfig::default()).unwrap();
        let cfg = backend.config().unwrap();

        // Discover an existing base panel ID and text/shape object to verify scaling + font + security logout.
        let screens_before = cfg.file_screens(&work, None).unwrap();
        let first_base = screens_before.iter().find(|s| s.group == screens::BASE).unwrap().clone();

        let steps: Vec<VdzBatchStep> = serde_json::from_value(serde_json::json!([
            {
                "step": "target_migrate",
                "model": "Model_HMIGTO2310",
                "family": "Target_HMIGTO",
                "resolution": "320x240"
            },
            {
                "step": "panel_create",
                "kind": "popup",
                "name": "PopAlarma"
            },
            {
                "step": "popup_window_edit",
                "window": "PopAlarma",
                "width": 260,
                "height": 180,
                "top": 30,
                "left": 30,
                "mode": "Persistent",
                "always_on_top": true,
                "window_style": "FrameWithTitleBar",
                "lock_out_base_panel": true,
                "description": "Ventana 5.5 pulgadas"
            },
            {
                "step": "panel_insert",
                "panel": first_base.path,
                "items": [{
                    "create": { "type": "text", "text": "Aeropuerto 5.5" },
                    "name": "Title55",
                    "x": 20, "y": 20, "width": 200, "height": 40
                }]
            },
            {
                "step": "panel_edit",
                "panel": first_base.path,
                "operations": [
                    { "op": "set_properties", "object": "Title55", "properties": { "font": "Arial 14 Bold" } },
                    { "op": "scale", "object": "Title55", "scale_x": 0.5, "scale_y": 0.5, "scale_fonts": true }
                ]
            },
            {
                "step": "security_users",
                "operations": [
                    { "op": "add_group", "name": "Operadores", "level": 10 },
                    {
                        "op": "set_config",
                        "target_security_enabled": true,
                        "inactivity_timeout_enabled": true,
                        "inactivity_timeout_minutes": 10,
                        "secured_panel_id": first_base.number,
                        "unsecured_panel_action": "no_change",
                        "secured_object_action": "login_panel"
                    }
                ]
            },
            {
                "step": "config",
                "changes": {
                    "props": {
                        "welcome_screen_enabled": true,
                        "welcome_screen_source_path": splash,
                        "time_management_enabled": true,
                        "time_management_type": "SNTP",
                        "auto_start_time_enabled": true,
                        "auto_start_time_seconds": 12,
                        "sntp_server": "ntp.aeropuerto.local"
                    }
                }
            }
        ]))
        .unwrap();

        let res = cfg
            .vdz_batch(&VdzBatchRequest {
                path: work.clone(),
                target: None,
                steps,
                save_as: None,
                overwrite: true,
                validate_after: true,
                fail_on_validation_errors: false,
                dry_run: false,
            })
            .unwrap();
        assert!(res.written, "{res:?}");
        assert_eq!(res.steps_executed, 7);

        // 1. Verify migrated target model, resolution, welcome screen, and time management.
        let pcfg = cfg.file_config(&work, None).unwrap();
        let t = &pcfg.targets[0];
        assert_eq!(t.family.as_deref(), Some("Target_HMIGTO"));
        assert_eq!(t.model.as_deref(), Some("Model_HMIGTO2310"));
        assert_eq!(t.resolution.as_deref(), Some("320x240"));
        assert_eq!(t.splash_file.as_deref(), Some("airport_logo.jpg"));
        let st = t.startup.as_ref().expect("startup config");
        assert!(st.welcome_screen_enabled);
        assert_eq!(st.welcome_screen_file.as_deref(), Some("airport_logo.jpg"));
        assert!(st.time_management_enabled);
        assert_eq!(st.time_management_type, "SNTP");
        assert!(st.auto_start_time_enabled);
        assert_eq!(st.auto_start_time_seconds, 12);
        assert_eq!(st.sntp_server.as_deref(), Some("ntp.aeropuerto.local"));

        // Verify DataFilesBackup/T_1/Splash.jpg was bundled in the .vdz ZIP (Vijeo's fixed splash path).
        let mut za = zip::ZipArchive::new(std::fs::File::open(&work).unwrap()).unwrap();
        assert!(za.by_name("DataFilesBackup/T_1/Splash.jpg").is_ok());

        // 2. Verify popup window dimensions in vdz_panel_list (ScreenInfo).
        let screens_after = cfg.file_screens(&work, None).unwrap();
        let pop = screens_after.iter().find(|s| s.window.as_deref() == Some("PopAlarma")).unwrap();
        assert_eq!(pop.window_width, Some(260));
        assert_eq!(pop.window_height, Some(180));

        // 3. Verify scaled geometry + scaled font on Title55.
        let objs = cfg.file_panel_objects(&work, None, None, &first_base.path).unwrap();
        let title = objs.objects.iter().find(|o| o.name == "Title55").unwrap();
        assert_eq!((title.left, title.top, title.width, title.height), (10, 10, 100, 20));
        assert!(
            title.strings.iter().any(|s| s.starts_with("font=") && s.contains("Arial")),
            "expected scaled Arial font in strings: {:?}",
            title.strings
        );

        // 4. Verify security logout panel & inactivity timeout.
        let subs = cfg.file_subsystems(&work, None, SubsystemSection::Security).unwrap();
        let sc = subs.security.unwrap().config.expect("security config");
        assert!(sc.target_security_enabled);
        assert!(sc.inactivity_timeout_enabled);
        assert_eq!(sc.inactivity_timeout_minutes, 10);
        assert_eq!(sc.secured_panel_action, "panel");
        assert_eq!(sc.secured_panel_id, Some(first_base.number));
        assert_eq!(sc.unsecured_panel_action, "no_change");
        assert_eq!(sc.secured_object_action, "login_panel");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Minimal valid 2x2 24-bit Windows BMP for offline image-insert integration testing.
    fn tiny_bmp_2x2() -> Vec<u8> {
        let mut b = Vec::with_capacity(70);
        // BITMAPFILEHEADER (14 bytes)
        b.extend_from_slice(b"BM");
        b.extend_from_slice(&70u32.to_le_bytes()); // file size
        b.extend_from_slice(&0u32.to_le_bytes()); // reserved
        b.extend_from_slice(&54u32.to_le_bytes()); // pixel offset
        // BITMAPINFOHEADER (40 bytes)
        b.extend_from_slice(&40u32.to_le_bytes()); // header size
        b.extend_from_slice(&2i32.to_le_bytes()); // width
        b.extend_from_slice(&2i32.to_le_bytes()); // height
        b.extend_from_slice(&1u16.to_le_bytes()); // planes
        b.extend_from_slice(&24u16.to_le_bytes()); // bpp
        b.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        b.extend_from_slice(&16u32.to_le_bytes()); // image size (2 rows × 8 bytes)
        b.extend_from_slice(&2835i32.to_le_bytes()); // x ppm
        b.extend_from_slice(&2835i32.to_le_bytes()); // y ppm
        b.extend_from_slice(&0u32.to_le_bytes()); // colors used
        b.extend_from_slice(&0u32.to_le_bytes()); // important colors
        // 2 rows of 2 BGR pixels + 2 padding bytes per row = 16 bytes
        b.extend_from_slice(&[0x00, 0x00, 0xFF, 0x00, 0xFF, 0x00, 0, 0]);
        b.extend_from_slice(&[0xFF, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0, 0]);
        b
    }

    #[test]
    fn vdz_batch_p0_end_to_end_security_extended_panels_media_import_languages() {
        let corpus_dst = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(r"..\..\docs\reference\vd-6.3\corpus\McpCarpetas.vdz");
        let corpus_src = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(r"..\..\docs\reference\vd-6.3\corpus\McpAlarmas.vdz");
        if !corpus_dst.is_file() || !corpus_src.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("vijeo-batch-p0-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let work = dir.join("work.vdz");
        std::fs::copy(&corpus_dst, &work).unwrap();
        let bmp_path = dir.join("logo_test.bmp");
        std::fs::write(&bmp_path, tiny_bmp_2x2()).unwrap();

        let backend = crate::Vd63Factory::create_offline(&BackendConfig::default()).unwrap();
        let cfg = backend.config().unwrap();

        // Read existing language & first translation row ID before editing.
        let lang_before = cfg.file_languages(&work, None, true).unwrap();
        assert_eq!(lang_before.languages.len(), 1);
        let first_str_id = lang_before
            .translations
            .as_ref()
            .and_then(|rows| rows.first())
            .map(|r| r.string_id)
            .expect("expected at least one string_id in LangManagerData");

        // Execute all new P0 batch steps in a single transactional vdz_batch!
        let steps: Vec<VdzBatchStep> = serde_json::from_value(serde_json::json!([
            // P0 #2: Security groups (level 2 + privileges), set_group, set_config flags, password policy
            {
                "step": "security_users",
                "operations": [
                    {
                        "op": "add_group",
                        "name": "Operators",
                        "level": 2,
                        "download_security": true,
                        "data_manager_security": "read_write",
                        "webgate_security": "read_write"
                    },
                    {
                        "op": "set_group",
                        "name": "Operators",
                        "new_name": "Supervisors",
                        "level": 4,
                        "download_security": true,
                        "data_manager_security": "read_write_delete"
                    },
                    {
                        "op": "set_config",
                        "target_security_enabled": true,
                        "secured_object_display": "gray_out",
                        "webgate_security": true,
                        "data_manager_security": "use_security",
                        "download_security": true
                    },
                    {
                        "op": "set_password_policy",
                        "expire_after_days": 90,
                        "max_attempts": 5,
                        "min_length": 8,
                        "min_uppercase": 1,
                        "min_lowercase": 1,
                        "min_digits_or_special": 1
                    }
                ]
            },
            // P0 #3: Extended target settings
            {
                "step": "config",
                "changes": {
                    "extended": {
                        "buzzer_enabled": false,
                        "startup_delay_seconds": 5,
                        "to_configuration": "CtrlAltZ",
                        "control_time_slice": "HMI Mode",
                        "download_method": "Ethernet",
                        "allow_ftp_at_runtime": true,
                        "target_host_name": "HMI-P0-TEST",
                        "web_server_enabled": true,
                        "web_server_port": 8080,
                        "webgate_enabled": true,
                        "webgate_inactivity_timeout_min": 20,
                        "data_sharing_enabled": true,
                        "data_sharing_port": 6010,
                        "remote_display_enabled": true,
                        "remote_view_only": true,
                        "target_discovery_enabled": true
                    }
                }
            },
            // P0 #1: Master panel create, folder create, base panel create + move + props edit + folder delete
            { "step": "panel_create", "kind": "master", "name": "MasterP0" },
            { "step": "panel_folder_create", "path": "FolderMoveDst" },
            { "step": "panel_folder_create", "path": "FolderToDelete" },
            { "step": "panel_create", "kind": "base", "name": "PanelMoved", "folder": "FolderToDelete" },
            { "step": "panel_move", "group": "base", "panel": "FolderToDelete\\PanelMoved", "dest_folder": "FolderMoveDst" },
            { "step": "panel_folder_delete", "group": "base", "path": "FolderToDelete", "recursive": false },
            {
                "step": "panel_props_edit",
                "group": "base",
                "panel": "FolderMoveDst\\PanelMoved",
                "back_color": "#112233",
                "description": "Moved P0 panel",
                "security_group": "Supervisors",
                "publish_to_webgate": true
            },
            // P0 #4: Image insert + cross-VDZ object copy + cross-VDZ whole panel import
            {
                "step": "panel_insert",
                "group": "base",
                "panel": "FolderMoveDst\\PanelMoved",
                "items": [
                    {
                        "image_path": bmp_path.to_string_lossy(),
                        "name": "LogoP0",
                        "x": 10,
                        "y": 15,
                        "width": 40,
                        "height": 40
                    },
                    {
                        "from_vdz": corpus_src.to_string_lossy(),
                        "from_panel": "Panel1",
                        "x": 100,
                        "y": 50
                    }
                ]
            },
            {
                "step": "panel_import",
                "from_vdz": corpus_src.to_string_lossy(),
                "from_panel": "Panel1",
                "name": "ImportedAlarmasPanel",
                "folder": "FolderMoveDst"
            },
            // P0 #5: Languages & batch translations
            {
                "step": "languages",
                "operations": [
                    { "op": "add", "name": "Spanish" },
                    { "op": "set_active", "language": "Spanish" },
                    { "op": "set_initial", "language": "Spanish" },
                    { "op": "set_default_font", "language": "Spanish", "properties": { "font_face": "Arial", "font_size": "12" } },
                    {
                        "op": "import_translations",
                        "rows": [
                            { "string_id": first_str_id, "texts": { "Spanish": "Texto Traducido P0" } }
                        ]
                    }
                ]
            }
        ]))
        .unwrap();

        let res = cfg
            .vdz_batch(&VdzBatchRequest {
                path: work.clone(),
                target: None,
                steps,
                save_as: None,
                overwrite: true,
                validate_after: true,
                fail_on_validation_errors: false,
                dry_run: false,
            })
            .unwrap();
        assert!(res.written, "{res:?}");
        assert_eq!(res.steps_executed, 12);

        // Verify VD2105 did NOT falsely fire (Supervisors has level=4 AND download_security=true).
        let post_val = res.validation.as_ref().expect("validation report");
        assert!(
            !post_val.diagnostics.iter().any(|d| d.code == Some(2105)),
            "VD2105 must not fire when a group has download_security=true: {:?}",
            post_val.diagnostics
        );

        // Verify P0 #2 security persistence.
        let subs = cfg.file_subsystems(&work, None, SubsystemSection::Security).unwrap();
        let sec = subs.security.unwrap();
        assert!(sec.groups.iter().any(|g| g.name == "Supervisors" && g.level == 4), "{:?}", sec.groups);
        let flags = subs.security_target_flags.expect("security_target_flags");
        assert_eq!(flags.secured_object_display, "gray_out");
        assert!(flags.webgate_security);
        assert_eq!(flags.data_manager_security, "use_security");
        assert!(flags.download_security);
        let pol = sec.password_policy.expect("password_policy");
        assert_eq!((pol.expire_after_days, pol.max_attempts, pol.min_length), (90, 5, 8));

        // Verify P0 #3 extended target settings persistence via target_config.
        let pcfg = cfg.file_config(&work, None).unwrap();
        let ext = pcfg.targets[0].extended.as_ref().expect("extended config");
        assert!(!ext.buzzer_enabled);
        assert_eq!(ext.startup_delay_seconds, 5);
        assert_eq!(ext.to_configuration, "CtrlAltZ");
        assert_eq!(ext.control_time_slice, "HMI Mode");
        assert_eq!(ext.download_method, "Ethernet");
        assert_eq!(ext.allow_ftp_at_runtime, Some(true));
        assert_eq!(ext.target_host_name.as_deref(), Some("HMI-P0-TEST"));
        assert!(ext.web_server_enabled);
        assert_eq!(ext.web_server_port, 8080);
        assert!(ext.webgate_enabled);
        assert_eq!(ext.webgate_inactivity_timeout_min, Some(20));
        assert!(ext.data_sharing_enabled);
        assert_eq!(ext.data_sharing_port, 6010);
        assert_eq!(ext.remote_display_enabled, Some(true));
        assert_eq!(ext.remote_view_only, Some(true));
        assert_eq!(ext.target_discovery_enabled, Some(true));

        // Verify P0 #1 panels (master created, base moved, props read back, folder deleted).
        let all_screens = cfg.file_screens(&work, None).unwrap();
        assert!(all_screens.iter().any(|s| s.group == "Master Panels" && s.name == "MasterP0"));
        assert!(all_screens.iter().any(|s| s.group == "Base Panels" && s.path == "FolderMoveDst\\PanelMoved"));
        assert!(all_screens.iter().any(|s| s.group == "Base Panels" && s.path == "FolderMoveDst\\ImportedAlarmasPanel"));
        let props_read = cfg
            .vdz_panel_props_edit(&VdzPanelPropsEditRequest {
                path: work.clone(),
                target: None,
                group: Some("base".into()),
                panel: "FolderMoveDst\\PanelMoved".into(),
                back_color: None,
                description: None,
                security_group: None,
                publish_to_webgate: None,
                publish_to: None,
                panel_id: None,
                save_as: None,
                overwrite: false,
                dry_run: false,
            })
            .unwrap();
        assert!(!props_read.written);
        assert_eq!(props_read.back_color, "112233");
        assert_eq!(props_read.description, "Moved P0 panel");
        assert_eq!(props_read.security_group, "Supervisors");
        assert!(props_read.publish_to_webgate);

        // Verify P0 #4 inserted Image object on PanelMoved.
        let objs = cfg.file_panel_objects(&work, None, Some("base"), "FolderMoveDst\\PanelMoved").unwrap();
        assert!(objs.objects.iter().any(|o| o.name == "LogoP0" && o.kind == "Image"), "{:?}", objs.objects);

        // Verify P0 #5 languages & translations persisted.
        let lang_after = cfg.file_languages(&work, None, true).unwrap();
        assert_eq!(lang_after.languages.len(), 2);
        let es = lang_after.languages.iter().find(|l| l.name == "Spanish").expect("Spanish");
        assert!(es.is_initial && es.is_active);
        assert!(es.default_font.contains("Arial"), "{}", es.default_font);
        let row = lang_after
            .translations
            .as_ref()
            .unwrap()
            .iter()
            .find(|r| r.string_id == first_str_id)
            .unwrap();
        assert_eq!(row.texts.get("Spanish").map(String::as_str), Some("Texto Traducido P0"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
