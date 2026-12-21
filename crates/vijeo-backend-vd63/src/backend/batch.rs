//! In-memory multi-step transactional execution for `vdz_batch`.

use std::io::{Cursor, Read, Write};
use std::path::Path;

use vijeo_core::*;

use crate::{actions, panel_ops, screens, subsystems, swx, validator, vdz};

use super::offline_ops::{
    apply_alarm_group_edit_on_cfb, apply_driver_edit_on_cfb, apply_equipment_add_on_cfb,
    apply_extended_target_settings, apply_initial_panel_id, apply_language_edit_ops_on_cfb,
    apply_plc_dialog_table_on_cfb, apply_scangroup_edit_on_cfb, apply_secondary_target_settings,
    apply_security_user_edit_op, apply_variables_on_cfb, build_panel_props_edit_changes, check_vdz_or_swx_input,
    clone_panel_dispatch, collect_welcome_screen_data_ops, insert_panel_items_offline, map_datalog_edit_op,
    map_recipe_edit_op, resolve_clone_source_target, resolve_plc_dialog_table_op, resolve_src_vdz_target_index,
    select_single_target, swx_changes_from_extended, sync_equipment_remove_in_tagdb, sync_equipment_renames_in_tagdb,
    target_index,
};
use super::p2_ops::{
    apply_data_files_on_cfb, apply_function_keys_on_cfb, apply_peripherals_on_cfb, apply_resource_edit_ops_on_cfb,
    coalesce_data_ops, map_native_action_edit_op,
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
        VdzBatchStep::DriverEdit(_) => "driver_edit",
        VdzBatchStep::PlcDialogTable(_) => "plc_dialog_table",
        VdzBatchStep::AlarmGroupEdit(_) => "alarm_group_edit",
        VdzBatchStep::TargetLifecycle(_) => "target_lifecycle",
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
        VdzBatchStep::ResourceEdit(_) => "resource_edit",
        VdzBatchStep::DataFiles(_) => "data_files",
        VdzBatchStep::FunctionKeys(_) => "function_keys",
        VdzBatchStep::Peripherals(_) => "peripherals",
    }
}

/// Replaces the root `.SwxCF` inside an in-memory `.vdz` ZIP archive and applies any pending `DataFileOp`s.
fn replace_swx_and_data_files_in_bytes(
    base_vdz: &[u8],
    swx_bytes: &[u8],
    ops: &[vdz::DataFileOp],
) -> VijeoResult<Vec<u8>> {
    use std::collections::HashSet;
    let zerr = |e: zip::result::ZipError| VijeoError::Internal(format!("in-memory .vdz ZIP error: {e}"));
    let norm = |s: &str| s.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase();
    let mut skip: HashSet<String> = HashSet::new();
    for op in ops {
        match op {
            vdz::DataFileOp::Put { zip_path, .. } | vdz::DataFileOp::Remove { zip_path } => {
                skip.insert(norm(zip_path));
            }
        }
    }

    let mut za = zip::ZipArchive::new(Cursor::new(base_vdz)).map_err(zerr)?;
    let is_swx = |n: &str| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf");
    let mut out = Cursor::new(Vec::with_capacity(base_vdz.len().max(swx_bytes.len())));
    {
        let mut zw = zip::ZipWriter::new(&mut out);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(1));
        let mut replaced = false;
        let mut existing_dirs: HashSet<String> = HashSet::new();
        for i in 0..za.len() {
            let f = za.by_index_raw(i).map_err(zerr)?;
            let ename = f.name().to_owned();
            if ename.ends_with('/') {
                existing_dirs.insert(norm(&ename));
            }
            if is_swx(&ename) && !replaced {
                drop(f);
                zw.start_file(ename, opts).map_err(zerr)?;
                zw.write_all(swx_bytes)
                    .map_err(|e| VijeoError::Internal(format!("in-memory .vdz write error: {e}")))?;
                replaced = true;
            } else if skip.contains(&norm(&ename)) {
                drop(f);
            } else {
                zw.raw_copy_file(f).map_err(zerr)?;
            }
        }
        if !replaced {
            return Err(VijeoError::Internal("in-memory .vdz does not contain any .SwxCF file".into()));
        }
        for op in ops {
            if let vdz::DataFileOp::Put { zip_path, bytes } = op {
                let clean = zip_path.replace('\\', "/");
                let clean = clean.trim_start_matches('/');
                let mut prefix = String::new();
                let parts: Vec<&str> = clean.split('/').collect();
                for dir in &parts[..parts.len().saturating_sub(1)] {
                    if !prefix.is_empty() {
                        prefix.push('/');
                    }
                    prefix.push_str(dir);
                    let dir_entry = format!("{prefix}/");
                    if existing_dirs.insert(norm(&dir_entry)) {
                        zw.add_directory(&dir_entry, opts).map_err(zerr)?;
                    }
                }
                zw.start_file(clean, opts).map_err(zerr)?;
                zw.write_all(bytes)
                    .map_err(|e| VijeoError::Internal(format!("in-memory .vdz write error: {e}")))?;
            }
        }
        zw.finish().map_err(zerr)?;
    }
    Ok(out.into_inner())
}

/// Opens the root `.SwxCF` from an in-memory `.vdz` archive.
fn open_cfb_from_vdz_bytes(vdz_bytes: &[u8]) -> VijeoResult<Cfb> {
    let mut za = zip::ZipArchive::new(Cursor::new(vdz_bytes))
        .map_err(|e| VijeoError::Internal(format!("invalid in-memory .vdz archive: {e}")))?;
    let name = za
        .file_names()
        .find(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf"))
        .map(str::to_owned)
        .ok_or_else(|| VijeoError::Internal("in-memory .vdz does not contain any .SwxCF file".into()))?;
    let mut buf = Vec::new();
    za.by_name(&name)
        .and_then(|mut f| f.read_to_end(&mut buf).map_err(Into::into))
        .map_err(|e| VijeoError::Internal(format!("failed to read {name} from in-memory .vdz: {e}")))?;
    cfb::CompoundFile::open(Cursor::new(buf))
        .map_err(|e| VijeoError::Internal(format!("{name} is not a valid OLE compound file: {e}")))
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
        self.require(Capability::OfflineBatch)?;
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
        let mut k = target_index(&names, req.target.as_deref())?;
        let mut target_name = names[k].clone();

        // Capture prior offline diagnostics (100% parity + ScriptEngine.dll) to compute delta/regression.
        let pre_build = if req.validate_after {
            Some(self.validate_cfb_offline(&mut cfb, Some(target_name.as_str()))?)
        } else {
            None
        };

        let mut step_summaries = Vec::with_capacity(total_steps);
        let mut data_ops: Vec<vdz::DataFileOp> = Vec::new();
        let mut base_vdz_bytes: Option<Vec<u8>> = None;
        for (idx, step) in req.steps.iter().enumerate() {
            report_progress((idx + 1) as u64, total_progress, &format!("Executing step {}/{total_steps}...", idx + 1));
            let summary = self
                .execute_batch_step(
                    &mut cfb,
                    &mut k,
                    &mut target_name,
                    &req.path,
                    &mut base_vdz_bytes,
                    idx,
                    step,
                    &mut warnings,
                    &mut data_ops,
                )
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
            let final_data_ops = coalesce_data_ops(&data_ops);
            if let Some(base_bytes) = base_vdz_bytes {
                let final_swx = swx::into_bytes(cfb)?;
                let final_vdz = replace_swx_and_data_files_in_bytes(&base_bytes, &final_swx, &final_data_ops)?;
                self.write_verified_vdz_bytes(&dest, &final_vdz)?;
            } else {
                self.write_modified_vdz_with_data_files(&req.path, &dest, cfb, &final_data_ops)?;
            }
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
        k: &mut usize,
        target_name: &mut String,
        src_vdz: &Path,
        base_vdz_bytes: &mut Option<Vec<u8>>,
        idx: usize,
        step: &VdzBatchStep,
        warnings: &mut Vec<String>,
        data_ops: &mut Vec<vdz::DataFileOp>,
    ) -> VijeoResult<String> {
        let step_field = format!("steps[{idx}]");
        let cur_k = *k;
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
                    && changes.secondary.is_none()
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
                    sync_equipment_renames_in_tagdb(cfb, cur_k, &edit.expected.name, &edit.renamed_equipment, warnings)?;
                }
                if let Some(ch) = apply_initial_panel_id(cfb, &t, changes)? {
                    edit.changes.push(ch);
                }
                let ext_changes = apply_extended_target_settings(cfb, &t, changes)?;
                edit.changes.extend(ext_changes);
                let sec_changes = apply_secondary_target_settings(cfb, &t, changes)?;
                edit.changes.extend(sec_changes);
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
                    PanelKind::Base => screens::create_panel(cfb, cur_k, name, folder.as_deref())
                        .map_err(|e| VijeoError::invalid(&step_field, e))?,
                    PanelKind::Master => screens::create_master_panel(cfb, cur_k, name, folder.as_deref())
                        .map_err(|e| VijeoError::invalid(&step_field, e))?,
                    PanelKind::Popup => {
                        if folder.as_deref().is_some_and(|f| !f.trim().is_empty()) {
                            return Err(VijeoError::invalid(
                                &step_field,
                                "folder is only supported when creating base or master panels (not popup windows)",
                            ));
                        }
                        screens::create_popup_window(cfb, cur_k, name)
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
                panel_id_map,
                skip_on_open_scripts,
            } => {
                let created = clone_panel_dispatch(
                    cfb,
                    cur_k,
                    group.as_deref(),
                    source_panel,
                    new_name,
                    dest_folder.as_deref(),
                    *empty,
                    *panel_id,
                    *master_panel_id,
                )
                .map_err(|e| VijeoError::invalid(&step_field, e))?;
                warnings.extend(screens::configure_clone(cfb, &created, panel_id_map, *skip_on_open_scripts)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?);
                let disp = if created.group == screens::BASE {
                    format!("BP:\\{}", created.path)
                } else {
                    created.path
                };
                Ok(format!("panel_clone: {disp} (id={})", created.id))
            }
            VdzBatchStep::PanelRename { kind, group, panel, new_name } => {
                let popup_window = *kind == Some(PanelKind::Popup) && !panel.contains('\\') && !panel.contains('/');
                let renamed = screens::rename_panel_with_kind(cfb, cur_k, group.as_deref(), popup_window, panel, new_name)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?;
                if renamed.group == screens::POPUP && !renamed.path.contains('\\') && !renamed.old_path.is_empty() {
                    let script_hits = screens::popup_window_script_references(cfb, cur_k, &renamed.old_path);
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
                let deleted = screens::delete_panel(cfb, cur_k, group.as_deref(), panel, *force).map_err(|e| VijeoError::invalid(&step_field, e))?;
                if !deleted.dangling_references.is_empty() {
                    warnings.push(format!("{step_field}: {} dangling reference(s) left after deleting {}", deleted.dangling_references.len(), deleted.path));
                }
                Ok(format!("panel_delete: {} (id={})", deleted.path, deleted.id))
            }
            VdzBatchStep::PanelFolderCreate { path } => {
                let created = screens::create_folder(cfb, cur_k, path).map_err(|e| VijeoError::invalid(&step_field, e))?;
                Ok(format!("panel_folder_create: {}", created.path))
            }
            VdzBatchStep::PanelFolderRename { group, path, new_name } => {
                let renamed = screens::rename_folder(cfb, cur_k, group.as_deref(), path, new_name)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?;
                Ok(format!("panel_folder_rename: {} → {}", path, renamed.path))
            }
            VdzBatchStep::PanelEdit { group, panel, operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations is empty"));
                }
                let res = panel_ops::edit_panel_offline_with_frame(
                    cfb,
                    cur_k,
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
                    cur_k,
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
                let ops: Vec<actions::NativeActionEditOp> = operations.iter().map(map_native_action_edit_op).collect();
                let outcome = actions::edit_native_actions_offline(cfb, cur_k, &ops, Some(&self.inst.frame_dir), false)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?;
                warnings.extend(outcome.warnings);
                Ok(format!("actions: {} change(s) (global_count={})", outcome.changes.len(), outcome.global_count))
            }
            VdzBatchStep::EquipmentAdd {
                driver,
                name,
                clone_from,
                protocol_id,
                config_overrides,
                ip,
                port,
                unit_id,
                scan_group_name,
                scan_mode,
                scan_interval,
                scan_rate_ms,
            } => {
                let targets = swx::read_targets(cfb, None);
                let t = select_single_target(targets, Some(target_name.as_str()))?;
                let added = apply_equipment_add_on_cfb(
                    cfb,
                    &t,
                    driver,
                    name,
                    clone_from.as_deref(),
                    protocol_id.as_deref(),
                    config_overrides,
                    ip.as_deref(),
                    *port,
                    *unit_id,
                    scan_group_name.as_deref(),
                    *scan_mode,
                    scan_interval.as_deref(),
                    *scan_rate_ms,
                )?;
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
                    sync_equipment_renames_in_tagdb(cfb, cur_k, &t.name, std::slice::from_ref(&renamed), warnings)?;
                }
                Ok(format!(
                    "equipment_rename: {}/{} → {}",
                    renamed.driver, renamed.old_name, renamed.new_name
                ))
            }
            VdzBatchStep::ScanGroupEdit {
                op,
                driver,
                equipment,
                scan_group,
                name,
                clone_from,
                scan_mode,
                scan_interval,
                scan_rate_ms,
                new_name,
                force,
            } => {
                let targets = swx::read_targets(cfb, None);
                let t = select_single_target(targets, Some(target_name.as_str()))?;
                let (_, eq_name, sg_info, changes) = apply_scangroup_edit_on_cfb(
                    cfb,
                    &t,
                    *op,
                    driver.as_deref(),
                    equipment.as_deref(),
                    scan_group.as_deref(),
                    name.as_deref(),
                    clone_from.as_deref(),
                    new_name.as_deref(),
                    *scan_mode,
                    scan_interval.as_deref(),
                    *scan_rate_ms,
                    *force,
                    warnings,
                )?;
                let op_label = match op {
                    ScanGroupOp::Edit => "edit",
                    ScanGroupOp::Add => "add",
                    ScanGroupOp::Delete => "delete",
                };
                Ok(format!(
                    "scan_group_edit ({op_label} {eq_name}/{}): {} change(s)",
                    sg_info.name,
                    changes.len()
                ))
            }
            VdzBatchStep::DriverEdit(spec) => {
                let targets = swx::read_targets(cfb, None);
                let t = select_single_target(targets, Some(target_name.as_str()))?;
                let outcome = apply_driver_edit_on_cfb(
                    cfb,
                    &t,
                    spec.op,
                    spec.driver.as_deref(),
                    spec.family.as_deref(),
                    spec.force,
                    spec.from_vdz.as_deref(),
                    spec.source_target.as_deref(),
                    spec.source_driver.as_deref(),
                    spec.new_name.as_deref(),
                    spec.include_equipments,
                    spec.equipment_name_prefix.as_deref(),
                    &spec.driver_config_overrides,
                )?;
                let op_label = match spec.op {
                    DriverEditOp::Add => "add",
                    DriverEditOp::Delete => "delete",
                    DriverEditOp::Import => "import",
                };
                Ok(format!(
                    "driver_edit ({op_label}): {} ({}, {} equipment(s))",
                    outcome.driver,
                    outcome.storage,
                    outcome.equipments.len()
                ))
            }
            VdzBatchStep::PlcDialogTable(spec) => {
                let targets = swx::read_targets(cfb, None);
                let t = select_single_target(targets, Some(target_name.as_str()))?;
                let has_edits = spec.enabled.is_some()
                    || spec.start_address.is_some()
                    || spec.read_address.is_some()
                    || spec.cycle_time_ms.is_some()
                    || spec.alarm_group_name.is_some()
                    || spec.alarm_group_id.is_some()
                    || spec.plc_time_format.is_some()
                    || spec.hmi_time_format.is_some()
                    || spec.functions.is_some()
                    || !spec.add_functions.is_empty()
                    || !spec.remove_functions.is_empty()
                    || spec.alarm_table_size.is_some()
                    || spec.free_format_print_table_size.is_some();
                let op = resolve_plc_dialog_table_op(spec.op, spec.equipment.as_deref(), has_edits);
                let (tables, table, changes) = apply_plc_dialog_table_on_cfb(
                    cfb,
                    &t,
                    op,
                    spec.driver.as_deref(),
                    spec.equipment.as_deref(),
                    spec.enabled,
                    spec.start_address.as_deref(),
                    spec.read_address.as_deref(),
                    spec.cycle_time_ms,
                    spec.alarm_group_name.as_deref(),
                    spec.alarm_group_id,
                    spec.plc_time_format.as_deref(),
                    spec.hmi_time_format.as_deref(),
                    spec.functions.as_deref(),
                    &spec.add_functions,
                    &spec.remove_functions,
                    spec.alarm_table_size,
                    spec.free_format_print_table_size,
                )?;
                match op {
                    PlcDialogTableOp::List => Ok(format!("plc_dialog_table (list): {} equipment(s)", tables.len())),
                    PlcDialogTableOp::Read => {
                        let eq = table.as_ref().map(|x| x.equipment.as_str()).unwrap_or("?");
                        let en = table.as_ref().is_some_and(|x| x.enabled);
                        Ok(format!("plc_dialog_table (read {eq}): enabled={en}"))
                    }
                    PlcDialogTableOp::Edit => {
                        let eq = table.as_ref().map(|x| x.equipment.as_str()).unwrap_or("?");
                        Ok(format!("plc_dialog_table (edit {eq}): {} change(s)", changes.len()))
                    }
                }
            }
            VdzBatchStep::AlarmGroupEdit(spec) => {
                let (name, _info, _unbound, changes) =
                    apply_alarm_group_edit_on_cfb(cfb, cur_k, spec, &step_field)?;
                Ok(format!("alarm_group_edit ({name}): {}", changes.join("; ")))
            }
            VdzBatchStep::TargetLifecycle(spec) => match spec.op {
                TargetLifecycleOp::List => {
                    let details = swx::list_targets_detailed_from_cfb(cfb)?;
                    let list: Vec<&str> = details.iter().map(|d| d.name.as_str()).collect();
                    Ok(format!("target_lifecycle (list): {} target(s) [{}]", list.len(), list.join(", ")))
                }
                TargetLifecycleOp::Clone => {
                    let new_name = spec
                        .new_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| VijeoError::invalid(format!("{step_field}.new_name"), "`new_name` is required for target clone"))?;
                    let model_spec = self.resolve_clone_model_spec(spec)?;
                    let empty_cfb = cfb::CompoundFile::create(Cursor::new(Vec::new()))
                        .map_err(|e| VijeoError::Internal(format!("failed to create scratch CFB: {e}")))?;
                    let prev_cfb = std::mem::replace(cfb, empty_cfb);
                    let swx_bytes = swx::into_bytes(prev_cfb)?;
                    let base_slice = match base_vdz_bytes.as_ref() {
                        Some(b) => b.as_slice(),
                        None => {
                            let raw = std::fs::read(src_vdz).map_err(|e| VijeoError::io(src_vdz, e))?;
                            *base_vdz_bytes = Some(raw);
                            base_vdz_bytes.as_deref().unwrap()
                        }
                    };
                    let coalesced = coalesce_data_ops(data_ops);
                    let current_vdz = replace_swx_and_data_files_in_bytes(base_slice, &swx_bytes, &coalesced)?;
                    let src_target = resolve_clone_source_target(&current_vdz, spec.target.as_deref().or(Some(target_name.as_str())))?;
                    let (new_vdz, outcome) = swx::clone_target(&current_vdz, &src_target, new_name, model_spec.as_ref())?;
                    data_ops.clear();
                    *cfb = open_cfb_from_vdz_bytes(&new_vdz)?;
                    *base_vdz_bytes = Some(new_vdz);
                    let names = swx::target_names(cfb).unwrap_or_default();
                    if let Some(pos) = names.iter().position(|n| n.eq_ignore_ascii_case(target_name)) {
                        *k = pos;
                    }
                    Ok(format!(
                        "target_lifecycle (clone): {} → {} ({}, id={})",
                        outcome.source_name, outcome.new_name, outcome.new_storage, outcome.new_target_id
                    ))
                }
                TargetLifecycleOp::Delete => {
                    let del_target = spec
                        .target
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| VijeoError::invalid(format!("{step_field}.target"), "`target` is required for target delete"))?;
                    let empty_cfb = cfb::CompoundFile::create(Cursor::new(Vec::new()))
                        .map_err(|e| VijeoError::Internal(format!("failed to create scratch CFB: {e}")))?;
                    let prev_cfb = std::mem::replace(cfb, empty_cfb);
                    let swx_bytes = swx::into_bytes(prev_cfb)?;
                    let base_slice = match base_vdz_bytes.as_ref() {
                        Some(b) => b.as_slice(),
                        None => {
                            let raw = std::fs::read(src_vdz).map_err(|e| VijeoError::io(src_vdz, e))?;
                            *base_vdz_bytes = Some(raw);
                            base_vdz_bytes.as_deref().unwrap()
                        }
                    };
                    let coalesced = coalesce_data_ops(data_ops);
                    let current_vdz = replace_swx_and_data_files_in_bytes(base_slice, &swx_bytes, &coalesced)?;
                    let (new_vdz, outcome) = swx::delete_target(&current_vdz, del_target)?;
                    data_ops.clear();
                    *cfb = open_cfb_from_vdz_bytes(&new_vdz)?;
                    *base_vdz_bytes = Some(new_vdz);
                    let names = swx::target_names(cfb).unwrap_or_default();
                    if let Some(pos) = names.iter().position(|n| n.eq_ignore_ascii_case(target_name)) {
                        *k = pos;
                    } else if let Some(first) = names.first() {
                        *k = 0;
                        *target_name = first.clone();
                    }
                    Ok(format!(
                        "target_lifecycle (delete): {} ({}, {} remaining)",
                        outcome.deleted_name,
                        outcome.deleted_storage,
                        outcome.remaining_targets.len()
                    ))
                }
            },
            VdzBatchStep::SecurityUsers { operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations is empty"));
                }
                let mut count = 0usize;
                for (oi, op) in operations.iter().enumerate() {
                    apply_security_user_edit_op(cfb, cur_k, op, &format!("{step_field}.operations[{oi}]"))?;
                    count += 1;
                }
                Ok(format!("security_users: {count} operation(s)"))
            }
            VdzBatchStep::Recipes { operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations is empty"));
                }
                let ops: Vec<subsystems::RecipeEditOp> = operations.iter().map(map_recipe_edit_op).collect();
                let outcome = subsystems::edit_recipes_offline(cfb, cur_k, &ops, false)?;
                warnings.extend(outcome.warnings);
                Ok(format!("recipes: {} change(s)", outcome.changes.len()))
            }
            VdzBatchStep::DataLogging { operations } => {
                if operations.is_empty() {
                    return Err(VijeoError::invalid(&step_field, "operations is empty"));
                }
                let ops: Vec<subsystems::DataLogEditOp> = operations.iter().map(map_datalog_edit_op).collect();
                let outcome = subsystems::edit_data_logging_offline(cfb, cur_k, &ops, false)?;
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
                let edited = screens::edit_popup_window(cfb, cur_k, window, &spec, false)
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
                    cur_k,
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
                let edited = screens::edit_panel_props(cfb, cur_k, group.as_deref(), panel, &changes_spec, false)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?;
                Ok(format!(
                    "panel_props_edit ({}): {} change(s)",
                    edited.panel.path,
                    edited.changes.len()
                ))
            }
            VdzBatchStep::PanelMove { group, panel, dest_folder } => {
                let dest = dest_folder.as_deref().map(str::trim).filter(|s| !s.is_empty());
                let moved = screens::move_panel(cfb, cur_k, group.as_deref(), panel, dest)
                    .map_err(|e| VijeoError::invalid(&step_field, e))?;
                Ok(format!("panel_move: {} → {} (id={})", moved.old_path, moved.path, moved.id))
            }
            VdzBatchStep::PanelFolderDelete { group, path, recursive, force } => {
                let deleted = screens::delete_panel_folder(cfb, cur_k, group.as_deref(), path, *recursive, *force)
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
                let res = panel_ops::import_panel_from_vdz(cfb, cur_k, &opts)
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
                    apply_language_edit_ops_on_cfb(cfb, cur_k, operations, &format!("{step_field}.operations"), false)?;
                Ok(format!(
                    "languages: {} operation(s) ({} language(s))",
                    changes.len(),
                    info.languages.len()
                ))
            }
            VdzBatchStep::ResourceEdit(spec) => {
                let changes =
                    apply_resource_edit_ops_on_cfb(cfb, cur_k, &spec.operations, &format!("{step_field}.operations"))?;
                Ok(format!("resource_edit: {} operation(s) ({})", changes.len(), changes.join("; ")))
            }
            VdzBatchStep::DataFiles(spec) => {
                let out = apply_data_files_on_cfb(cfb, cur_k, spec, &step_field)?;
                data_ops.extend(out.data_ops);
                Ok(out.summary)
            }
            VdzBatchStep::FunctionKeys(spec) => {
                let out = apply_function_keys_on_cfb(cfb, cur_k, spec, &step_field)?;
                Ok(out.summary)
            }
            VdzBatchStep::Peripherals(spec) => {
                let out = apply_peripherals_on_cfb(cfb, cur_k, spec, &step_field)?;
                Ok(out.summary)
            }
        }
    }
}

#[cfg(test)]
#[allow(unused_variables)]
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
        let cfg = backend.config().unwrap(); let vars_ops = backend.offline_variables().unwrap(); let panels_ops = backend.offline_panels().unwrap(); let io_ops = backend.offline_io().unwrap(); let subs_ops = backend.offline_subsystems().unwrap(); let analysis_ops = backend.offline_analysis().unwrap();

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
        let err = analysis_ops.vdz_batch(&req).expect_err("should roll back on validation regression");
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
        let cfg = backend.config().unwrap(); let vars_ops = backend.offline_variables().unwrap(); let panels_ops = backend.offline_panels().unwrap(); let io_ops = backend.offline_io().unwrap(); let subs_ops = backend.offline_subsystems().unwrap(); let analysis_ops = backend.offline_analysis().unwrap();

        // 1. Add LAB3_PLC_MT and give it a different word_order (4 vs 6) via ExtendedTargetConfigChanges.
        let step_add_lab3: VdzBatchStep = serde_json::from_value(serde_json::json!({
            "step": "equipment_add",
            "driver": "ModbusTCP",
            "name": "LAB3_PLC_MT",
            "ip": "10.0.3.10",
            "port": 502,
            "unit_id": 1
        }))
        .unwrap();
        let step_edit_lab3: VdzBatchStep = serde_json::from_value(serde_json::json!({
            "step": "config",
            "changes": {
                "equipment": [{
                    "name": "LAB3_PLC_MT",
                    "word_order": 4
                }]
            }
        }))
        .unwrap();
        let res1 = analysis_ops
            .vdz_batch(&VdzBatchRequest {
                path: work.clone(),
                target: None,
                steps: vec![step_add_lab3, step_edit_lab3],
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
            "name": "LAB5_PLC_MT",
            "ip": "10.0.5.10"
        }))
        .unwrap();
        let err = analysis_ops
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

        // 3. Passing `clone_from: "LAB3_PLC_MT"` succeeds and copies LAB3's word_order=4 profile.
        let step_cloned: VdzBatchStep = serde_json::from_value(serde_json::json!({
            "step": "equipment_add",
            "driver": "ModbusTCP",
            "name": "LAB5_PLC_MT",
            "clone_from": "LAB3_PLC_MT",
            "ip": "10.0.5.10",
            "unit_id": 2
        }))
        .unwrap();
        let res2 = analysis_ops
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
        assert!(res2.step_summaries[0].contains("cloned_from=LAB3_PLC_MT"), "{:?}", res2.step_summaries);

        let after = cfg.file_config(&work, None).unwrap();
        let lab5 = after.targets[0].drivers[0]
            .equipment
            .iter()
            .find(|e| e.name == "LAB5_PLC_MT")
            .unwrap();
        let lab3 = after.targets[0].drivers[0]
            .equipment
            .iter()
            .find(|e| e.name == "LAB3_PLC_MT")
            .unwrap();
        assert!(lab5.address.as_deref().unwrap().contains(":1:4:3:"), "{:?}", lab5.address);
        assert_eq!(lab5.ip_address.as_deref(), Some("10.0.5.10"));
        assert_eq!(lab5.unit_id, Some(2));
        assert!(lab3.address.as_deref().unwrap().contains(":1:4:3:"), "{:?}", lab3.address);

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
        let cfg = backend.config().unwrap(); let vars_ops = backend.offline_variables().unwrap(); let panels_ops = backend.offline_panels().unwrap(); let io_ops = backend.offline_io().unwrap(); let subs_ops = backend.offline_subsystems().unwrap(); let analysis_ops = backend.offline_analysis().unwrap();

        // 1. Direct offline `vdz_panel_create` with kind = Popup (and verify folder rejection).
        let err = panels_ops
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

        let pop_res = panels_ops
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
        let ren_res = panels_ops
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
        let batch_res = analysis_ops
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

        let screens = panels_ops.file_screens(&work, None).unwrap();
        assert!(screens.iter().any(|s| s.group == "Popup Windows" && s.window.as_deref() == Some("PopupDirect")));
        assert!(screens.iter().any(|s| s.group == "Popup Windows" && s.window.as_deref() == Some("PopupBatch")));
        assert!(screens.iter().any(|s| s.group == "Base Panels" && s.path == "CarpetaRenombrada\\Panel5"));

        // 4. Make PopupDirect a multi-panel popup window, test dry_run + direct vdz_panel_rename + batch panel_rename with kind="popup".
        panels_ops.vdz_panel_clone(&VdzPanelCloneRequest {
            path: work.clone(),
            target: None,
            group: Some("Popup Windows".into()),
            source_panel: "PopupDirect\\Panel1".into(),
            new_name: "Panel2".into(),
            dest_folder: None,
            empty: false,
            panel_id: None,
            master_panel_id: None,
            panel_id_map: Default::default(),
            skip_on_open_scripts: false,
            save_as: None,
            overwrite: true,
            dry_run: false,
        })
        .unwrap();

        let dry = panels_ops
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

        let direct_ren = panels_ops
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
        let batch_ren = analysis_ops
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
        let screens_after = panels_ops.file_screens(&work, None).unwrap();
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
        let cfg = backend.config().unwrap(); let vars_ops = backend.offline_variables().unwrap(); let panels_ops = backend.offline_panels().unwrap(); let io_ops = backend.offline_io().unwrap(); let subs_ops = backend.offline_subsystems().unwrap(); let analysis_ops = backend.offline_analysis().unwrap();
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
        let dry_res = io_ops.vdz_scangroup_edit(&dry).unwrap();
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
        let edit_res = io_ops.vdz_scangroup_edit(&edit_req).unwrap();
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
        let ov = analysis_ops.overview_file(&work, None).unwrap();
        assert_eq!(ov.targets[0].equipment[0].scan_groups, vec!["ModbusEquipment01SG01"]);
        assert_eq!(ov.targets[0].equipment[0].scan_rate.as_deref(), Some("Fast (50 ms)"));

        // 5. vdz_batch: equipment_add (registers equipment name in TagDB!) + external variable using equipment name
        //    + scan_group_edit by equipment name to Slow (1000 ms), with validate_after=true.
        let steps: Vec<VdzBatchStep> = serde_json::from_value(serde_json::json!([
            {
                "step": "equipment_add",
                "driver": "ModbusTCP",
                "name": "LAB5_PLC_MT",
                "ip": "10.0.5.10",
                "port": 502,
                "unit_id": 1,
                "scan_mode": "user_defined"
            },
            {
                "step": "variables",
                "operations": [{
                    "op": "add",
                    "name": "LAB5_Status",
                    "data_type": "BOOL",
                    "source": "External",
                    "scan_group": "LAB5_PLC_MT",
                    "address": "%M10"
                }]
            },
            {
                "step": "scan_group_edit",
                "equipment": "LAB5_PLC_MT",
                "scan_mode": "slow"
            }
        ]))
        .unwrap();
        let batch_res = analysis_ops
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

        // 6. vdz_equipment_remove refuses while LAB5_Status still references LAB5_PLC_MT (prevents Error 1110).
        let rem_err = io_ops
            .vdz_equipment_remove(&VdzEquipmentRemoveRequest {
                path: work.clone(),
                target: None,
                driver: "ModbusTCP".into(),
                equipment: "LAB5_PLC_MT".into(),
                save_as: None,
                overwrite: true,
                dry_run: false,
            })
            .unwrap_err();
        assert!(rem_err.to_string().contains("LAB5_Status"), "expected variable guard error, got: {rem_err}");

        // 7. After deleting LAB5_Status, vdz_equipment_remove succeeds and cleans up TagDatabase block 4010.
        let del_req: VariablesEditRequest = serde_json::from_value(serde_json::json!({
            "path": work,
            "edits": [{ "op": "delete", "name": "LAB5_Status", "force": true }]
        }))
        .unwrap();
        vars_ops.edit_file_variables(&del_req).unwrap();
        let rem_ok = io_ops
            .vdz_equipment_remove(&VdzEquipmentRemoveRequest {
                path: work.clone(),
                target: None,
                driver: "ModbusTCP".into(),
                equipment: "LAB5_PLC_MT".into(),
                save_as: None,
                overwrite: true,
                dry_run: false,
            })
            .unwrap();
        assert!(rem_ok.written);

        // Confirm TagDatabase no longer lists LAB5_PLC_MT in scan groups.
        let mut cfb = swx::open_vdz(&work).unwrap();
        let db = crate::tagdb::TagDb::parse(
            swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .unwrap();
        assert!(
            !db.groups.get("scan").is_some_and(|g| g.values().any(|n| n == "LAB5_PLC_MT")),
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
        let cfg = backend.config().unwrap(); let vars_ops = backend.offline_variables().unwrap(); let panels_ops = backend.offline_panels().unwrap(); let io_ops = backend.offline_io().unwrap(); let subs_ops = backend.offline_subsystems().unwrap(); let analysis_ops = backend.offline_analysis().unwrap();

        // Discover an existing base panel ID and text/shape object to verify scaling + font + security logout.
        let screens_before = panels_ops.file_screens(&work, None).unwrap();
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

        let res = analysis_ops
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
        let screens_after = panels_ops.file_screens(&work, None).unwrap();
        let pop = screens_after.iter().find(|s| s.window.as_deref() == Some("PopAlarma")).unwrap();
        assert_eq!(pop.window_width, Some(260));
        assert_eq!(pop.window_height, Some(180));

        // 3. Verify scaled geometry + scaled font on Title55.
        let objs = panels_ops.file_panel_objects(&work, None, None, &first_base.path).unwrap();
        let title = objs.objects.iter().find(|o| o.name == "Title55").unwrap();
        assert_eq!((title.left, title.top, title.width, title.height), (10, 10, 100, 20));
        assert!(
            title.strings.iter().any(|s| s.starts_with("font=") && s.contains("Arial")),
            "expected scaled Arial font in strings: {:?}",
            title.strings
        );

        // 4. Verify security logout panel & inactivity timeout.
        let subs = subs_ops.file_subsystems(&work, None, SubsystemSection::Security).unwrap();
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
        let cfg = backend.config().unwrap(); let vars_ops = backend.offline_variables().unwrap(); let panels_ops = backend.offline_panels().unwrap(); let io_ops = backend.offline_io().unwrap(); let subs_ops = backend.offline_subsystems().unwrap(); let analysis_ops = backend.offline_analysis().unwrap();

        // Read existing language & first translation row ID before editing.
        let lang_before = subs_ops.file_languages(&work, None, true).unwrap();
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

        let res = analysis_ops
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
        let subs = subs_ops.file_subsystems(&work, None, SubsystemSection::Security).unwrap();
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
        let all_screens = panels_ops.file_screens(&work, None).unwrap();
        assert!(all_screens.iter().any(|s| s.group == "Master Panels" && s.name == "MasterP0"));
        assert!(all_screens.iter().any(|s| s.group == "Base Panels" && s.path == "FolderMoveDst\\PanelMoved"));
        assert!(all_screens.iter().any(|s| s.group == "Base Panels" && s.path == "FolderMoveDst\\ImportedAlarmasPanel"));
        let props_read = panels_ops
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
        let objs = panels_ops.file_panel_objects(&work, None, Some("base"), "FolderMoveDst\\PanelMoved").unwrap();
        assert!(objs.objects.iter().any(|o| o.name == "LogoP0" && o.kind == "Image"), "{:?}", objs.objects);

        // Verify P0 #5 languages & translations persisted.
        let lang_after = subs_ops.file_languages(&work, None, true).unwrap();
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

    #[test]
    fn vdz_batch_p1_end_to_end_all_five_capabilities() {
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
        if !corpus.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join("vijeo-batch-p1-e2e");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let work = dir.join("work_p1.vdz");
        let csv_out = dir.join("vars_p1.csv");
        std::fs::copy(&corpus, &work).unwrap();

        let backend = crate::Vd63Factory::create_offline(&BackendConfig::default()).unwrap();
        let cfg = backend.config().unwrap(); let vars_ops = backend.offline_variables().unwrap(); let panels_ops = backend.offline_panels().unwrap(); let io_ops = backend.offline_io().unwrap(); let subs_ops = backend.offline_subsystems().unwrap(); let analysis_ops = backend.offline_analysis().unwrap();

        let steps: Vec<VdzBatchStep> = serde_json::from_value(serde_json::json!([
            // P1 #4: UDT add/edit/delete + in-place variable retype
            {
                "step": "variables",
                "operations": [
                    {
                        "op": "add_data_type",
                        "name": "P1Pump",
                        "members": [
                            { "name": "Run", "data_type": "BOOL" },
                            { "name": "Speed", "data_type": "INT" }
                        ]
                    },
                    {
                        "op": "edit_data_type",
                        "name": "P1Pump",
                        "new_name": "P1Motor",
                        "add_members": [{ "name": "Temp", "data_type": "REAL" }],
                        "rename_members": [{ "old_name": "Run", "new_name": "Running" }],
                        "retype_members": [{ "name": "Speed", "data_type": "DINT" }]
                    },
                    {
                        "op": "add_data_type",
                        "name": "P1TempUdt",
                        "members": [{ "name": "Flag", "data_type": "BOOL" }]
                    },
                    {
                        "op": "delete_data_type",
                        "name": "P1TempUdt"
                    },
                    {
                        "op": "add",
                        "name": "P1Val",
                        "data_type": "INT",
                        "source": "Internal"
                    },
                    {
                        "op": "retype",
                        "name": "P1Val",
                        "data_type": "REAL"
                    },
                    {
                        "op": "add",
                        "name": "P1State",
                        "data_type": "INT",
                        "source": "Internal"
                    }
                ]
            },
            // P1 #1: Graphics & Layout (NativeList MessageDisplay + set_properties + group/z-order/ungroup)
            { "step": "panel_create", "kind": "base", "name": "P1Graphics" },
            {
                "step": "panel_insert",
                "group": "base",
                "panel": "P1Graphics",
                "items": [
                    {
                        "create": { "type": "rectangle", "fill": "224466", "line": "FFFFFF" },
                        "name": "BoxA",
                        "x": 20,
                        "y": 20,
                        "width": 120,
                        "height": 60
                    },
                    {
                        "create": { "type": "text", "text": "P1 Label" },
                        "name": "LblA",
                        "x": 30,
                        "y": 35,
                        "width": 100,
                        "height": 25
                    },
                    {
                        "create": {
                            "type": "message_display",
                            "variable": "P1State",
                            "num_states": 3
                        },
                        "name": "MsgP1",
                        "x": 20,
                        "y": 100,
                        "width": 180,
                        "height": 36
                    }
                ]
            },
            {
                "step": "panel_edit",
                "group": "base",
                "panel": "P1Graphics",
                "operations": [
                    {
                        "op": "set_properties",
                        "object": "LblA",
                        "properties": { "text_align": "center", "v_align": "middle" }
                    },
                    {
                        "op": "set_properties",
                        "object": "BoxA",
                        "properties": { "line_width": "3", "line_style": "dash" }
                    },
                    { "op": "group", "objects": ["BoxA", "LblA"], "group_name": "GrpP1" },
                    { "op": "bring_to_front", "object": "MsgP1" },
                    { "op": "ungroup", "object": "GrpP1" }
                ]
            },
            // P1 #2: AlarmGroups CRUD
            {
                "step": "alarm_group_edit",
                "op": "add",
                "name": "P1Alarms",
                "description": "P1 Critical Alarms",
                "history_records": 500,
                "alarm_behavior": "OptionalACK"
            },
            {
                "step": "alarm_group_edit",
                "op": "edit",
                "name": "P1Alarms",
                "new_name": "P1AlarmsRenamed",
                "log_records": 250,
                "save_to_file": true
            },
            {
                "step": "alarm_group_edit",
                "op": "add",
                "name": "P1TempAlarm"
            },
            {
                "step": "alarm_group_edit",
                "op": "delete",
                "name": "P1TempAlarm"
            },
            // P1 #3: Multi-Driver I/O, ScanGroup Add/Edit/Delete, Driver Add/Delete & PLC Dialog Table
            {
                "step": "driver_edit",
                "op": "add",
                "family": "modbus_rtu",
                "new_name": "P1RtuDriver"
            },
            {
                "step": "driver_edit",
                "op": "add",
                "family": "modbus_rtu",
                "new_name": "P1TempDriver"
            },
            {
                "step": "driver_edit",
                "op": "delete",
                "driver": "P1TempDriver",
                "force": true
            },
            {
                "step": "equipment_add",
                "driver": "P1RtuDriver",
                "name": "P1RtuPlc",
                "config_overrides": { "slave_address": "5" }
            },
            {
                "step": "scan_group_edit",
                "op": "add",
                "driver": "P1RtuDriver",
                "equipment": "P1RtuPlc",
                "name": "P1FastSg",
                "scan_mode": "fast"
            },
            {
                "step": "scan_group_edit",
                "op": "edit",
                "driver": "P1RtuDriver",
                "equipment": "P1RtuPlc",
                "scan_group": "P1FastSg",
                "new_name": "P1SlowSg",
                "scan_mode": "slow"
            },
            {
                "step": "scan_group_edit",
                "op": "delete",
                "driver": "P1RtuDriver",
                "equipment": "P1RtuPlc",
                "scan_group": "P1SlowSg"
            },
            {
                "step": "plc_dialog_table",
                "op": "edit",
                "driver": "P1RtuDriver",
                "equipment": "P1RtuPlc",
                "enabled": true,
                "start_address": "%MW100",
                "cycle_time_ms": 2000,
                "add_functions": ["DisPageNum"]
            },
            // P1 #5: Secondary target properties & Target Lifecycle (list/clone/delete)
            {
                "step": "config",
                "changes": {
                    "secondary": {
                        "eth1_dhcp_enabled": true,
                        "eth1_dhcp_host_name": "HMI-P1-DHCP",
                        "sram_data_flush_rate_ms": 500,
                        "discard_queued_writes": true,
                        "hide_mouse_cursor": true
                    }
                }
            },
            { "step": "target_lifecycle", "op": "list" },
            { "step": "target_lifecycle", "op": "clone", "new_name": "TargetP1Clone" },
            { "step": "target_lifecycle", "op": "clone", "new_name": "TargetP1Drop" },
            { "step": "target_lifecycle", "op": "delete", "target": "TargetP1Drop" }
        ]))
        .unwrap();

        let res = analysis_ops
            .vdz_batch(&VdzBatchRequest {
                path: work.clone(),
                target: None,
                steps,
                save_as: None,
                overwrite: true,
                validate_after: false,
                fail_on_validation_errors: false,
                dry_run: false,
            })
            .unwrap();
        assert!(res.written, "{res:?}");
        assert_eq!(res.steps_executed, 21);

        // Verify P1 #4: retyped variable + CSV export.
        let orig_target = res.target.clone();
        let vars = vars_ops.file_variables(&work, Some(&orig_target), false, false).unwrap();
        let p1_val = vars.iter().find(|v| v.name == "P1Val").expect("P1Val");
        assert_eq!(p1_val.data_type, "REAL");
        let csv_res = vars_ops
            .vdz_variable_export_csv(&VdzVariableExportCsvRequest {
                path: work.clone(),
                target: Some(orig_target.clone()),
                folder: None,
                source: None,
                equipment: None,
                prefix: None,
                language: None,
                include_system: false,
                include_indirect: true,
                vijeo_version: None,
                save_to: Some(csv_out.clone()),
                overwrite: true,
            })
            .unwrap();
        assert!(csv_res.variable_count >= 2);
        assert!(csv_res.csv_text.contains("P1Val"), "{}", csv_res.csv_text);
        assert!(csv_out.is_file());

        // Verify P1 #1: NativeList MessageDisplay + ungrouped BoxA & LblA.
        let objs = panels_ops.file_panel_objects(&work, Some(&orig_target), Some("base"), "P1Graphics").unwrap();
        assert!(objs.objects.iter().any(|o| o.name == "MsgP1"), "{:?}", objs.objects);
        assert!(objs.objects.iter().any(|o| o.name == "BoxA"), "{:?}", objs.objects);
        assert!(objs.objects.iter().any(|o| o.name == "LblA"), "{:?}", objs.objects);

        // Verify P1 #2: AlarmGroups via vdz_subsystems(section=alarms).
        let subs = subs_ops.file_subsystems(&work, Some(&orig_target), SubsystemSection::Alarms).unwrap();
        let alarms = subs.alarms.expect("alarms section");
        let ag = alarms.iter().find(|a| a.name == "P1AlarmsRenamed").expect("P1AlarmsRenamed");
        assert_eq!(ag.description, "P1 Critical Alarms");
        assert_eq!(ag.history_records, Some(500));
        assert_eq!(ag.log_records, Some(250));
        assert_eq!(ag.alarm_behavior, "OptionalACK");
        assert!(ag.save_to_file);
        assert!(!alarms.iter().any(|a| a.name == "P1TempAlarm"));

        // Verify P1 #3: Driver + multi-driver equipment + PLC Dialog Table read-back.
        let dlg = io_ops
            .vdz_plc_dialog_table(&VdzPlcDialogTableRequest {
                path: work.clone(),
                target: Some(orig_target.clone()),
                op: Some(PlcDialogTableOp::Read),
                driver: Some("P1RtuDriver".into()),
                equipment: Some("P1RtuPlc".into()),
                enabled: None,
                start_address: None,
                read_address: None,
                cycle_time_ms: None,
                alarm_group_name: None,
                alarm_group_id: None,
                plc_time_format: None,
                hmi_time_format: None,
                functions: None,
                add_functions: Vec::new(),
                remove_functions: Vec::new(),
                alarm_table_size: None,
                free_format_print_table_size: None,
                save_as: None,
                overwrite: false,
                dry_run: false,
            })
            .unwrap();
        let tbl = dlg.table.expect("dialog table");
        assert!(tbl.enabled);
        assert_eq!(tbl.start_address, "%MW100");
        assert_eq!(tbl.cycle_time_ms, 2000);

        // Verify P1 #5: Secondary target properties + target lifecycle clone/delete.
        let pcfg = cfg.file_config(&work, None).unwrap();
        assert_eq!(pcfg.targets.len(), 2, "{:?}", pcfg.targets.iter().map(|t| &t.name).collect::<Vec<_>>());
        assert!(pcfg.targets.iter().any(|t| t.name == "TargetP1Clone"));
        assert!(!pcfg.targets.iter().any(|t| t.name == "TargetP1Drop"));
        let orig_cfg = pcfg.targets.iter().find(|t| t.name == orig_target).unwrap();
        let sec = orig_cfg.secondary.as_ref().expect("secondary config");
        assert!(sec.eth1_dhcp_enabled);
        assert_eq!(sec.eth1_dhcp_host_name.as_deref(), Some("HMI-P1-DHCP"));
        assert_eq!(sec.sram_data_flush_rate_ms, 500);
        assert!(sec.discard_queued_writes);
        assert!(sec.hide_mouse_cursor);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vdz_batch_p2_e2e_all_five_capabilities() {
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
        if !corpus.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join("vijeo-batch-p2-e2e");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let work = dir.join("work_p2.vdz");
        std::fs::copy(&corpus, &work).unwrap();

        let backend = Vd63Backend::new_offline(&BackendConfig::default()).unwrap();
        let cfg = backend.config().unwrap(); let vars_ops = backend.offline_variables().unwrap(); let panels_ops = backend.offline_panels().unwrap(); let io_ops = backend.offline_io().unwrap(); let subs_ops = backend.offline_subsystems().unwrap(); let analysis_ops = backend.offline_analysis().unwrap();

        let tc_roots = super::super::p2_ops::resolve_toolchest_roots(&[], None);
        let has_toolchest = !tc_roots.is_empty()
            && panel_ops::resolve_toolchest_part_path(&tc_roots, r"DateTime\Date_Display_01").is_ok();

        let mut step_values = vec![
            // Seed variables for P2 recipes, actions, and function keys.
            serde_json::json!({
                "step": "variables",
                "operations": [
                    { "op": "add", "name": "P2_Bit", "data_type": "BOOL" },
                    { "op": "add", "name": "P2_Int", "data_type": "INT" },
                    { "op": "add", "name": "P2_Str", "data_type": "STRING" }
                ]
            }),
            // P2 #1: Advanced Recipes (add_group, add_ingredient, edit_ingredient, edit_group, edit_manager, add_recipe).
            serde_json::json!({
                "step": "recipes",
                "operations": [
                    { "op": "add_group", "name": "BatchP2Grp", "label": "Batch P2", "ingredients": [{ "label": "Speed", "variable": "P2_Int" }] },
                    { "op": "add_ingredient", "group": "BatchP2Grp", "ingredient": { "label": "Note", "variable": "P2_Str", "editable": false } },
                    { "op": "edit_ingredient", "group": "BatchP2Grp", "ingredient": "Note", "changes": { "editable": true } },
                    { "op": "edit_group", "group": "BatchP2Grp", "changes": { "send_mode": "unconditional", "access_rights": 5 } },
                    { "op": "edit_manager", "changes": { "project_identifier": "BATCH_P2", "download_to": "main_drive" } },
                    { "op": "add_recipe", "group": "BatchP2Grp", "name": "Rec1", "values": ["100", "OK"] }
                ]
            }),
            // P2 #2: Native Actions (mixed native + backward-compatible alias + beep).
            serde_json::json!({
                "step": "actions",
                "operations": [
                    {
                        "op": "add_global",
                        "trigger": { "kind": "event", "event": "OnStartup" },
                        "description": "BatchP2Native",
                        "operations": [
                            { "op": "set", "variable": "P2_Bit" },
                            { "op": "word_xor", "variable": "P2_Int", "value": "1" },
                            { "op": "string_overwrite", "variable": "P2_Str", "value": "INIT" },
                            { "op": "beep" },
                            { "op": "delay", "ms": "50" }
                        ]
                    }
                ]
            }),
            // P2 #3: ResourceLibrary CRUD (text, color, image).
            serde_json::json!({
                "step": "resource_edit",
                "operations": [
                    { "op": "add_text", "name": "BatchTxt", "states": [{ "text": "Off" }, { "text": "On" }] },
                    { "op": "edit_text", "name": "BatchTxt", "state_ops": [{ "op": "add", "state": { "text": "Err" } }] },
                    { "op": "add_color", "name": "BatchClr", "states": [{ "foreground_color": 16777215, "background_color": 65280 }] },
                    { "op": "add_image", "name": "BatchImg", "states": [{ "image": { "kind": "empty" } }] }
                ]
            }),
            // P2 #5a: DataFiles add + delete coalescing + keep one text file in ZIP!
            serde_json::json!({
                "step": "data_files",
                "op": "add",
                "category": "text",
                "alias": "KeepTxt",
                "file_name": "keep.txt",
                "content_text": "P2 batch backup payload"
            }),
            serde_json::json!({
                "step": "data_files",
                "op": "add",
                "category": "text",
                "alias": "TempTxt",
                "file_name": "temp.txt",
                "content_text": "to be deleted"
            }),
            serde_json::json!({
                "step": "data_files",
                "op": "delete",
                "category": "text",
                "alias": "TempTxt"
            }),
            serde_json::json!({
                "step": "data_files",
                "op": "edit_properties",
                "download_to": "main_drive"
            }),
            // P2 #5b: FunctionKeys & IlluminatedSwitches.
            serde_json::json!({
                "step": "function_keys",
                "op": "edit_key",
                "key": "F2",
                "states": [{ "condition": "when_touch", "actions": [{ "type": "bit_toggle", "variable": "P2_Bit" }] }]
            }),
            serde_json::json!({
                "step": "function_keys",
                "op": "list_illuminated"
            }),
            // P2 #5c: Target Peripherals (backlight_timezone, email, printer).
            serde_json::json!({
                "step": "peripherals",
                "op": "edit",
                "backlight_timezone": { "backlight_saver_enabled": true, "backlight_timeout_minutes": 15, "timezone_bias_minutes": 180 },
                "email": { "enabled": true, "servers": [{ "address": "mail.example.local", "port": 25, "sender_name": "HMI", "is_selected": true }] },
                "printer": { "enabled": true, "printer_type": "pcl", "orientation": "landscape" }
            }),
        ];

        // P2 #4: Offline Toolchest part insertion with SmartObject bindings (when Vijeo Toolchest is installed locally).
        if has_toolchest {
            step_values.push(serde_json::json!({
                "step": "panel_insert",
                "group": "base",
                "panel": "Start",
                "items": [{
                    "toolchest_part": "DateTime\\Date_Display_01",
                    "x": 15,
                    "y": 15,
                    "name": "BatchDate01",
                    "bindings": {
                        "DayVariable": "P2_Int",
                        "MonthVariable": "P2_Int",
                        "YearVariable": "P2_Int"
                    }
                }]
            }));
        }

        let expected_steps = step_values.len();
        let steps: Vec<VdzBatchStep> = serde_json::from_value(serde_json::Value::Array(step_values)).unwrap();

        let res = analysis_ops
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
        assert!(res.written, "{res:?}");
        assert_eq!(res.steps_executed, expected_steps);

        // Verify P2 #1 & #3 via vdz_subsystems(All).
        let subs = subs_ops.file_subsystems(&work, None, SubsystemSection::All).unwrap();
        let rec = subs.recipes.expect("recipes");
        assert_eq!(rec.project_identifier.as_deref(), Some("BATCH_P2"));
        assert_eq!(rec.download_to.as_deref(), Some("main_drive"));
        let grp = rec.groups.iter().find(|g| g.name == "BatchP2Grp").expect("BatchP2Grp");
        assert_eq!(grp.send_mode.as_deref(), Some("unconditional"));
        assert_eq!(grp.access_rights, Some(5));
        assert_eq!(grp.ingredients.len(), 2);
        assert_eq!(grp.ingredients[1].editable, Some(true));
        let resources = subs.resources.expect("resources");
        assert!(resources.text_resources.iter().any(|r| r.name == "BatchTxt" && r.states.len() == 3));
        assert!(resources.color_resources.iter().any(|r| r.name == "BatchClr"));
        assert!(resources.image_resources.iter().any(|r| r.name == "BatchImg"));

        // Verify P2 #2 via vdz_scripts(List).
        let scripts = subs_ops
            .vdz_scripts(&VdzScriptsRequest {
                path: work.clone(),
                target: None,
                op: VdzScriptsOp::List,
                save_as: None,
                overwrite: false,
                dry_run: false,
            })
            .unwrap();
        assert!(!scripts.supports_user_functions);
        assert!(scripts.scripts.iter().any(|s| s.source.contains("Sys.beep(false)")));

        // Verify P2 #4 Toolchest object if Toolchest is installed.
        if has_toolchest {
            let objs = panels_ops.file_panel_objects(&work, None, Some("base"), "Start").unwrap();
            assert!(objs.objects.iter().any(|o| o.name == "BatchDate01"), "{:?}", objs.objects);
        }

        // Verify P2 #5a DataFiles in BOTH .SwxCF AND output .vdz ZIP (KeepTxt.txt present, TempTxt.txt absent!).
        let df = subs_ops
            .vdz_data_files(&VdzDataFilesRequest {
                path: work.clone(),
                target: None,
                spec: DataFilesSpec {
                    op: DataFilesOp::List,
                    category: None,
                    alias: None,
                    file_name: None,
                    source_path: None,
                    content_text: None,
                    content_base64: None,
                    data_file_path: None,
                    download_to: None,
                    replace_existing: false,
                    browser_folder_path: None,
                    fep_folder_path: None,
                },
                save_as: None,
                overwrite: false,
                dry_run: false,
            })
            .unwrap();
        let inv = df.inventory.expect("inventory");
        let entries = inv["entries"].as_array().unwrap();
        assert!(entries.iter().any(|e| e["alias"] == "KeepTxt" && e["has_backup_in_vdz"] == true), "{inv}");
        assert!(!entries.iter().any(|e| e["alias"] == "TempTxt"), "{inv}");
        let backups = inv["backup_files"].as_array().unwrap();
        let keep_zip_path = backups
            .iter()
            .find_map(|b| {
                let p = b["zip_path"].as_str()?;
                p.ends_with("KeepTxt.txt").then_some(p)
            })
            .unwrap_or_else(|| panic!("expected KeepTxt.txt in backup_files: {inv}"));
        assert!(!backups.iter().any(|b| b["zip_path"].as_str().unwrap().ends_with("TempTxt.txt")), "{inv}");
        // Vijeo 6.3 Error 2096 requires [Data Files][Text] backups to be UTF-16LE with FF FE BOM.
        {
            let f = std::fs::File::open(&work).unwrap();
            let mut z = zip::ZipArchive::new(f).unwrap();
            let mut entry = z.by_name(keep_zip_path).unwrap();
            let mut raw = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut raw).unwrap();
            assert!(raw.starts_with(&[0xFF, 0xFE]), "expected UTF-16LE BOM in {keep_zip_path}, got {:02X?}", &raw[..raw.len().min(8)]);
        }

        // Verify P2 #5b FunctionKeys & IlluminatedSwitches.
        let fk = subs_ops
            .vdz_function_keys(&VdzFunctionKeysRequest {
                path: work.clone(),
                target: None,
                spec: serde_json::from_value(serde_json::json!({ "op": "list" })).unwrap(),
                save_as: None,
                overwrite: false,
                dry_run: false,
            })
            .unwrap();
        assert!(fk.function_keys.unwrap()["keys"].as_array().unwrap().iter().any(|k| k["key"] == "f2"));

        // Verify P2 #5c Target Peripherals.
        let per = subs_ops
            .vdz_peripherals(&VdzPeripheralsRequest {
                path: work.clone(),
                target: None,
                spec: PeripheralsSpec { op: PeripheralsOp::Read, backlight_timezone: None, email: None, printer: None },
                save_as: None,
                overwrite: false,
                dry_run: false,
            })
            .unwrap();
        assert_eq!(per.backlight_timezone["backlight"]["timeout_minutes"], 15);
        assert_eq!(per.email["enabled"], true);
        assert_eq!(per.printer["enabled"], true);

        // Verify edit_illuminated on a corpus project with IlluminatedSwitchStream (when available).
        let illum_src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus/Reimport.vdz");
        if illum_src.is_file() {
            let illum_work = dir.join("work_illum.vdz");
            std::fs::copy(&illum_src, &illum_work).unwrap();
            let il_res = subs_ops
                .vdz_function_keys(&VdzFunctionKeysRequest {
                    path: illum_work.clone(),
                    target: None,
                    spec: serde_json::from_value(serde_json::json!({
                        "op": "edit_illuminated",
                        "switch_no": 1,
                        "lamp_enabled": true,
                        "lamp_mode": "static",
                        "static_lamp": { "enabled": true, "color": "green", "blink": "none", "dim": false }
                    }))
                    .unwrap(),
                    save_as: None,
                    overwrite: true,
                    dry_run: false,
                })
                .unwrap();
            assert!(il_res.written);
            assert_eq!(il_res.edited_illuminated.unwrap()["lamp_mode"], "static");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
