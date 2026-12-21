//! Offline OfflineSubsystemOps implementation: actions, scripts, subsystems, languages, alarms, security, recipes, data logging, resources, toolchest, data files, function keys, and peripherals.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::Ordering;

use vijeo_core::*;

use crate::{actions, langdb, subsystems, swx, tagdb, validate, vdz};

use crate::backend::{check_vdz_input, Cfb, Vd63Backend};

use super::{check_vdz_or_swx_input, target_index};

impl OfflineSubsystemOps for Vd63Backend {
    fn file_actions(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<Vec<ActionInfo>> {
        self.require(Capability::OfflineActions)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        actions_of(&mut cfb, target)
    }

    fn project_actions_sync(&self, p: ProjectId, target: Option<&str>, sync_from_ui: bool) -> VijeoResult<Vec<ActionInfo>> {
        self.require(Capability::OfflineActions)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_action_list", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        actions_of(&mut cfb, target)
    }

    fn vdz_action_edit(&self, req: &VdzActionEditRequest) -> VijeoResult<VdzActionEditResult> {
        self.require(Capability::OfflineActions)?;
        check_vdz_input("path", &req.path)?;
        if req.operations.is_empty() {
            return Err(VijeoError::invalid("operations", "no operations specified"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let ops: Vec<actions::NativeActionEditOp> =
            req.operations.iter().map(crate::backend::p2_ops::map_native_action_edit_op).collect();
        let outcome = actions::edit_native_actions_offline(&mut cfb, k, &ops, Some(&self.inst.frame_dir), req.dry_run)
            .map_err(|e| VijeoError::invalid("operations", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        Ok(VdzActionEditResult {
            path: dest,
            written,
            target: outcome.target,
            changes: outcome.changes,
            warnings: outcome.warnings,
            global_count: outcome.global_count,
            validation_diff: None,
            notes,
        })
    }

    fn file_subsystems(&self, vdz: &Path, target: Option<&str>, section: SubsystemSection) -> VijeoResult<VdzSubsystemsResult> {
        self.require(Capability::OfflineSubsystems)?;
        check_vdz_or_swx_input("path", vdz)?;
        let mut cfb = self.open_vdz_or_swx(vdz)?;
        subsystems_of(&mut cfb, target, section)
    }

    fn project_subsystems(&self, p: ProjectId, target: Option<&str>, section: SubsystemSection, sync_from_ui: bool) -> VijeoResult<VdzSubsystemsResult> {
        self.require(Capability::OfflineSubsystems)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_subsystems", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        subsystems_of(&mut cfb, target, section)
    }

    fn vdz_security_user_edit(&self, req: &VdzSecurityUserEditRequest) -> VijeoResult<VdzSecurityUserEditResult> {
        self.require(Capability::OfflineSubsystems)?;
        check_vdz_input("path", &req.path)?;
        if req.operations.is_empty() {
            return Err(VijeoError::invalid("operations", "no operations specified"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let mut changes = Vec::new();
        for (i, op) in req.operations.iter().enumerate() {
            let desc = apply_security_user_edit_op(&mut cfb, k, op, &format!("operations[{i}]"))?;
            changes.push(desc);
        }
        let sec = subsystems::read_security(&mut cfb, k)?;
        let users: Vec<serde_json::Value> = sec.users.into_iter().map(|u| serde_json::to_value(u).unwrap_or_default()).collect();
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        Ok(VdzSecurityUserEditResult {
            path: dest,
            written,
            target: names[k].clone(),
            changes,
            users,
            notes,
        })
    }

    fn vdz_recipes_edit(&self, req: &VdzRecipesEditRequest) -> VijeoResult<VdzRecipesEditResult> {
        self.require(Capability::OfflineSubsystems)?;
        check_vdz_input("path", &req.path)?;
        if req.operations.is_empty() {
            return Err(VijeoError::invalid("operations", "no operations specified"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let ops: Vec<subsystems::RecipeEditOp> = req.operations.iter().map(map_recipe_edit_op).collect();
        let outcome = subsystems::edit_recipes_offline(&mut cfb, k, &ops, req.dry_run)?;
        let recipes = serde_json::to_value(subsystems::read_recipes(&mut cfb, k)?).unwrap_or_default();
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        Ok(VdzRecipesEditResult {
            path: dest,
            written,
            target: names[k].clone(),
            changes: outcome.changes,
            warnings: outcome.warnings,
            recipes,
            notes,
        })
    }

    fn vdz_datalogging_edit(&self, req: &VdzDataLoggingEditRequest) -> VijeoResult<VdzDataLoggingEditResult> {
        self.require(Capability::OfflineSubsystems)?;
        check_vdz_input("path", &req.path)?;
        if req.operations.is_empty() {
            return Err(VijeoError::invalid("operations", "no operations specified"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let ops: Vec<subsystems::DataLogEditOp> = req.operations.iter().map(map_datalog_edit_op).collect();
        let outcome = subsystems::edit_data_logging_offline(&mut cfb, k, &ops, req.dry_run)?;
        let data_logging = serde_json::to_value(subsystems::read_data_logging(&mut cfb, k)?).unwrap_or_default();
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        Ok(VdzDataLoggingEditResult {
            path: dest,
            written,
            target: names[k].clone(),
            changes: outcome.changes,
            warnings: outcome.warnings,
            data_logging,
            notes,
        })
    }

    fn file_languages(&self, vdz: &Path, target: Option<&str>, include_translations: bool) -> VijeoResult<VdzLanguageListResult> {
        self.require(Capability::OfflineSubsystems)?;
        check_vdz_or_swx_input("path", vdz)?;
        let mut cfb = self.open_vdz_or_swx(vdz)?;
        languages_of(&mut cfb, target, include_translations)
    }

    fn project_languages(
        &self,
        p: ProjectId,
        target: Option<&str>,
        include_translations: bool,
        sync_from_ui: bool,
    ) -> VijeoResult<VdzLanguageListResult> {
        self.require(Capability::OfflineSubsystems)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_language_list", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        languages_of(&mut cfb, target, include_translations)
    }

    fn vdz_language_edit(&self, req: &VdzLanguageEditRequest) -> VijeoResult<VdzLanguageEditResult> {
        self.require(Capability::OfflineSubsystems)?;
        check_vdz_input("path", &req.path)?;
        if req.operations.is_empty() {
            return Err(VijeoError::invalid("operations", "no operations specified"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let (changes, info) = apply_language_edit_ops_on_cfb(&mut cfb, k, &req.operations, "operations", req.dry_run)?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        Ok(VdzLanguageEditResult {
            path: dest,
            written,
            target: names[k].clone(),
            changes,
            languages: map_language_infos(info.languages),
            initial_language_index: info.initial_language_index,
            active_language_index: info.active_language_index,
            total_string_ids: info.total_string_ids,
            notes,
        })
    }

    fn vdz_alarm_group_edit(&self, req: &VdzAlarmGroupEditRequest) -> VijeoResult<VdzAlarmGroupEditResult> {
        self.require(Capability::OfflineSubsystems)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let (final_name, alarm_group, unbound_variables, changes) =
            apply_alarm_group_edit_on_cfb(&mut cfb, k, &req.spec, "alarm_group")?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        Ok(VdzAlarmGroupEditResult {
            path: dest,
            written,
            target: names[k].clone(),
            op: req.spec.op,
            name: final_name,
            alarm_group,
            unbound_variables,
            changes,
            notes,
        })
    }

    fn vdz_scripts(&self, req: &VdzScriptsRequest) -> VijeoResult<VdzScriptsResult> {
        self.run_vdz_scripts(req)
    }

    fn vdz_resource_edit(&self, req: &VdzResourceEditRequest) -> VijeoResult<VdzResourceEditResult> {
        self.run_vdz_resource_edit(req)
    }

    fn vdz_toolchest(&self, req: &VdzToolchestRequest) -> VijeoResult<VdzToolchestResult> {
        self.run_vdz_toolchest(req)
    }

    fn vdz_data_files(&self, req: &VdzDataFilesRequest) -> VijeoResult<VdzDataFilesResult> {
        self.run_vdz_data_files(req)
    }

    fn vdz_function_keys(&self, req: &VdzFunctionKeysRequest) -> VijeoResult<VdzFunctionKeysResult> {
        self.run_vdz_function_keys(req)
    }

    fn vdz_peripherals(&self, req: &VdzPeripheralsRequest) -> VijeoResult<VdzPeripheralsResult> {
        self.run_vdz_peripherals(req)
    }
}

pub(in crate::backend) fn apply_security_user_edit_op(
    cfb: &mut Cfb,
    k: usize,
    op: &SecurityUserEditOp,
    field: &str,
) -> VijeoResult<String> {
    match op {
        SecurityUserEditOp::Add { name, password, description, group } => {
            let u = subsystems::add_user(cfb, k, name, password, description, group.as_deref())?;
            Ok(format!("added user \"{}\" (id={}, group={})", u.name, u.id, u.group.as_deref().unwrap_or("-")))
        }
        SecurityUserEditOp::Set { name, password, description, group } => {
            let grp = group.as_ref().map(|g| g.as_deref());
            let u = subsystems::set_user(cfb, k, name, password.as_deref(), description.as_deref(), grp)?;
            Ok(format!("updated user \"{}\" (id={}, group={})", u.name, u.id, u.group.as_deref().unwrap_or("-")))
        }
        SecurityUserEditOp::Remove { name } => {
            let removed = subsystems::remove_user(cfb, k, name)?;
            if !removed {
                return Err(VijeoError::invalid(field, format!("no user named \"{}\"", name.trim())));
            }
            Ok(format!("removed user \"{}\"", name.trim()))
        }
        SecurityUserEditOp::AddGroup {
            name,
            level,
            download_security,
            data_manager_security,
            webgate_security,
            authentication,
        } => {
            let privs = subsystems::SecurityGroupChanges {
                new_name: None,
                level: *level,
                download_security: *download_security,
                data_manager_security: data_manager_security.clone(),
                webgate_security: webgate_security.clone(),
                authentication: authentication.clone(),
            };
            let g = subsystems::add_group_with_privileges(cfb, k, name, &privs)?;
            Ok(format!("added security group \"{}\" (level={})", g.name, g.level))
        }
        SecurityUserEditOp::SetGroup {
            name,
            new_name,
            level,
            download_security,
            data_manager_security,
            webgate_security,
            authentication,
        } => {
            let changes = subsystems::SecurityGroupChanges {
                new_name: new_name.clone(),
                level: *level,
                download_security: *download_security,
                data_manager_security: data_manager_security.clone(),
                webgate_security: webgate_security.clone(),
                authentication: authentication.clone(),
            };
            let (g, ch) = subsystems::set_group(cfb, k, name, &changes)?;
            Ok(format!(
                "updated security group \"{}\" (level={}): {}",
                g.name,
                g.level,
                if ch.is_empty() { "no changes".to_owned() } else { ch.join(", ") }
            ))
        }
        SecurityUserEditOp::RemoveGroup { name } => {
            let removed = subsystems::remove_group(cfb, k, name)?;
            if !removed {
                return Err(VijeoError::invalid(field, format!("no security group named \"{}\"", name.trim())));
            }
            Ok(format!("removed security group \"{}\"", name.trim()))
        }
        SecurityUserEditOp::SetConfig {
            target_security_enabled,
            mode,
            inactivity_timeout_enabled,
            inactivity_timeout_minutes,
            secured_panel_action,
            secured_panel_id,
            unsecured_panel_action,
            unsecured_panel_id,
            secured_object_action,
            secured_object_panel_id,
            secured_object_display,
            webgate_security,
            data_manager_security,
            download_security,
        } => {
            let cfg_changes = subsystems::SecurityConfigChanges {
                target_security_enabled: *target_security_enabled,
                mode: mode.clone(),
                inactivity_timeout_enabled: *inactivity_timeout_enabled,
                inactivity_timeout_minutes: *inactivity_timeout_minutes,
                secured_panel_action: secured_panel_action.clone(),
                secured_panel_id: *secured_panel_id,
                unsecured_panel_action: unsecured_panel_action.clone(),
                unsecured_panel_id: *unsecured_panel_id,
                secured_object_action: secured_object_action.clone(),
                secured_object_panel_id: *secured_object_panel_id,
                secured_object_display: secured_object_display.clone(),
                webgate_security: *webgate_security,
                data_manager_security: data_manager_security.clone(),
                download_security: *download_security,
            };
            let (_, ch) = subsystems::set_security_config(cfb, k, &cfg_changes)?;
            Ok(format!(
                "updated security config: {}",
                if ch.is_empty() { "no changes".to_owned() } else { ch.join(", ") }
            ))
        }
        SecurityUserEditOp::SetPasswordPolicy {
            expire_after_days,
            max_attempts,
            min_length,
            compare_previous,
            min_uppercase,
            min_lowercase,
            min_digits_or_special,
        } => {
            let pol_changes = subsystems::PasswordPolicyChanges {
                expire_after_days: *expire_after_days,
                max_attempts: *max_attempts,
                min_length: *min_length,
                compare_previous: *compare_previous,
                min_uppercase: *min_uppercase,
                min_lowercase: *min_lowercase,
                min_digits_or_special: *min_digits_or_special,
            };
            let (_, ch) = subsystems::set_password_policy(cfb, k, &pol_changes)?;
            Ok(format!(
                "updated password policy: {}",
                if ch.is_empty() { "no changes".to_owned() } else { ch.join(", ") }
            ))
        }
    }
}

pub(in crate::backend) fn collect_welcome_screen_data_ops(
    t: &TargetConfig,
    changes: &ExtendedTargetConfigChanges,
) -> VijeoResult<(Option<String>, Vec<vdz::DataFileOp>)> {
    let Some(src_path) = changes.props.as_ref().and_then(|p| p.welcome_screen_source_path.as_ref()) else {
        return Ok((None, Vec::new()));
    };
    if !src_path.is_file() {
        return Err(VijeoError::invalid(
            "props.welcome_screen_source_path",
            format!("file does not exist: {}", src_path.display()),
        ));
    }
    let bytes = std::fs::read(src_path).map_err(|e| VijeoError::io(src_path, e))?;
    let explicit_name = changes
        .props
        .as_ref()
        .and_then(|p| p.welcome_screen_file.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let file_name = match explicit_name {
        Some(n) => n.to_owned(),
        None => src_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| VijeoError::invalid("props.welcome_screen_source_path", "invalid file name"))?
            .to_owned(),
    };
    if file_name.contains(['/', '\\']) {
        return Err(VijeoError::invalid("props.welcome_screen_file", "must be a bare file name without path separators"));
    }
    let lower = file_name.to_ascii_lowercase();
    if ![".jpg", ".jpeg"].iter().any(|ext| lower.ends_with(ext)) {
        return Err(VijeoError::invalid(
            "props.welcome_screen_file",
            format!("unsupported image extension for Custom Welcome Screen '{file_name}': Vijeo-Designer requires a JPEG file (.jpg or .jpeg; Error 2591)"),
        ));
    }
    let dir = vdz::target_data_backup_dir(&t.storage)
        .ok_or_else(|| VijeoError::Internal(format!("cannot map target storage '{}' to DataFilesBackup/T_<N>", t.storage)))?;
    // Vijeo-Designer (TaylorWBCOM.dll) always reads the custom welcome screen image from
    // `DataFilesBackup/T_<N>/Splash.jpg`, regardless of the display name stored in `PrimaryTarget/Document`.
    let zip_path = format!("{dir}/Splash.jpg");
    Ok((Some(file_name), vec![vdz::DataFileOp::Put { zip_path, bytes }]))
}

pub(in crate::backend) fn map_recipe_edit_op(op: &RecipeEditOp) -> subsystems::RecipeEditOp {
    crate::backend::p2_ops::map_recipe_edit_op_p2(op)
}

pub(in crate::backend) fn map_datalog_edit_op(op: &DataLogEditOp) -> subsystems::DataLogEditOp {
    match op {
        DataLogEditOp::AddGroup {
            name,
            sampling_type,
            interval_sec,
            deviation,
            storage_type,
            ram_records,
            file_limit,
            num_days,
            num_files_to_keep,
        } => subsystems::DataLogEditOp::AddGroup {
            name: name.clone(),
            sampling_type: sampling_type.clone(),
            interval_sec: *interval_sec,
            deviation: *deviation,
            storage_type: storage_type.clone(),
            ram_records: *ram_records,
            file_limit: file_limit.clone(),
            num_days: *num_days,
            num_files_to_keep: *num_files_to_keep,
        },
        DataLogEditOp::SetGroup {
            name,
            new_name,
            sampling_type,
            interval_sec,
            deviation,
            storage_type,
            ram_records,
            file_limit,
            num_days,
            num_files_to_keep,
        } => subsystems::DataLogEditOp::SetGroup {
            name: name.clone(),
            new_name: new_name.clone(),
            sampling_type: sampling_type.clone(),
            interval_sec: *interval_sec,
            deviation: *deviation,
            storage_type: storage_type.clone(),
            ram_records: *ram_records,
            file_limit: file_limit.clone(),
            num_days: *num_days,
            num_files_to_keep: *num_files_to_keep,
        },
        DataLogEditOp::DeleteGroup { name } => subsystems::DataLogEditOp::DeleteGroup { name: name.clone() },
        DataLogEditOp::SetSchedule { flush_time, start_of_day } => subsystems::DataLogEditOp::SetSchedule {
            flush_time: flush_time.clone(),
            start_of_day: start_of_day.clone(),
        },
    }
}


fn map_alarm_group(g: tagdb::AlarmGroupInfo) -> AlarmGroupInfo {
    AlarmGroupInfo {
        tagdb_id: g.tagdb_id,
        name_id: g.name_id,
        name: g.name,
        description: g.description,
        label_lang_id: g.label_lang_id,
        history_records: g.history_records,
        log_records: g.log_records,
        alarm_behavior: g.alarm_behavior.as_vijeo_str().to_owned(),
        save_to_file: g.save_to_file,
        data_location: g.data_location,
        save_to_subfolder: g.save_to_subfolder,
        auto_increment: g.auto_increment,
        batch_printing: g.batch_printing,
        alarm_data_sharing: g.alarm_data_sharing.as_vijeo_str().to_owned(),
        alarm_dynamic_enabled: g.alarm_dynamic_enabled,
        alarm_max_dynamic_record_sram: g.alarm_max_dynamic_record_sram,
        alarm_update_dynamic_text: g.alarm_update_dynamic_text.as_vijeo_str().to_owned(),
        order: g.order,
        variable_count: g.variable_count,
    }
}

pub(in crate::backend) fn subsystems_of(cfb: &mut Cfb, target: Option<&str>, section: SubsystemSection) -> VijeoResult<VdzSubsystemsResult> {
    let names = swx::target_names(cfb).unwrap_or_default();
    let k = target_index(&names, target)?;
    let (security, recipes, data_logging, alarms, resources) = match section {
        SubsystemSection::All => {
            let rep = subsystems::read_subsystems(cfb, k)?;
            let al = tagdb::read_alarm_groups(cfb, k)?.into_iter().map(map_alarm_group).collect();
            let res = crate::backend::p2_ops::map_resource_summary(rep.resources);
            (Some(rep.security), Some(rep.recipes), Some(rep.data_logging), Some(al), Some(res))
        }
        SubsystemSection::Security => (Some(subsystems::read_security(cfb, k)?), None, None, None, None),
        SubsystemSection::Recipes => (None, Some(subsystems::read_recipes(cfb, k)?), None, None, None),
        SubsystemSection::DataLogging => (None, None, Some(subsystems::read_data_logging(cfb, k)?), None, None),
        SubsystemSection::Alarms => {
            let al = tagdb::read_alarm_groups(cfb, k)?.into_iter().map(map_alarm_group).collect();
            (None, None, None, Some(al), None)
        }
        SubsystemSection::Resources => {
            let res = crate::backend::p2_ops::map_resource_summary(subsystems::list_resources(cfb, k)?);
            (None, None, None, None, Some(res))
        }
    };
    let security_target_flags = if matches!(section, SubsystemSection::All | SubsystemSection::Security) {
        subsystems::read_security_target_flags(cfb, k)
            .ok()
            .flatten()
            .map(|f| SecurityTargetFlagsInfo {
                secured_object_display: f.secured_object_display,
                webgate_security: f.webgate_security,
                data_manager_security: f.data_manager_security,
                download_security: f.download_security,
                usb_media_install: f.usb_media_install,
            })
    } else {
        None
    };
    let backup_alarm_group = if alarms.is_some() { tagdb::read_alarm_backup(cfb, k)? } else { None };
    Ok(VdzSubsystemsResult {
        backup_alarm_group,
        target: names[k].clone(),
        section,
        security,
        security_target_flags,
        recipes,
        data_logging,
        alarms,
        resources,
    })
}


fn build_alarm_group_changes(spec: &AlarmGroupEditSpec, field: &str) -> VijeoResult<tagdb::AlarmGroupChanges> {
    let alarm_behavior = match &spec.alarm_behavior {
        Some(raw) => Some(tagdb::AlarmBehavior::parse_str(raw).ok_or_else(|| {
            VijeoError::invalid(
                format!("{field}.alarm_behavior"),
                format!("invalid alarm_behavior '{raw}' (expected 'MandatoryACK' or 'OptionalACK')"),
            )
        })?),
        None => None,
    };
    let alarm_data_sharing = match &spec.alarm_data_sharing {
        Some(raw) => Some(tagdb::AlarmDataSharing::parse_str(raw).ok_or_else(|| {
            VijeoError::invalid(
                format!("{field}.alarm_data_sharing"),
                format!("invalid alarm_data_sharing '{raw}' (expected 'None', 'ReadOnly', or 'Read/Write')"),
            )
        })?),
        None => None,
    };
    let alarm_update_dynamic_text = match &spec.alarm_update_dynamic_text {
        Some(raw) => Some(tagdb::AlarmUpdateDynamicText::parse_str(raw).ok_or_else(|| {
            VijeoError::invalid(
                format!("{field}.alarm_update_dynamic_text"),
                format!("invalid alarm_update_dynamic_text '{raw}' (expected 'OnActiveState' or 'OnEveryState')"),
            )
        })?),
        None => None,
    };
    Ok(tagdb::AlarmGroupChanges {
        new_name: spec.new_name.clone(),
        description: spec.description.clone(),
        history_records: spec.history_records,
        log_records: spec.log_records,
        alarm_behavior,
        save_to_file: spec.save_to_file,
        data_location: spec.data_location.clone(),
        save_to_subfolder: spec.save_to_subfolder,
        auto_increment: spec.auto_increment,
        alarm_data_sharing,
        alarm_dynamic_enabled: spec.alarm_dynamic_enabled,
        alarm_update_dynamic_text,
    })
}

fn alarm_group_changes_has_edits(c: &tagdb::AlarmGroupChanges) -> bool {
    c.new_name.is_some()
        || c.description.is_some()
        || c.history_records.is_some()
        || c.log_records.is_some()
        || c.alarm_behavior.is_some()
        || c.save_to_file.is_some()
        || c.data_location.is_some()
        || c.save_to_subfolder.is_some()
        || c.auto_increment.is_some()
        || c.alarm_data_sharing.is_some()
        || c.alarm_dynamic_enabled.is_some()
        || c.alarm_update_dynamic_text.is_some()
}

pub(super) type AlarmGroupEditOutcome = (String, Option<AlarmGroupInfo>, Vec<String>, Vec<String>);

pub(in crate::backend) fn apply_alarm_group_edit_on_cfb(
    cfb: &mut Cfb,
    k: usize,
    spec: &AlarmGroupEditSpec,
    field: &str,
) -> VijeoResult<AlarmGroupEditOutcome> {
    let name = spec.name.trim();
    if name.is_empty() {
        return Err(VijeoError::invalid(format!("{field}.name"), "alarm group name cannot be empty"));
    }
    match spec.op {
        AlarmGroupOp::Add => {
            validate::identifier(&format!("{field}.name"), name)?;
            let added = tagdb::add_alarm_group(cfb, k, name)?;
            let mut changes_log = vec![format!("created alarm group '{}' (tagdb_id={})", added.name, added.tagdb_id)];
            let mut ag_changes = build_alarm_group_changes(spec, field)?;
            ag_changes.new_name = None;
            let info = if alarm_group_changes_has_edits(&ag_changes) {
                let edited = tagdb::edit_alarm_group_cfb(cfb, k, &added.name, &ag_changes)?;
                changes_log.push(format!("applied initial settings to '{}'", edited.name));
                map_alarm_group(edited)
            } else {
                tagdb::read_alarm_groups(cfb, k)?
                    .into_iter()
                    .find(|g| g.name.eq_ignore_ascii_case(&added.name))
                    .map(map_alarm_group)
                    .ok_or_else(|| VijeoError::Internal(format!("added alarm group '{}' not found on read-back", added.name)))?
            };
            Ok((info.name.clone(), Some(info), Vec::new(), changes_log))
        }
        AlarmGroupOp::Edit => {
            if let Some(nn) = spec.new_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                validate::identifier(&format!("{field}.new_name"), nn)?;
            }
            let ag_changes = build_alarm_group_changes(spec, field)?;
            if !alarm_group_changes_has_edits(&ag_changes) {
                return Err(VijeoError::invalid(field, "no alarm group changes specified"));
            }
            let edited = tagdb::edit_alarm_group_cfb(cfb, k, name, &ag_changes)?;
            let info = map_alarm_group(edited);
            let changes_log = vec![format!("edited alarm group '{}' â†’ '{}'", name, info.name)];
            Ok((info.name.clone(), Some(info), Vec::new(), changes_log))
        }
        AlarmGroupOp::Delete => {
            let deleted = tagdb::delete_alarm_group_cfb(cfb, k, name, spec.force)?;
            let mut line = format!("deleted alarm group '{}'", deleted.name);
            if !deleted.unbound_variables.is_empty() {
                line += &format!(" (unbound {} variable(s))", deleted.unbound_variables.len());
            }
            Ok((deleted.name, None, deleted.unbound_variables, vec![line]))
        }
    }
}

pub(in crate::backend) fn map_language_infos(items: Vec<langdb::LanguageInfo>) -> Vec<LanguageInfo> {
    items
        .into_iter()
        .map(|l| LanguageInfo {
            index: l.index,
            language_id: l.language_id,
            number: l.number,
            locale: l.locale,
            name: l.name,
            description: l.description,
            default_font: l.default_font,
            entry_count: l.entry_count,
            is_initial: l.is_initial,
            is_active: l.is_active,
        })
        .collect()
}

fn languages_of(cfb: &mut Cfb, target: Option<&str>, include_translations: bool) -> VijeoResult<VdzLanguageListResult> {
    let names = swx::target_names(cfb).unwrap_or_default();
    let k = target_index(&names, target)?;
    let (_, lang_res) = langdb::load(cfb, k)
        .ok_or_else(|| VijeoError::Internal(format!("target \"{}\" has no LangManagerData stream", names[k])))?;
    let lang = lang_res.map_err(VijeoError::Internal)?;
    let info = lang.list_languages();
    let (translations, translations_total) = if include_translations {
        let rows: Vec<TranslationRow> = lang
            .export_translations()
            .into_iter()
            .map(|r| TranslationRow { string_id: r.string_id, texts: r.texts })
            .collect();
        let total = rows.len();
        (Some(rows), Some(total))
    } else {
        (None, None)
    };
    Ok(VdzLanguageListResult {
        target: names[k].clone(),
        languages: map_language_infos(info.languages),
        initial_language_index: info.initial_language_index,
        active_language_index: info.active_language_index,
        total_string_ids: info.total_string_ids,
        translations,
        translations_total,
        translations_truncated: include_translations.then_some(false),
    })
}

pub(in crate::backend) fn apply_language_edit_ops_on_cfb(
    cfb: &mut Cfb,
    k: usize,
    operations: &[LanguageEditOp],
    field_prefix: &str,
    dry_run: bool,
) -> VijeoResult<(Vec<String>, langdb::LanguageTableInfo)> {
    let (lang_path, lang_res) = langdb::load(cfb, k)
        .ok_or_else(|| VijeoError::Internal("target has no LangManagerData stream".into()))?;
    let mut lang = lang_res.map_err(VijeoError::Internal)?;
    let before = lang.b.clone();
    let mut changes = Vec::new();
    for (i, op) in operations.iter().enumerate() {
        let field = format!("{field_prefix}[{i}]");
        match op {
            LanguageEditOp::Add { name, copy_from, default_font } => {
                let added = lang
                    .add_language(name, copy_from.as_deref(), default_font.as_ref())
                    .map_err(|e| VijeoError::invalid(&field, e))?;
                changes.push(format!(
                    "added language \"{}\" (index={}, entries={})",
                    added.name, added.index, added.entry_count
                ));
            }
            LanguageEditOp::Remove { language } => {
                let summary = lang.remove_language(language).map_err(|e| VijeoError::invalid(&field, e))?;
                changes.push(summary);
            }
            LanguageEditOp::Rename { language, new_name, description } => {
                lang.rename_language(language, new_name, description.as_deref())
                    .map_err(|e| VijeoError::invalid(&field, e))?;
                changes.push(format!("renamed language \"{language}\" â†’ \"{new_name}\""));
            }
            LanguageEditOp::SetInitial { language } => {
                let name = lang.set_initial_language(language).map_err(|e| VijeoError::invalid(&field, e))?;
                changes.push(format!("set initial language â†’ \"{name}\""));
            }
            LanguageEditOp::SetActive { language } => {
                let name = lang.set_active_language(language).map_err(|e| VijeoError::invalid(&field, e))?;
                changes.push(format!("set active language â†’ \"{name}\""));
            }
            LanguageEditOp::SetDefaultFont { language, properties } => {
                let summary = lang
                    .set_language_default_font(language, properties)
                    .map_err(|e| VijeoError::invalid(&field, e))?;
                changes.push(format!("set default font of \"{language}\" â†’ {summary}"));
            }
            LanguageEditOp::ImportTranslations { rows } => {
                let import_rows: Vec<langdb::TranslationImportRow> = rows
                    .iter()
                    .map(|r| langdb::TranslationImportRow { string_id: r.string_id, texts: r.texts.clone() })
                    .collect();
                subsystems::resources::check_resource_translations(cfb, k, &lang, &import_rows)?;
                let stats = lang.import_translations(&import_rows).map_err(|e| VijeoError::invalid(&field, e))?;
                changes.push(format!(
                    "imported translations: {} updated, {} unchanged, {} missing id(s), {} sparse cell(s)",
                    stats.updated_entries,
                    stats.unchanged,
                    stats.skipped_missing_ids,
                    stats.skipped_missing_language_cells
                ));
            }
        }
    }
    let info = lang.list_languages();
    if !dry_run && lang.b != before {
        swx::write_stream(cfb, &lang_path, &lang.b)?;
    }
    Ok((changes, info))
}


pub(in crate::backend) fn actions_of(cfb: &mut Cfb, target: Option<&str>) -> VijeoResult<Vec<ActionInfo>> {
    let names = swx::target_names(cfb).unwrap_or_default();
    let wanted: Vec<usize> = match target {
        Some(t) => vec![target_index(&names, Some(t))?],
        None => (0..names.len()).collect(),
    };
    let mut out = Vec::new();
    for k in wanted {
        let streams: BTreeMap<String, Vec<u8>> = vdz::target_streams_matching(cfb, k, |p| p.ends_with("/ActionsManagerStream")).into_iter().collect();
        let acts = actions::global_actions(&streams, &names[k]).map_err(|e| VijeoError::Internal(format!("error reading actions for \"{}\": {e}", names[k])))?;
        out.extend(acts);
    }
    Ok(out)
}
