//! Offline operations on `.vdz` / `.SwxCF` (`ConfigOps` and shared CFB readers).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use vijeo_core::*;

use crate::{actions, diff, langdb, objects, panel_ops, render, screens, script, subsystems, swx, tagdb, usage, validate, validator, varcsv, vdz, vdz_validate, widgets};

use super::cache::unique_tmp_path;
use super::{check_vdz_input, same_path, select_target, Cfb, Vd63Backend};

impl ConfigOps for Vd63Backend {
    fn project_config(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<ProjectConfig> {
        self.require(Capability::ProjectConfig)?;
        let inst = self.get(p)?;
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        let mut targets = swx::read_targets(&mut cfb, None);
        for t in &mut targets {
            t.hmi_type = t.model.as_deref().map(|m| self.hmi_type(m, t.resolution.as_deref()));
        }
        let mut targets = select_target(targets, target)?;
        enrich_scan_groups(&mut cfb, &mut targets);
        Ok(ProjectConfig { source: inst.swx_path.clone(), unsaved_changes: false, targets })
    }

    fn file_config(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<ProjectConfig> {
        self.require(Capability::ProjectConfig)?;
        // Read-only and without Vijeo: any .vdz is allowed, even outside working directories.
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        let mut targets = swx::read_targets(&mut cfb, None);
        for t in &mut targets {
            t.hmi_type = t.model.as_deref().map(|m| self.hmi_type(m, t.resolution.as_deref()));
        }
        let mut targets = select_target(targets, target)?;
        enrich_scan_groups(&mut cfb, &mut targets);
        Ok(ProjectConfig { source: vdz.to_path_buf(), unsaved_changes: false, targets })
    }

    fn edit_file_config(
        &self,
        vdz: &Path,
        target: Option<&str>,
        changes: &TargetConfigChanges,
        save_as: Option<&Path>,
        overwrite: bool,
        dry_run: bool,
    ) -> VijeoResult<ConfigEditResult> {
        let ext = ExtendedTargetConfigChanges {
            download: changes.download.clone(),
            equipment: changes
                .equipment
                .iter()
                .map(|e| ExtendedEquipmentConfigChanges {
                    name: e.name.clone(),
                    driver: e.driver.clone(),
                    ip_address: e.ip_address.clone(),
                    port: e.port,
                    unit_id: e.unit_id,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        self.edit_file_config_extended(vdz, target, &ext, save_as, overwrite, dry_run)
    }

    fn edit_file_config_extended(
        &self,
        vdz: &Path,
        target: Option<&str>,
        changes: &ExtendedTargetConfigChanges,
        save_as: Option<&Path>,
        overwrite: bool,
        dry_run: bool,
    ) -> VijeoResult<ConfigEditResult> {
        self.require(Capability::ConfigEdit)?;
        check_vdz_input("path", vdz)?;
        if changes.download.is_none()
            && changes.eth2.is_none()
            && changes.props.is_none()
            && changes.extended.is_none()
            && changes.secondary.is_none()
            && changes.drivers.is_empty()
            && changes.equipment.is_empty()
        {
            return Err(VijeoError::invalid("download/equipment", "nothing to change"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(vdz, save_as, overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        let targets = swx::read_targets(&mut cfb, None);
        let t = match target {
            Some(n) => select_target(targets.clone(), Some(n))?.remove(0),
            None if targets.len() == 1 => targets[0].clone(),
            None => {
                let names: Vec<&str> = targets.iter().map(|t| t.name.as_str()).collect();
                return Err(VijeoError::invalid("target", format!("the project has {} targets ({}): specify which one", targets.len(), names.join(", "))));
            }
        };
        // Models with ETH2 (HMIG2U, HMIG3U, HMIG3X) are all in the catalog. One not listed (such as
        // HMISTO531_532 in the Machine Expert examples) is treated as single-Ethernet.
        let target_idx = targets.iter().position(|x| x.storage == t.storage).unwrap_or(0);
        let dual = t.model.as_deref().and_then(|m| self.catalog.get().ok()?.dual_ethernet(m)).unwrap_or(false);
        let (splash_name_override, data_ops) = collect_welcome_screen_data_ops(&t, changes)?;
        let mut swx_changes = swx_changes_from_extended(changes)?;
        if let Some(fname) = splash_name_override {
            let p = swx_changes.props.get_or_insert_with(Default::default);
            p.welcome_screen_file = Some(fname);
            if p.welcome_screen_enabled.is_none() {
                p.welcome_screen_enabled = Some(true);
            }
        }
        let mut edit = swx::edit_target_extended(&mut cfb, &t, &swx_changes, dual)?;
        if !edit.renamed_equipment.is_empty() {
            sync_equipment_renames_in_tagdb(&mut cfb, target_idx, &edit.expected.name, &edit.renamed_equipment, &mut notes)?;
        }
        if let Some(ch) = apply_initial_panel_id(&mut cfb, &t, changes)? {
            edit.changes.push(ch);
        }
        let ext_changes = apply_extended_target_settings(&mut cfb, &t, changes)?;
        let sec_changes = apply_secondary_target_settings(&mut cfb, &t, changes)?;
        if !ext_changes.is_empty() || !sec_changes.is_empty() {
            edit.changes.extend(ext_changes);
            edit.changes.extend(sec_changes);
            // Refresh expected target doc fields (extended, secondary, other_values, startup, etc.) so
            // round-trip verification matches the updated PrimaryTarget/Document exactly.
            if let Some(refreshed) = swx::read_targets(&mut cfb, None)
                .into_iter()
                .find(|x| x.storage == t.storage)
            {
                edit.expected.extended = refreshed.extended;
                edit.expected.secondary = refreshed.secondary;
                edit.expected.other_values = refreshed.other_values;
                edit.expected.startup = refreshed.startup;
                edit.expected.download = refreshed.download;
                edit.expected.description = refreshed.description;
                edit.expected.splash_file = refreshed.splash_file;
            }
        }
        if !data_ops.is_empty() {
            for op in &data_ops {
                if let vdz::DataFileOp::Put { zip_path, bytes } = op {
                    edit.changes.push(ConfigChange {
                        item: "startup".into(),
                        field: "welcome_screen_data_file".into(),
                        before: None,
                        after: format!("{zip_path} ({} bytes)", bytes.len()),
                    });
                }
            }
        }
        let with_hmi_type = |mut t: TargetConfig| {
            t.hmi_type = t.model.as_deref().map(|m| self.hmi_type(m, t.resolution.as_deref()));
            t
        };
        if edit.changes.is_empty() || dry_run {
            notes.push(if edit.changes.is_empty() { "already had those values: nothing was written".into() } else { "dry_run: nothing was written".into() });
            return Ok(ConfigEditResult { path: dest, written: false, changes: edit.changes, target: with_hmi_type(edit.expected), validation_diff: None, notes });
        }

        // Write next to the destination and only replace it if re-reading matches expectations.
        let tmp = unique_tmp_path(&dest);
        let written = (|| {
            vdz::replace_swx_and_data_files(vdz, &tmp, &swx::into_bytes(cfb)?, &data_ops)?;
            let after = swx::read_targets(&mut swx::open_vdz(&tmp)?, None);
            let mut want = targets.clone();
            if let Some(w) = want.iter_mut().find(|x| x.storage == t.storage) {
                *w = edit.expected.clone();
            }
            let json = |v: &[TargetConfig]| serde_json::to_value(v).unwrap_or_default();
            if json(&after) != json(&want) {
                return Err(VijeoError::Internal("re-reading the written file did not match expected configuration: destination was not replaced".into()));
            }
            std::fs::rename(&tmp, &dest).map_err(|e| VijeoError::io(&dest, e))
        })();
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        self.swx_cache.invalidate(&dest);
        notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
        Ok(ConfigEditResult { path: dest, written: true, changes: edit.changes, target: with_hmi_type(edit.expected), validation_diff: None, notes })
    }

    fn file_variables(&self, vdz: &Path, target: Option<&str>, elements: bool, system: bool) -> VijeoResult<Vec<VariableInfo>> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        variables_of(&mut self.swx_cache.open_vdz(vdz)?, target, elements, system)
    }

    fn project_variables(&self, p: ProjectId, target: Option<&str>, elements: bool, system: bool) -> VijeoResult<Vec<VariableInfo>> {
        self.project_variables_sync(p, target, elements, system, false)
    }

    fn project_variables_sync(&self, p: ProjectId, target: Option<&str>, elements: bool, system: bool, sync_from_ui: bool) -> VijeoResult<Vec<VariableInfo>> {
        self.require(Capability::OfflineVariables)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_variable_list", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        variables_of(&mut self.swx_cache.open_swx(&inst.swx_path)?, target, elements, system)
    }

    fn file_usage(&self, vdz: &Path, target: Option<&str>, system: bool) -> VijeoResult<VariableUsage> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        usage_of(&mut self.swx_cache.open_vdz(vdz)?, target, system)
    }

    fn project_usage(&self, p: ProjectId, target: Option<&str>, system: bool) -> VijeoResult<VariableUsage> {
        self.project_usage_sync(p, target, system, false)
    }

    fn project_usage_sync(&self, p: ProjectId, target: Option<&str>, system: bool, sync_from_ui: bool) -> VijeoResult<VariableUsage> {
        self.require(Capability::OfflineVariables)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_cross_references", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        usage_of(&mut self.swx_cache.open_swx(&inst.swx_path)?, target, system)
    }

    fn file_screens(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<Vec<ScreenInfo>> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        screens_of(&mut self.swx_cache.open_vdz(vdz)?, target)
    }

    fn project_screens(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<Vec<ScreenInfo>> {
        self.project_screens_sync(p, target, false)
    }

    fn project_screens_sync(&self, p: ProjectId, target: Option<&str>, sync_from_ui: bool) -> VijeoResult<Vec<ScreenInfo>> {
        self.require(Capability::OfflineVariables)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_panel_list", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        screens_of(&mut self.swx_cache.open_swx(&inst.swx_path)?, target)
    }

    fn edit_file_variables(&self, req: &VariablesEditRequest) -> VijeoResult<VariablesEditResult> {
        self.require(Capability::OfflineVariables)?;
        let vdz = req.path.as_path();
        check_vdz_input("path", vdz)?;
        if req.edits.is_empty() {
            return Err(VijeoError::invalid("edits", "nothing to change"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(vdz, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        let (target, changes, touched, expected) = apply_variables_on_cfb(&mut cfb, req.target.as_deref(), &req.edits, "edits", &mut notes, !req.dry_run)?;
        let pick = |all: &[VariableInfo]| -> Vec<VariableInfo> { all.iter().filter(|v| touched.iter().any(|t| t.eq_ignore_ascii_case(&v.name))).cloned().collect() };
        if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            return Ok(VariablesEditResult { path: dest, written: false, changes, variables: pick(&expected), validation_diff: None, notes });
        }
        // Write next to the destination and only replace it if re-reading matches the expected variables.
        let tmp = unique_tmp_path(&dest);
        let written = (|| {
            vdz::replace_swx(vdz, &tmp, &swx::into_bytes(cfb)?)?;
            let (again, _) = read_tagdb(&mut swx::open_vdz(&tmp)?, Some(&target))?;
            let json = |v: &[VariableInfo]| serde_json::to_value(v).unwrap_or_default();
            if json(&again.variables(&target, true, false)) != json(&expected) {
                return Err(VijeoError::Internal("re-reading the written file did not match expected variables: destination was not replaced".into()));
            }
            std::fs::rename(&tmp, &dest).map_err(|e| VijeoError::io(&dest, e))?;
            Ok(again)
        })();
        let again = match written {
            Ok(a) => a,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        };
        self.swx_cache.invalidate(&dest);
        notes.push("build it with project_build (path) to verify that Vijeo accepts it; project_show_in_vijeo opens it in Vijeo".into());
        Ok(VariablesEditResult { path: dest, written: true, changes, variables: pick(&again.variables(&target, true, false)), validation_diff: None, notes })
    }

    fn file_panel_objects(&self, vdz: &Path, target: Option<&str>, group: Option<&str>, panel: &str) -> VijeoResult<PanelObjectsResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        panel_objects_of(&mut cfb, target, group, panel)
    }

    fn project_panel_objects_sync(
        &self,
        p: ProjectId,
        target: Option<&str>,
        group: Option<&str>,
        panel: &str,
        sync_from_ui: bool,
    ) -> VijeoResult<PanelObjectsResult> {
        self.require(Capability::OfflineVariables)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_panel_objects", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        panel_objects_of(&mut cfb, target, group, panel)
    }

    fn file_actions(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<Vec<ActionInfo>> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        actions_of(&mut cfb, target)
    }

    fn project_actions_sync(&self, p: ProjectId, target: Option<&str>, sync_from_ui: bool) -> VijeoResult<Vec<ActionInfo>> {
        self.require(Capability::OfflineVariables)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_action_list", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        actions_of(&mut cfb, target)
    }

    fn file_panel_reports(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<Vec<PanelReport>> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        panel_reports_of(&mut cfb, target)
    }

    fn project_panel_reports_sync(&self, p: ProjectId, target: Option<&str>, sync_from_ui: bool) -> VijeoResult<Vec<PanelReport>> {
        self.require(Capability::OfflineVariables)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_panel_report", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        panel_reports_of(&mut cfb, target)
    }

    fn validate_vdz(&self, vdz: &Path, opts: &ValidateOptions) -> VijeoResult<ValidationReport> {
        self.require(Capability::OfflineVariables)?;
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
        self.require(Capability::OfflineVariables)?;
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
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        self.validate_cfb_offline(&mut cfb, target)
    }

    fn validate_diff(&self, before: &Path, after: &Path, target: Option<&str>) -> VijeoResult<serde_json::Value> {
        self.require(Capability::OfflineVariables)?;
        let b = self.validate_offline(before, target)?;
        let a = self.validate_offline(after, target)?;
        let d = validator::diff::diff_build_results(&b, &a);
        serde_json::to_value(d).map_err(|e| VijeoError::Internal(format!("serializing DiagnosticDiff: {e}")))
    }

    fn diagnose_offline(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<serde_json::Value> {
        self.require(Capability::OfflineVariables)?;
        let res = self.validate_offline(vdz, target)?;
        let rep = validator::autofix::diagnose_from_result(vdz, &res);
        serde_json::to_value(rep).map_err(|e| VijeoError::Internal(format!("serializing DiagnoseReport: {e}")))
    }

    fn audit_unused(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<serde_json::Value> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        let rep = validator::audit::audit_unused(vdz, target)?;
        serde_json::to_value(rep).map_err(|e| VijeoError::Internal(format!("serializing UnusedAuditReport: {e}")))
    }

    fn check_target_migration(&self, vdz: &Path, target: &str, new_model: &str) -> VijeoResult<serde_json::Value> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        let ti = self.inst.frame_dir.join("TargetInfo");
        let models_dir = ti.is_dir().then_some(ti.as_path());
        let rep = validator::audit::check_target_migration(vdz, target, new_model, models_dir)?;
        serde_json::to_value(rep).map_err(|e| VijeoError::Internal(format!("serializing TargetMigrationReport: {e}")))
    }

    fn check_variable_type_impact(&self, vdz: &Path, variable: &str, new_type: &str, target: Option<&str>) -> VijeoResult<serde_json::Value> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        let rep = validator::audit::check_variable_type_impact(vdz, variable, new_type, target)?;
        serde_json::to_value(rep).map_err(|e| VijeoError::Internal(format!("serializing VariableTypeImpactReport: {e}")))
    }

    fn preview_variable_rename(&self, vdz: &Path, old_name: &str, new_name: &str) -> VijeoResult<serde_json::Value> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", vdz)?;
        let rep = validator::autofix::preview_variable_rename(vdz, old_name, new_name)?;
        serde_json::to_value(rep).map_err(|e| VijeoError::Internal(format!("serializing RenameImpactReport: {e}")))
    }

    fn vdz_panel_create(&self, req: &VdzPanelCreateRequest) -> VijeoResult<VdzPanelCreateResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let created = match req.kind {
            PanelKind::Base => screens::create_panel(&mut cfb, k, &req.name, req.folder.as_deref())
                .map_err(|e| VijeoError::invalid("name", e))?,
            PanelKind::Master => screens::create_master_panel(&mut cfb, k, &req.name, req.folder.as_deref())
                .map_err(|e| VijeoError::invalid("name", e))?,
            PanelKind::Popup => {
                if req.folder.as_deref().is_some_and(|f| !f.trim().is_empty()) {
                    return Err(VijeoError::invalid(
                        "folder",
                        "folder is only supported when creating base or master panels (not popup windows)",
                    ));
                }
                screens::create_popup_window(&mut cfb, k, &req.name)
                    .map_err(|e| VijeoError::invalid("name", e))?
            }
        };
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        let panel_path = if created.group == screens::BASE {
            format!("BP:\\{}", created.path)
        } else {
            created.path
        };
        Ok(VdzPanelCreateResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: created.group,
            panel_path,
            name: created.name,
            id: created.id,
            notes,
        })
    }

    fn vdz_panel_clone(&self, req: &VdzPanelCloneRequest) -> VijeoResult<VdzPanelCreateResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let created = clone_panel_dispatch(
            &mut cfb,
            k,
            req.group.as_deref(),
            &req.source_panel,
            &req.new_name,
            req.dest_folder.as_deref(),
            req.empty,
            req.panel_id,
            req.master_panel_id,
        )
        .map_err(|e| VijeoError::invalid("source_panel", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        let panel_path = if created.group == screens::BASE {
            format!("BP:\\{}", created.path)
        } else {
            created.path
        };
        Ok(VdzPanelCreateResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: created.group,
            panel_path,
            name: created.name,
            id: created.id,
            notes,
        })
    }

    fn vdz_panel_rename(&self, req: &VdzPanelRenameRequest) -> VijeoResult<VdzPanelRenameResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let popup_window = req.kind == Some(PanelKind::Popup) && !req.panel.contains('\\') && !req.panel.contains('/');
        let renamed = screens::rename_panel_with_kind(&mut cfb, k, req.group.as_deref(), popup_window, &req.panel, &req.new_name)
            .map_err(|e| VijeoError::invalid("panel", e))?;
        if renamed.group == screens::POPUP && !renamed.path.contains('\\') && !renamed.old_path.is_empty() {
            let script_hits = screens::popup_window_script_references(&mut cfb, k, &renamed.old_path);
            if !script_hits.is_empty() {
                notes.push(format!(
                    "warning: script(s) still reference old popup window «{}» (LPopupWindow, not rewritten): {}",
                    renamed.old_path,
                    script_hits.join("; ")
                ));
            }
        }
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("PanelID/WindowID does not change: actions that open the panel remain valid".into());
            true
        };
        Ok(VdzPanelRenameResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: renamed.group,
            old_path: renamed.old_path,
            panel_path: renamed.path,
            name: renamed.name,
            id: renamed.id,
            notes,
        })
    }

    fn vdz_panel_delete(&self, req: &VdzPanelDeleteRequest) -> VijeoResult<VdzPanelDeleteResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let deleted = screens::delete_panel(&mut cfb, k, req.group.as_deref(), &req.panel, req.force).map_err(|e| VijeoError::invalid("panel", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            if !deleted.dangling_references.is_empty() {
                notes.push("dangling references remain (dangling_references): project_build will report error 2010 for each".into());
            }
            true
        };
        Ok(VdzPanelDeleteResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: deleted.group,
            panel_path: deleted.path,
            name: deleted.name,
            id: deleted.id,
            dangling_references: deleted.dangling_references,
            notes,
        })
    }

    fn vdz_panel_folder_create(&self, req: &VdzPanelFolderCreateRequest) -> VijeoResult<VdzPanelFolderResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let created = screens::create_folder(&mut cfb, k, &req.folder).map_err(|e| VijeoError::invalid("folder", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            true
        };
        Ok(VdzPanelFolderResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: Some(screens::BASE.to_owned()),
            old_folder: None,
            folder: created.path,
            name: created.name,
            notes,
        })
    }

    fn vdz_panel_folder_rename(&self, req: &VdzPanelFolderRenameRequest) -> VijeoResult<VdzPanelFolderResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let renamed = screens::rename_folder(&mut cfb, k, req.group.as_deref(), &req.folder, &req.new_name)
            .map_err(|e| VijeoError::invalid("folder", e))?;
        let group = match req.group.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_lowercase).as_deref() {
            Some(g) if g.starts_with("master") => screens::MASTER,
            Some(g) if g.starts_with("popup") => screens::POPUP,
            _ => screens::BASE,
        };
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            true
        };
        Ok(VdzPanelFolderResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: Some(group.to_owned()),
            old_folder: Some(req.folder.trim().replace('/', "\\")),
            folder: renamed.path,
            name: renamed.name,
            notes,
        })
    }

    fn vdz_variables_import(&self, req: &VdzVariablesImportRequest) -> VijeoResult<VdzVariablesImportResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let sources = usize::from(req.csv.is_some()) + usize::from(req.csv_text.is_some()) + usize::from(req.variables.is_some());
        if sources != 1 {
            return Err(VijeoError::invalid("csv", "specify exactly one of: csv, csv_text, or variables"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        report_progress(1, 3, "Reading variable database...");
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let (mut db, target) = read_tagdb(&mut cfb, req.target.as_deref())?;
        let lang_loaded = langdb::load(&mut cfb, db.active);
        let (lang_path, mut lang) = match lang_loaded {
            Some((p, Ok(t))) => (Some(p), Some(t)),
            _ => (None, None),
        };
        let lang_before = lang.as_ref().map(|t| t.b.clone());
        let opts = tagdb::CsvImportOptions { replace_existing: req.replace_existing, dry_run: req.dry_run };
        report_progress(2, 3, "Importing variables into TagDatabase...");
        let report = if let Some(csv_path) = &req.csv {
            if !csv_path.is_absolute() || !csv_path.is_file() {
                return Err(VijeoError::invalid("csv", format!("{} is not an absolute path to an existing file", csv_path.display())));
            }
            let bytes = std::fs::read(csv_path).map_err(|e| VijeoError::io(csv_path, e))?;
            db.import_csv_bytes(&bytes, lang.as_mut(), &opts).map_err(|e| VijeoError::invalid("csv", e))?
        } else if let Some(text) = &req.csv_text {
            db.import_csv(text, lang.as_mut(), &opts).map_err(|e| VijeoError::invalid("csv_text", e))?
        } else {
            let vars = req.variables.as_deref().unwrap_or(&[]);
            let language = req
                .language
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| lang.as_ref().and_then(|t| t.language_names().first().map(|s| (*s).to_owned())))
                .unwrap_or_else(|| "Language1".into());
            let v = self.inst.product_version;
            let built = varcsv::build(vars, &language, &format!("{}.{}.{}", v.major, v.minor, v.patch))?;
            db.import_csv(&built.text, lang.as_mut(), &opts).map_err(|e| VijeoError::invalid("variables", e))?
        };
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            let (tagdb_bytes, ns_bytes) = db.into_streams();
            swx::write_stream(&mut cfb, "/Services/TagDatabase", &tagdb_bytes)?;
            swx::write_stream(&mut cfb, "/Services/NameServer", &ns_bytes)?;
            if let (Some(p), Some(t)) = (&lang_path, &lang) {
                if Some(&t.b) != lang_before.as_ref() {
                    swx::write_stream(&mut cfb, p, &t.b)?;
                }
            }
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        report_progress(3, 3, "Import complete");
        Ok(VdzVariablesImportResult {
            path: dest,
            written,
            target,
            added: report.added,
            updated: report.updated,
            skipped: report.skipped,
            folders_created: report.folders_created,
            warnings: report.warnings,
            notes,
        })
    }

    fn vdz_panel_edit(&self, req: &VdzPanelEditRequest) -> VijeoResult<VdzPanelEditResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        if req.operations.is_empty() {
            return Err(VijeoError::invalid("operations", "no operations specified"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let res = panel_ops::edit_panel_offline_with_frame(
            &mut cfb,
            k,
            req.group.as_deref(),
            &req.panel,
            &req.operations,
            Some(&self.inst.frame_dir),
            req.dry_run,
        )
        .map_err(|e| VijeoError::invalid("operations", e))?;
        let written = if req.dry_run || !res.applied {
            if req.dry_run {
                notes.push("dry_run: nothing was written".into());
            }
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        notes.extend(res.notes);
        let panel_path = if res.screen.group == screens::BASE {
            format!("BP:\\{}", res.screen.path())
        } else {
            res.screen.path()
        };
        let objects = if req.return_objects { res.objects } else { Vec::new() };
        Ok(VdzPanelEditResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: res.screen.group.to_owned(),
            panel: panel_path,
            applied: res.applied,
            changes: res.changes,
            objects,
            warnings: res.warnings,
            notes,
        })
    }

    fn vdz_panel_insert(&self, req: &VdzPanelInsertRequest) -> VijeoResult<VdzPanelInsertResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        if req.items.is_empty() {
            return Err(VijeoError::invalid("items", "nothing to insert"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let res = insert_panel_items_offline(
            &mut cfb,
            k,
            req.group.as_deref(),
            &req.panel,
            &req.items,
            Some(&self.inst.frame_dir),
            req.dry_run,
        )?;
        let written = if req.dry_run || !res.applied {
            if req.dry_run {
                notes.push("dry_run: nothing was written".into());
            }
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        notes.extend(res.notes);
        let panel_path = if res.screen.group == screens::BASE {
            format!("BP:\\{}", res.screen.path())
        } else {
            res.screen.path()
        };
        let objects = if req.return_objects { res.objects } else { Vec::new() };
        Ok(VdzPanelInsertResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: res.screen.group.to_owned(),
            panel: panel_path,
            applied: res.applied,
            changes: res.changes,
            objects,
            warnings: res.warnings,
            notes,
        })
    }

    fn vdz_equipment_add(&self, req: &VdzEquipmentAddRequest) -> VijeoResult<VdzEquipmentAddResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let targets = swx::read_targets(&mut cfb, None);
        let t = select_single_target(targets, req.target.as_deref())?;
        let added = apply_equipment_add_on_cfb(
            &mut cfb,
            &t,
            &req.driver,
            &req.name,
            req.clone_from.as_deref(),
            req.protocol_id.as_deref(),
            &req.config_overrides,
            req.ip_address.as_deref(),
            req.port,
            req.unit_id,
            req.scan_group_name.as_deref(),
            req.scan_mode,
            req.scan_interval.as_deref(),
            req.scan_rate_ms,
        )?;
        if let Some(tpl) = &added.cloned_from {
            let addr_note = added
                .equipment
                .address
                .as_deref()
                .map(|a| format!(" (address={a})"))
                .unwrap_or_default();
            notes.push(format!("cloned ProtocolConfig from '{tpl}'{addr_note}"));
        }
        notes.extend(added.warnings);
        let scan_group = map_scan_group(added.scan_group);
        let mut equipment = added.equipment;
        equipment.scan_group_details = vec![scan_group.clone()];
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        Ok(VdzEquipmentAddResult {
            path: dest,
            written,
            target: t.name,
            driver: added.driver,
            driver_storage: added.driver_storage,
            equipment,
            scan_group,
            ns_equipment_id: added.ns_equipment_id,
            ns_scan_group_id: added.ns_scan_group_id,
            notes,
        })
    }

    fn vdz_equipment_remove(&self, req: &VdzEquipmentRemoveRequest) -> VijeoResult<VdzEquipmentRemoveResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let targets = swx::read_targets(&mut cfb, None);
        let t = select_single_target(targets, req.target.as_deref())?;
        let removed = swx::remove_equipment_offline(&mut cfb, &t.storage, &req.driver, &req.equipment)?;
        sync_equipment_remove_in_tagdb(
            &mut cfb,
            &t.name,
            &removed.equipment,
            &removed.removed_scan_groups,
            &removed.removed_scan_group_ns_ids,
        )?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        Ok(VdzEquipmentRemoveResult {
            path: dest,
            written,
            target: t.name,
            driver: removed.driver,
            equipment: removed.equipment,
            storage: removed.storage,
            removed_scan_groups: removed.removed_scan_groups,
            notes,
        })
    }

    fn vdz_scangroup_edit(&self, req: &VdzScanGroupEditRequest) -> VijeoResult<VdzScanGroupEditResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let targets = swx::read_targets(&mut cfb, None);
        let t = select_single_target(targets, req.target.as_deref())?;

        let (drv_name, eq_name, scan_group, changes) = apply_scangroup_edit_on_cfb(
            &mut cfb,
            &t,
            req.op,
            req.driver.as_deref(),
            req.equipment.as_deref(),
            req.scan_group.as_deref(),
            req.name.as_deref(),
            req.clone_from.as_deref(),
            req.new_name.as_deref(),
            req.scan_mode,
            req.scan_interval.as_deref(),
            req.scan_rate_ms,
            req.force,
            &mut notes,
        )?;

        let written = if changes.is_empty() {
            notes.push("already had those values: nothing was written".into());
            false
        } else if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        Ok(VdzScanGroupEditResult {
            path: dest,
            written,
            target: t.name,
            driver: drv_name,
            equipment: eq_name,
            scan_group,
            changes,
            notes,
        })
    }

    fn render_file_panel(&self, vdz: &Path, opts: &PanelRenderOptions) -> VijeoResult<VdzPanelRenderResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_or_swx_input("path", vdz)?;
        let mut cfb = self.open_vdz_or_swx(vdz)?;
        self.render_cfb_panel(&mut cfb, opts)
    }

    fn render_project_panel(&self, p: ProjectId, opts: &PanelRenderOptions, sync_from_ui: bool) -> VijeoResult<VdzPanelRenderResult> {
        self.require(Capability::OfflineVariables)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_panel_render", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        self.render_cfb_panel(&mut cfb, opts)
    }

    fn diff_vdz(&self, path_a: &Path, path_b: &Path, opts: &VdzDiffOptions) -> VijeoResult<VdzDiffResult> {
        self.require(Capability::OfflineVariables)?;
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
        self.require(Capability::OfflineVariables)?;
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
        self.require(Capability::OfflineVariables)?;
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

    fn vdz_action_edit(&self, req: &VdzActionEditRequest) -> VijeoResult<VdzActionEditResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        if req.operations.is_empty() {
            return Err(VijeoError::invalid("operations", "no operations specified"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let ops: Vec<actions::ActionEditOp> = req.operations.iter().map(map_action_edit_op).collect();
        let outcome = actions::edit_actions_offline(&mut cfb, k, &ops, Some(&self.inst.frame_dir), req.dry_run)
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
        self.require(Capability::OfflineVariables)?;
        check_vdz_or_swx_input("path", vdz)?;
        let mut cfb = self.open_vdz_or_swx(vdz)?;
        subsystems_of(&mut cfb, target, section)
    }

    fn project_subsystems(&self, p: ProjectId, target: Option<&str>, section: SubsystemSection, sync_from_ui: bool) -> VijeoResult<VdzSubsystemsResult> {
        self.require(Capability::OfflineVariables)?;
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
        self.require(Capability::OfflineVariables)?;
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
        self.require(Capability::OfflineVariables)?;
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
        self.require(Capability::OfflineVariables)?;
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

    fn vdz_batch(&self, req: &VdzBatchRequest) -> VijeoResult<VdzBatchResult> {
        self.run_vdz_batch(req)
    }

    fn overview_file(&self, path: &Path, target: Option<&str>) -> VijeoResult<VdzOverviewResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_or_swx_input("path", path)?;
        let mut cfb = self.open_vdz_or_swx(path)?;
        self.overview_cfb(&mut cfb, path.to_path_buf(), target)
    }

    fn overview_project(&self, id: ProjectId, target: Option<&str>, sync_from_ui: bool) -> VijeoResult<VdzOverviewResult> {
        self.require(Capability::OfflineVariables)?;
        let inst = self.get(id)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_overview", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        self.overview_cfb(&mut cfb, inst.swx_path.clone(), target)
    }

    fn vdz_popup_window_edit(&self, req: &VdzPopupWindowEditRequest) -> VijeoResult<VdzPopupWindowEditResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, _notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let mode = match &req.mode {
            Some(m) => Some(screens::PageListProps::parse_mode(m).map_err(|e| VijeoError::invalid("mode", e))?),
            None => None,
        };
        let window_style = match &req.window_style {
            Some(s) => Some(screens::PageListProps::parse_style(s).map_err(|e| VijeoError::invalid("window_style", e))?),
            None => None,
        };
        let changes_spec = screens::PopupWindowEditChanges {
            width: req.width,
            height: req.height,
            top: req.top,
            left: req.left,
            mode,
            always_on_top: req.always_on_top,
            window_style,
            lock_out_base_panel: req.lock_out_base_panel,
            description: req.description.clone(),
        };
        let edited = screens::edit_popup_window(&mut cfb, k, &req.window, &changes_spec, req.dry_run)
            .map_err(|e| VijeoError::invalid("window", e))?;
        let written = if req.dry_run || edited.changes.is_empty() {
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            true
        };
        Ok(VdzPopupWindowEditResult {
            path: dest,
            written,
            target: names[k].clone(),
            window_name: edited.window.name,
            window_id: edited.window.window_id,
            width: edited.window.width,
            height: edited.window.height,
            top: edited.window.top,
            left: edited.window.left,
            mode: screens::PageListProps::mode_name(edited.window.mode).to_owned(),
            always_on_top: edited.window.always_on_top,
            window_style: screens::PageListProps::style_name(edited.window.window_style).to_owned(),
            lock_out_base_panel: edited.window.lock_out_base_panel,
            description: edited.window.description,
            changes: edited.changes,
        })
    }

    fn target_migrate(&self, req: &TargetMigrateRequest) -> VijeoResult<TargetMigrateResult> {
        self.require(Capability::ConfigEdit)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let target_name = names[k].clone();
        let outcome = self.apply_target_migrate_on_cfb(
            &mut cfb,
            k,
            &req.model,
            req.display.as_deref(),
            req.family.as_deref(),
            req.resolution.as_deref(),
        )?;

        // Best-effort preflight impact summary (capabilities + diagnostic diff).
        let (capability_changes, new_diagnostics, resolved_diagnostics) =
            match validator::audit::check_target_migration(&req.path, &target_name, &outcome.after_model, None) {
                Ok(rep) => (rep.capability_changes, rep.new_diagnostics, rep.resolved_diagnostics),
                Err(_) => (Vec::new(), Vec::new(), Vec::new()),
            };

        let written = if req.dry_run || outcome.changes.is_empty() {
            notes.push(if outcome.changes.is_empty() {
                "target already matches the requested model and resolution: nothing was written".into()
            } else {
                "dry_run: nothing was written".into()
            });
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts the migrated target".into());
            true
        };
        Ok(TargetMigrateResult {
            path: dest,
            written,
            target: target_name,
            before_family: outcome.before_family,
            after_family: outcome.after_family,
            before_model: outcome.before_model,
            after_model: outcome.after_model,
            after_hmi_type: outcome.after_hmi_type,
            before_resolution: outcome.before_resolution,
            after_resolution: outcome.after_resolution,
            changes: outcome.changes,
            capability_changes,
            new_diagnostics,
            resolved_diagnostics,
            notes,
        })
    }

    fn vdz_panel_props_edit(&self, req: &VdzPanelPropsEditRequest) -> VijeoResult<VdzPanelPropsEditResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let is_read_only = req.back_color.is_none()
            && req.description.is_none()
            && req.security_group.is_none()
            && req.publish_to_webgate.is_none()
            && req.publish_to.is_none()
            && req.panel_id.is_none();
        let (dest, mut notes) = if is_read_only {
            (req.path.clone(), Vec::new())
        } else {
            self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?
        };
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        if is_read_only {
            let info = screens::read_panel_props(&mut cfb, k, req.group.as_deref(), &req.panel)
                .map_err(|e| VijeoError::invalid("panel", e))?;
            let panel_path = if info.group == screens::BASE {
                format!("BP:\\{}", info.path)
            } else {
                info.path
            };
            return Ok(VdzPanelPropsEditResult {
                path: dest,
                written: false,
                target: names[k].clone(),
                group: info.group,
                panel_path,
                name: info.name,
                panel_id: info.panel_id,
                back_color: info.back_color,
                description: info.description,
                security_group: info.security_group,
                publish_to: screens::publish_to_name(info.publish_to).to_owned(),
                publish_to_webgate: info.publish_to_webgate,
                master_panel_id: info.master_panel_id,
                changes: Vec::new(),
                notes,
            });
        }
        let changes_spec = build_panel_props_edit_changes(
            req.back_color.as_deref(),
            req.description.as_deref(),
            req.security_group.as_deref(),
            req.publish_to_webgate,
            req.publish_to.as_deref(),
            req.panel_id,
        )?;
        let edited = screens::edit_panel_props(&mut cfb, k, req.group.as_deref(), &req.panel, &changes_spec, req.dry_run)
            .map_err(|e| VijeoError::invalid("panel", e))?;
        let written = if req.dry_run || edited.changes.is_empty() {
            if req.dry_run {
                notes.push("dry_run: nothing was written".into());
            } else {
                notes.push("already had those values: nothing was written".into());
            }
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        let info = edited.panel;
        let panel_path = if info.group == screens::BASE {
            format!("BP:\\{}", info.path)
        } else {
            info.path
        };
        Ok(VdzPanelPropsEditResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: info.group,
            panel_path,
            name: info.name,
            panel_id: info.panel_id,
            back_color: info.back_color,
            description: info.description,
            security_group: info.security_group,
            publish_to: screens::publish_to_name(info.publish_to).to_owned(),
            publish_to_webgate: info.publish_to_webgate,
            master_panel_id: info.master_panel_id,
            changes: edited.changes,
            notes,
        })
    }

    fn vdz_panel_move(&self, req: &VdzPanelMoveRequest) -> VijeoResult<VdzPanelMoveResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let dest_folder = req.dest_folder.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let moved = screens::move_panel(&mut cfb, k, req.group.as_deref(), &req.panel, dest_folder)
            .map_err(|e| VijeoError::invalid("panel", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("PanelID does not change: actions that open the panel remain valid".into());
            true
        };
        let panel_path = if moved.group == screens::BASE {
            format!("BP:\\{}", moved.path)
        } else {
            moved.path
        };
        let old_path = if moved.group == screens::BASE {
            format!("BP:\\{}", moved.old_path)
        } else {
            moved.old_path
        };
        Ok(VdzPanelMoveResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: moved.group,
            old_path,
            panel_path,
            name: moved.name,
            id: moved.id,
            notes,
        })
    }

    fn vdz_panel_folder_delete(&self, req: &VdzPanelFolderDeleteRequest) -> VijeoResult<VdzPanelFolderDeleteResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let deleted = screens::delete_panel_folder(&mut cfb, k, req.group.as_deref(), &req.folder, req.recursive, req.force)
            .map_err(|e| VijeoError::invalid("folder", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            if !deleted.dangling_references.is_empty() {
                notes.push("dangling references remain (dangling_references): project_build will report error 2010 for each".into());
            }
            true
        };
        Ok(VdzPanelFolderDeleteResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: deleted.group,
            folder: deleted.path,
            name: deleted.name,
            deleted_panels: deleted.deleted_panels,
            deleted_subfolders: deleted.deleted_subfolders,
            dangling_references: deleted.dangling_references,
            notes,
        })
    }

    fn vdz_panel_import(&self, req: &VdzPanelImportRequest) -> VijeoResult<VdzPanelImportResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        check_vdz_or_swx_input("from_vdz", &req.from_vdz)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let src_k = resolve_src_vdz_target_index(&req.from_vdz, req.from_target.as_deref(), "from_target")?;
        let replacements: Vec<(String, String)> = req.replace.iter().map(|r| (r.old.clone(), r.new.clone())).collect();
        let opts = panel_ops::CrossVdzPanelImportOptions {
            src_vdz_path: &req.from_vdz,
            src_target_index: src_k,
            src_group: req.from_group.as_deref(),
            src_panel: &req.from_panel,
            dst_name: req.name.as_deref(),
            dst_folder: req.folder.as_deref(),
            replacements: &replacements,
            dry_run: req.dry_run,
        };
        let res = panel_ops::import_panel_from_vdz(&mut cfb, k, &opts)
            .map_err(|e| VijeoError::invalid("from_panel", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        notes.extend(res.insert.notes);
        let panel_path = if res.created.group == screens::BASE {
            format!("BP:\\{}", res.created.path)
        } else {
            res.created.path
        };
        Ok(VdzPanelImportResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: res.created.group,
            panel_path,
            name: res.created.name,
            id: res.created.id,
            objects_imported: res.insert.objects.len(),
            changes: res.insert.changes,
            warnings: res.insert.warnings,
            notes,
        })
    }

    fn file_languages(&self, vdz: &Path, target: Option<&str>, include_translations: bool) -> VijeoResult<VdzLanguageListResult> {
        self.require(Capability::OfflineVariables)?;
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
        self.require(Capability::OfflineVariables)?;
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
        self.require(Capability::OfflineVariables)?;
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
        self.require(Capability::OfflineVariables)?;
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

    fn vdz_driver_edit(&self, req: &VdzDriverEditRequest) -> VijeoResult<VdzDriverEditResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let targets = swx::read_targets(&mut cfb, None);
        let t = select_single_target(targets, req.target.as_deref())?;
        let outcome = apply_driver_edit_on_cfb(
            &mut cfb,
            &t,
            req.op,
            req.driver.as_deref(),
            req.family.as_deref(),
            req.force,
            req.from_vdz.as_deref(),
            req.source_target.as_deref(),
            req.source_driver.as_deref(),
            req.new_name.as_deref(),
            req.include_equipments,
            req.equipment_name_prefix.as_deref(),
            &req.driver_config_overrides,
        )?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        Ok(VdzDriverEditResult {
            path: dest,
            written,
            target: t.name,
            op: req.op,
            driver: outcome.driver,
            manufacturer: outcome.manufacturer,
            driver_id: outcome.driver_id,
            storage: outcome.storage,
            equipments: outcome.equipments,
            scan_groups: outcome.scan_groups,
            notes,
        })
    }

    fn vdz_plc_dialog_table(&self, req: &VdzPlcDialogTableRequest) -> VijeoResult<VdzPlcDialogTableResult> {
        self.require(Capability::OfflineVariables)?;
        let effective_op = resolve_plc_dialog_table_op(
            req.op,
            req.equipment.as_deref(),
            req.enabled.is_some()
                || req.start_address.is_some()
                || req.read_address.is_some()
                || req.cycle_time_ms.is_some()
                || req.alarm_group_name.is_some()
                || req.alarm_group_id.is_some()
                || req.plc_time_format.is_some()
                || req.hmi_time_format.is_some()
                || req.functions.is_some()
                || !req.add_functions.is_empty()
                || !req.remove_functions.is_empty()
                || req.alarm_table_size.is_some()
                || req.free_format_print_table_size.is_some(),
        );
        let (dest, mut notes, mut cfb) = if effective_op == PlcDialogTableOp::Edit {
            check_vdz_input("path", &req.path)?;
            let (d, n) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
            let c = self.swx_cache.open_vdz(&req.path)?;
            (d, n, c)
        } else {
            check_vdz_or_swx_input("path", &req.path)?;
            let c = self.open_vdz_or_swx(&req.path)?;
            (req.path.clone(), Vec::new(), c)
        };
        let targets = swx::read_targets(&mut cfb, None);
        let t = select_single_target(targets, req.target.as_deref())?;
        let (tables, table, changes) = apply_plc_dialog_table_on_cfb(
            &mut cfb,
            &t,
            effective_op,
            req.driver.as_deref(),
            req.equipment.as_deref(),
            req.enabled,
            req.start_address.as_deref(),
            req.read_address.as_deref(),
            req.cycle_time_ms,
            req.alarm_group_name.as_deref(),
            req.alarm_group_id,
            req.plc_time_format.as_deref(),
            req.hmi_time_format.as_deref(),
            req.functions.as_deref(),
            &req.add_functions,
            &req.remove_functions,
            req.alarm_table_size,
            req.free_format_print_table_size,
        )?;
        let written = if effective_op != PlcDialogTableOp::Edit {
            false
        } else if changes.is_empty() {
            notes.push("already had those values: nothing was written".into());
            false
        } else if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        Ok(VdzPlcDialogTableResult {
            path: dest,
            written,
            target: t.name,
            op: effective_op,
            tables,
            table,
            changes,
            notes,
        })
    }

    fn vdz_variable_export_csv(&self, req: &VdzVariableExportCsvRequest) -> VijeoResult<VdzVariableExportCsvResult> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_or_swx_input("path", &req.path)?;
        let save_dest = match &req.save_to {
            Some(p) => Some(self.validate_safe_output_path("save_to", p, Some("csv"), req.overwrite)?),
            None => None,
        };
        let bytes = std::fs::read(&req.path).map_err(|e| VijeoError::io(&req.path, e))?;
        let filter = varcsv::CsvExportFilter {
            target: req.target.clone(),
            folder: req.folder.clone(),
            source: req.source.clone(),
            equipment: req.equipment.clone(),
            prefix: req.prefix.clone(),
            language: req.language.clone(),
            include_system: req.include_system,
            include_indirect: req.include_indirect,
            vijeo_version: req.vijeo_version.clone(),
        };
        let exported = varcsv::export_variables_csv(&bytes, &filter)?;
        if let Some(dest) = &save_dest {
            Self::write_atomic_bytes(dest, exported.csv_text.as_bytes())?;
        }
        Ok(VdzVariableExportCsvResult {
            csv_text: exported.csv_text,
            variable_count: exported.variable_count,
            target: exported.target,
            language: exported.language,
            folders: exported.folders,
            skipped: exported.skipped,
            saved_path: save_dest,
        })
    }

    fn vdz_target_lifecycle(&self, req: &VdzTargetLifecycleRequest) -> VijeoResult<VdzTargetLifecycleResult> {
        self.require(Capability::OfflineVariables)?;
        match req.spec.op {
            TargetLifecycleOp::List => {
                check_vdz_or_swx_input("path", &req.path)?;
                let details = if req.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("swxcf")) {
                    let mut cfb = self.swx_cache.open_swx(&req.path)?;
                    swx::list_targets_detailed_from_cfb(&mut cfb)?
                } else {
                    let bytes = std::fs::read(&req.path).map_err(|e| VijeoError::io(&req.path, e))?;
                    swx::list_targets_detailed(&bytes)?
                };
                Ok(VdzTargetLifecycleResult {
                    path: req.path.clone(),
                    written: false,
                    op: TargetLifecycleOp::List,
                    targets: details.into_iter().map(map_target_detail).collect(),
                    cloned: None,
                    deleted: None,
                    notes: Vec::new(),
                })
            }
            TargetLifecycleOp::Clone => {
                check_vdz_input("path", &req.path)?;
                let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
                let bytes = std::fs::read(&req.path).map_err(|e| VijeoError::io(&req.path, e))?;
                let src_target = resolve_clone_source_target(&bytes, req.spec.target.as_deref())?;
                let new_name = req
                    .spec
                    .new_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| VijeoError::invalid("new_name", "`new_name` is required for target clone"))?;
                let model_spec = self.resolve_clone_model_spec(&req.spec)?;
                let (new_vdz, outcome) = swx::clone_target(&bytes, &src_target, new_name, model_spec.as_ref())?;
                let written = if req.dry_run {
                    notes.push("dry_run: nothing was written".into());
                    false
                } else {
                    self.write_verified_vdz_bytes(&dest, &new_vdz)?;
                    notes.push("build it with project_build (path) to verify that Vijeo accepts the cloned target".into());
                    true
                };
                Ok(VdzTargetLifecycleResult {
                    path: dest,
                    written,
                    op: TargetLifecycleOp::Clone,
                    targets: Vec::new(),
                    cloned: Some(map_clone_target_outcome(outcome)),
                    deleted: None,
                    notes,
                })
            }
            TargetLifecycleOp::Delete => {
                check_vdz_input("path", &req.path)?;
                let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
                let target_name = req
                    .spec
                    .target
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| VijeoError::invalid("target", "`target` is required for target delete"))?;
                let bytes = std::fs::read(&req.path).map_err(|e| VijeoError::io(&req.path, e))?;
                let (new_vdz, outcome) = swx::delete_target(&bytes, target_name)?;
                let written = if req.dry_run {
                    notes.push("dry_run: nothing was written".into());
                    false
                } else {
                    self.write_verified_vdz_bytes(&dest, &new_vdz)?;
                    notes.push("build it with project_build (path) to verify that Vijeo accepts the updated project".into());
                    true
                };
                Ok(VdzTargetLifecycleResult {
                    path: dest,
                    written,
                    op: TargetLifecycleOp::Delete,
                    targets: Vec::new(),
                    cloned: None,
                    deleted: Some(map_delete_target_outcome(outcome)),
                    notes,
                })
            }
        }
    }
}

pub(super) fn apply_security_user_edit_op(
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

pub(super) struct TargetMigrateOutcome {
    pub before_family: Option<String>,
    pub after_family: String,
    pub before_model: Option<String>,
    pub after_model: String,
    pub after_hmi_type: String,
    pub before_resolution: Option<String>,
    pub after_resolution: String,
    pub changes: Vec<String>,
}

fn parse_res_str(raw: &str) -> VijeoResult<(u16, u16)> {
    let s = raw.trim();
    let (w, h) = s
        .split_once('x')
        .or_else(|| s.split_once('X'))
        .ok_or_else(|| VijeoError::invalid("resolution", format!("invalid resolution '{raw}' (expected WxH, e.g. 320x240)")))?;
    let width: u16 = w.trim().parse().map_err(|_| VijeoError::invalid("resolution", format!("invalid width in '{raw}'")))?;
    let height: u16 = h.trim().parse().map_err(|_| VijeoError::invalid("resolution", format!("invalid height in '{raw}'")))?;
    if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
        return Err(VijeoError::invalid("resolution", format!("resolution {width}x{height} out of range (1..=8192)")));
    }
    Ok((width, height))
}

pub(super) fn collect_welcome_screen_data_ops(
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

pub(super) fn map_recipe_edit_op(op: &RecipeEditOp) -> subsystems::RecipeEditOp {
    match op {
        RecipeEditOp::AddGroup { name, label, ingredients } => subsystems::RecipeEditOp::AddGroup {
            name: name.clone(),
            label: label.clone(),
            ingredients: ingredients
                .iter()
                .map(|ing| subsystems::NewRecipeIngredient { label: ing.label.clone(), variable: ing.variable.clone() })
                .collect(),
        },
        RecipeEditOp::AddRecipe { group, name, label, values } => subsystems::RecipeEditOp::AddRecipe {
            group: group.clone(),
            name: name.clone(),
            label: label.clone(),
            values: values.clone(),
        },
        RecipeEditOp::SetRecipe { group, name, label, values } => subsystems::RecipeEditOp::SetRecipe {
            group: group.clone(),
            name: name.clone(),
            label: label.clone(),
            values: values.clone(),
        },
        RecipeEditOp::DeleteRecipe { group, name } => subsystems::RecipeEditOp::DeleteRecipe {
            group: group.clone(),
            name: name.clone(),
        },
        RecipeEditOp::RenameGroup { group, new_name, label } => subsystems::RecipeEditOp::RenameGroup {
            group: group.clone(),
            new_name: new_name.clone(),
            label: label.clone(),
        },
    }
}

pub(super) fn map_datalog_edit_op(op: &DataLogEditOp) -> subsystems::DataLogEditOp {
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

pub(super) fn check_vdz_or_swx_input(field: &str, path: &Path) -> VijeoResult<()> {
    let ok_ext = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("vdz") || e.eq_ignore_ascii_case("swxcf"));
    if !path.is_absolute() || !ok_ext {
        return Err(VijeoError::invalid(field, "must be the absolute path to a .vdz or .SwxCF file"));
    }
    if !path.is_file() {
        return Err(VijeoError::invalid(field, format!("{} does not exist", path.display())));
    }
    Ok(())
}

pub(super) fn apply_initial_panel_id(cfb: &mut Cfb, t: &TargetConfig, changes: &ExtendedTargetConfigChanges) -> VijeoResult<Option<ConfigChange>> {
    let Some(new_id) = changes.props.as_ref().and_then(|p| p.initial_panel_id) else {
        return Ok(None);
    };
    let doc_path = format!("/Targets/{}/PrimaryTarget/Document", t.storage);
    let mut doc = swx::stream(cfb, &doc_path).ok_or_else(|| VijeoError::Internal(format!("target \"{}\" does not contain {doc_path}", t.name)))?;
    let old_id = actions::set_initial_panel_id(&mut doc, new_id).map_err(|e| VijeoError::invalid("props.initial_panel_id", e))?;
    if old_id == new_id {
        return Ok(None);
    }
    swx::write_stream(cfb, &doc_path, &doc)?;
    Ok(Some(ConfigChange {
        item: "props".into(),
        field: "initial_panel_id".into(),
        before: Some(old_id.to_string()),
        after: new_id.to_string(),
    }))
}

pub(super) fn sync_scan_group_to_tagdb(cfb: &mut Cfb, target_name: &str, ns_scan_group_id: u32, sg_name: &str) -> VijeoResult<()> {
    let (mut db, _) = read_tagdb(cfb, Some(target_name))?;
    db.add_scan_group(ns_scan_group_id, sg_name)
        .map_err(|e| VijeoError::Internal(format!("failed to register scan group \"{sg_name}\" in TagDatabase: {e}")))?;
    let (tagdb_bytes, _) = db.into_streams();
    swx::write_stream(cfb, "/Services/TagDatabase", &tagdb_bytes)?;
    Ok(())
}

pub(super) fn sync_scan_group_rename_in_tagdb(cfb: &mut Cfb, target_name: &str, old_name: &str, new_name: &str) -> VijeoResult<()> {
    let Ok((mut db, _)) = read_tagdb(cfb, Some(target_name)) else {
        return Ok(());
    };
    let changed = db
        .rename_scan_group(old_name, new_name)
        .map_err(|e| VijeoError::invalid("new_name", format!("failed to rename scan group \"{old_name}\" in TagDatabase: {e}")))?;
    if changed {
        let (tagdb_bytes, _) = db.into_streams();
        swx::write_stream(cfb, "/Services/TagDatabase", &tagdb_bytes)?;
    }
    Ok(())
}

pub(super) fn sync_equipment_renames_in_tagdb(
    cfb: &mut Cfb,
    target_idx: usize,
    target_name: &str,
    renamed: &[swx::RenamedEquipmentInfo],
    notes: &mut Vec<String>,
) -> VijeoResult<()> {
    if renamed.is_empty() {
        return Ok(());
    }
    if let Ok((mut db, _)) = read_tagdb(cfb, Some(target_name)) {
        let pairs: Vec<(String, String, Vec<u32>)> = renamed
            .iter()
            .map(|r| (r.old_name.clone(), r.new_name.clone(), r.scan_group_ns_ids.clone()))
            .collect();
        let updated = db
            .rename_equipment_scan_groups(&pairs)
            .map_err(|e| VijeoError::invalid("new_name", format!("failed to sync renamed equipment in TagDatabase: {e}")))?;
        if updated > 0 {
            let (tagdb_bytes, _) = db.into_streams();
            swx::write_stream(cfb, "/Services/TagDatabase", &tagdb_bytes)?;
        }
    }
    for r in renamed {
        if r.old_name != r.new_name {
            let script_hits = swx::equipment_script_references(cfb, target_idx, &r.old_name);
            if !script_hits.is_empty() {
                notes.push(format!(
                    "warning: script(s) still reference old equipment «{}» (LProtocol, not rewritten): {}",
                    r.old_name,
                    script_hits.join("; ")
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn sync_equipment_remove_in_tagdb(
    cfb: &mut Cfb,
    target_name: &str,
    equipment_name: &str,
    removed_sg_names: &[String],
    removed_sg_ns_ids: &[u32],
) -> VijeoResult<()> {
    let Ok((mut db, _)) = read_tagdb(cfb, Some(target_name)) else {
        return Ok(());
    };
    let mut names = removed_sg_names.to_vec();
    if !names.iter().any(|n| n.eq_ignore_ascii_case(equipment_name)) {
        names.push(equipment_name.to_owned());
    }
    let vars = db.variables_using_scan_groups(removed_sg_ns_ids, &names);
    if !vars.is_empty() {
        let preview = if vars.len() <= 5 {
            vars.join(", ")
        } else {
            format!("{}, ... (+{} more)", vars[..5].join(", "), vars.len() - 5)
        };
        return Err(VijeoError::Refused(format!(
            "cannot remove equipment \"{equipment_name}\": {} variable(s) still reference its scan group ({preview}); reassign or delete them first to avoid Vijeo Error 1110",
            vars.len()
        )));
    }
    let removed = db
        .remove_scan_groups(removed_sg_ns_ids, &names)
        .map_err(|e| VijeoError::Internal(format!("failed to remove scan groups of \"{equipment_name}\" from TagDatabase: {e}")))?;
    if !removed.is_empty() {
        let (tagdb_bytes, _) = db.into_streams();
        swx::write_stream(cfb, "/Services/TagDatabase", &tagdb_bytes)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn clone_panel_dispatch(
    cfb: &mut Cfb,
    k: usize,
    group: Option<&str>,
    source_panel: &str,
    new_name: &str,
    dest_folder: Option<&str>,
    empty: bool,
    panel_id: Option<u32>,
    master_panel_id: Option<u32>,
) -> Result<screens::CreatedScreen, String> {
    let g = group.map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_lowercase);
    match g.as_deref() {
        None | Some("base") | Some("base panels") => {
            let created = screens::clone_panel_with_id(cfb, k, source_panel, new_name, dest_folder, empty, panel_id)?;
            if let Some(mid) = master_panel_id {
                let (mpm_path, mut mpm) = screens::MasterPanelManager::load(cfb, k)?;
                mpm.link(mid, created.id);
                mpm.save(cfb, &mpm_path)?;
            }
            Ok(created)
        }
        Some("master") | Some("master panels") => {
            let created = screens::clone_master_panel(cfb, k, source_panel, new_name, panel_id)?;
            if let Ok((mpm_path, mut mpm)) = screens::MasterPanelManager::load(cfb, k) {
                mpm.add_master_panel(created.id);
                mpm.save(cfb, &mpm_path)?;
            }
            Ok(created)
        }
        Some("popup") | Some("popup windows") => {
            let norm = source_panel.trim().replace('/', "\\");
            let norm = norm.trim_matches('\\');
            let (win_name, src_pnl) = if let Some((w, p)) = norm.rsplit_once('\\') {
                (w.to_owned(), p.to_owned())
            } else if let Some(df) = dest_folder.map(str::trim).filter(|s| !s.is_empty()) {
                (df.to_owned(), norm.to_owned())
            } else {
                let all = screens::list_screens(cfb, k, false);
                let found = screens::find_screen(&all, Some(screens::POPUP), norm)?;
                let (w, _) = found.window.clone().ok_or("source panel does not belong to a popup window")?;
                (w, found.name.clone())
            };
            screens::clone_popup_panel(cfb, k, &win_name, &src_pnl, new_name, panel_id)
        }
        Some(other) => Err(format!("invalid group \"{other}\" (use \"Base Panels\", \"Popup Windows\", or \"Master Panels\")")),
    }
}

pub(super) fn swx_changes_from_extended(changes: &ExtendedTargetConfigChanges) -> VijeoResult<swx::ExtendedTargetChanges> {
    let mut equipment = Vec::with_capacity(changes.equipment.len());
    for e in &changes.equipment {
        let scan_rate_ms = resolve_scan_rate_ms(e.scan_mode, e.scan_interval.as_deref(), e.scan_rate_ms)?;
        equipment.push(swx::ExtendedEquipmentChanges {
            name: e.name.clone(),
            driver: e.driver.clone(),
            ip_address: e.ip_address.clone(),
            port: e.port,
            unit_id: e.unit_id,
            transport: e.transport.clone(),
            secondary_ip: e.secondary_ip.clone(),
            frame_length: e.frame_length,
            uses_iec_syntax: e.uses_iec_syntax,
            word_order: e.word_order,
            byte_order: e.byte_order,
            iec_address_mode: e.iec_address_mode,
            slave_address: e.slave_address,
            scan_rate_ms,
            new_name: e.new_name.clone(),
        });
    }
    Ok(swx::ExtendedTargetChanges {
        download: changes.download.clone(),
        eth2: changes.eth2.as_ref().map(|e| swx::Eth2Changes {
            ip_address: e.ip_address.clone(),
            subnet_mask: e.subnet_mask.clone(),
            default_gateway: e.default_gateway.clone(),
        }),
        props: changes.props.as_ref().map(|p| swx::TargetPropsChanges {
            description: p.description.clone(),
            download_path: p.download_path.clone(),
            serial_port: p.serial_port.clone(),
            baud_rate: p.baud_rate,
            new_name: p.new_name.clone(),
            welcome_screen_enabled: p.welcome_screen_enabled,
            welcome_screen_file: p.welcome_screen_file.clone(),
            time_management_enabled: p.time_management_enabled,
            time_management_type: p.time_management_type.clone(),
            auto_start_time_enabled: p.auto_start_time_enabled,
            auto_start_time_seconds: p.auto_start_time_seconds,
            sntp_server: p.sntp_server.clone(),
        }),
        drivers: changes
            .drivers
            .iter()
            .map(|d| swx::DriverConfigChanges { driver: d.driver.clone(), settings: d.settings.clone() })
            .collect(),
        equipment,
    })
}

pub(super) fn resolve_scan_group_location(
    cfb: &mut Cfb,
    t: &TargetConfig,
    driver: Option<&str>,
    equipment: Option<&str>,
    scan_group: Option<&str>,
) -> VijeoResult<(String, String, String, String, String)> {
    let drv_filter = driver.map(str::trim).filter(|s| !s.is_empty());
    let eq_filter = equipment.map(str::trim).filter(|s| !s.is_empty());
    let sg_filter = scan_group.map(str::trim).filter(|s| !s.is_empty());

    if sg_filter.is_none() && eq_filter.is_none() {
        return Err(VijeoError::invalid("scan_group", "specify scan_group or equipment"));
    }

    if let Some(sg_needle) = sg_filter {
        let mut matches: Vec<(String, String, String, String, String)> = Vec::new();
        for d in &t.drivers {
            if let Some(df) = drv_filter {
                if !d.name.eq_ignore_ascii_case(df) {
                    continue;
                }
            }
            for e in &d.equipment {
                if let Some(ef) = eq_filter {
                    if !e.name.eq_ignore_ascii_case(ef) {
                        continue;
                    }
                }
                if let Ok(sgs) = swx::read_scan_groups(cfb, &t.storage, &d.storage, &e.storage) {
                    if let Some(sg) = sgs.iter().find(|sg| sg.name.eq_ignore_ascii_case(sg_needle)) {
                        matches.push((d.name.clone(), d.storage.clone(), e.name.clone(), e.storage.clone(), sg.name.clone()));
                    }
                }
            }
        }
        match matches.len() {
            1 => return Ok(matches.remove(0)),
            n if n > 1 => {
                let places: Vec<String> = matches.iter().map(|(d, _, e, _, _)| format!("{d}/{e}")).collect();
                return Err(VijeoError::invalid(
                    "scan_group",
                    format!("scan group \"{sg_needle}\" appears in multiple equipment items ({}): specify driver and/or equipment", places.join(", ")),
                ));
            }
            _ => {
                // Fallback: when `equipment` was omitted and `scan_group` matches an equipment name
                // (Vijeo displays equipment names as the default scan group name), resolve its unique scan group.
                if eq_filter.is_none() {
                    if let Ok(resolved) = resolve_scan_group_by_equipment(cfb, t, drv_filter, sg_needle) {
                        return Ok(resolved);
                    }
                }
                return Err(VijeoError::invalid(
                    "scan_group",
                    format!("scan group \"{sg_needle}\" does not exist in target \"{}\"", t.name),
                ));
            }
        }
    }

    resolve_scan_group_by_equipment(cfb, t, drv_filter, eq_filter.unwrap())
}

fn resolve_scan_group_by_equipment(
    cfb: &mut Cfb,
    t: &TargetConfig,
    drv_filter: Option<&str>,
    eq_needle: &str,
) -> VijeoResult<(String, String, String, String, String)> {
    let mut eq_matches: Vec<(String, String, String, String)> = Vec::new();
    let mut all_eq_names: Vec<&str> = Vec::new();
    for d in &t.drivers {
        if let Some(df) = drv_filter {
            if !d.name.eq_ignore_ascii_case(df) {
                continue;
            }
        }
        for e in &d.equipment {
            all_eq_names.push(e.name.as_str());
            if e.name.eq_ignore_ascii_case(eq_needle) {
                eq_matches.push((d.name.clone(), d.storage.clone(), e.name.clone(), e.storage.clone()));
            }
        }
    }
    let (drv_name, drv_storage, eq_name, eq_storage) = match eq_matches.len() {
        0 => {
            let hint = format_suggestions(eq_needle, all_eq_names);
            return Err(VijeoError::invalid("equipment", format!("equipment \"{eq_needle}\" does not exist in target \"{}\"{hint}", t.name)));
        }
        1 => eq_matches.remove(0),
        _ => {
            let drvs: Vec<&str> = eq_matches.iter().map(|(d, ..)| d.as_str()).collect();
            return Err(VijeoError::invalid(
                "equipment",
                format!("equipment \"{eq_needle}\" appears in multiple drivers ({}): specify driver", drvs.join(", ")),
            ));
        }
    };
    let sgs = swx::read_scan_groups(cfb, &t.storage, &drv_storage, &eq_storage)?;
    match sgs.len() {
        0 => Err(VijeoError::Refused(format!("equipment \"{eq_name}\" has no scan groups"))),
        1 => Ok((drv_name, drv_storage, eq_name, eq_storage, sgs[0].name.clone())),
        n => {
            let names: Vec<&str> = sgs.iter().map(|s| s.name.as_str()).collect();
            Err(VijeoError::invalid(
                "scan_group",
                format!("equipment \"{eq_name}\" has {n} scan groups ({}): specify scan_group", names.join(", ")),
            ))
        }
    }
}

fn panel_objects_of(cfb: &mut Cfb, target: Option<&str>, group: Option<&str>, panel: &str) -> VijeoResult<PanelObjectsResult> {
    let names = swx::target_names(cfb).unwrap_or_default();
    let k = target_index(&names, target)?;
    let res = screens::read_panel_objects(cfb, k, group, panel).map_err(|e| VijeoError::invalid("panel", e))?;
    let panel_path = if res.screen.group == screens::BASE {
        format!("BP:\\{}", res.screen.path())
    } else {
        res.screen.path()
    };
    let mut notes = Vec::new();
    if res.objects.is_empty() {
        notes.push("the panel has no objects".into());
    }
    Ok(PanelObjectsResult { target: names[k].clone(), panel: panel_path, count: res.count, objects: res.objects, notes })
}

pub(super) type AppliedVariables = (String, Vec<String>, Vec<String>, Vec<VariableInfo>);

pub(super) fn apply_variables_on_cfb(
    cfb: &mut Cfb,
    target: Option<&str>,
    edits: &[VariableEdit],
    field_prefix: &str,
    notes: &mut Vec<String>,
    write_to_cfb: bool,
) -> VijeoResult<AppliedVariables> {
    let (mut db, target) = read_tagdb(cfb, target)?;
    let need_streams = edits.iter().any(|e| {
        matches!(
            e,
            VariableEdit::Delete { force: false, .. }
                | VariableEdit::Rename { .. }
                | VariableEdit::RenameFolder { .. }
                | VariableEdit::Move { .. }
                | VariableEdit::MoveFolder { .. }
        )
    });
    let mut streams = if need_streams { target_streams(cfb, db.active) } else { Vec::new() };
    let mut rewritten: BTreeSet<String> = BTreeSet::new();
    let mut changes = Vec::new();
    let mut touched: Vec<String> = Vec::new();
    let names = |n: &str| -> VijeoResult<()> {
        for seg in n.trim().split('.') {
            validate::identifier("name", seg)?;
        }
        Ok(())
    };
    let needs_lang = edits.iter().any(|e| {
        matches!(
            e,
            VariableEdit::DeleteAlarm { .. }
                | VariableEdit::Delete { .. }
                | VariableEdit::AddAlarmGroup { .. }
                | VariableEdit::Retype { .. }
                | VariableEdit::Set { data_type: Some(_), .. }
                | VariableEdit::Clone { alarm_message: Some(_), .. }
        ) || matches!(e, VariableEdit::Add { settings, .. } | VariableEdit::Set { settings, .. } if settings.alarm.is_some())
    });
    let lang_loaded = if needs_lang { langdb::load(cfb, db.active) } else { None };
    let (lang_path, mut lang, lang_missing) = match lang_loaded {
        Some((p, Ok(t))) => (Some(p), Some(t), String::new()),
        Some((_, Err(e))) => (None, None, e),
        None => (None, None, "the target has no text table (LangManager/LangManagerData): alarms cannot be changed without Vijeo".to_owned()),
    };
    let lang_before = lang.as_ref().map(|t| t.b.clone());

    db.begin_batch();
    if let Some(t) = lang.as_mut() {
        let _ = t.begin_batch();
    }
    let mut usage_cache: Option<usage::Usage> = None;

    let apply_res: VijeoResult<()> = (|| {
        for (i, e) in edits.iter().enumerate() {
            let field = format!("{field_prefix}[{i}]");
            let fail = |m: String| VijeoError::invalid(&field, m);
            match e {
                VariableEdit::Add { name, data_type, settings } => {
                    names(name)?;
                    let extra = extra_settings_of(settings);
                    if has_extra_settings(&extra) {
                        db.add_variable_ext(name, data_type, &settings_of(settings), &extra).map_err(fail)?;
                    } else {
                        db.add_variable(name, data_type, &settings_of(settings)).map_err(fail)?;
                    }
                    let mut line = format!("created {} ({data_type})", name.trim());
                    if let Some(a) = &settings.alarm {
                        let t = lang.as_mut().ok_or_else(|| fail(lang_missing.clone()))?;
                        line += &format!(", alarm: {}", apply_alarm(&mut db, name, a, t).map_err(fail)?);
                    }
                    changes.push(line);
                    touched.push(name.trim().to_owned());
                }
                VariableEdit::Set { name, data_type, settings } => {
                    let mut line = format!("updated {}", name.trim());
                    if let Some(dt) = data_type.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        let rep = db
                            .retype_variable(name, dt, settings.string_bytes, lang.as_mut())
                            .map_err(fail)?;
                        line = format!("retyped {} ({} → {})", rep.name, rep.old_type, rep.new_type);
                        for w in rep.warnings {
                            notes.push(format!("{field}: {w}"));
                        }
                    }
                    let extra = extra_settings_of(settings);
                    let has_extra = has_extra_settings(&extra);
                    if has_plain_settings(settings) || (!has_extra && settings.alarm.is_none() && data_type.is_none()) {
                        db.set_variable(name, &settings_of(settings)).map_err(fail)?;
                    }
                    if has_extra {
                        db.set_extra_settings(name, &extra).map_err(fail)?;
                    }
                    if let Some(a) = &settings.alarm {
                        let t = lang.as_mut().ok_or_else(|| fail(lang_missing.clone()))?;
                        line += &format!(", alarm: {}", apply_alarm(&mut db, name, a, t).map_err(fail)?);
                    }
                    changes.push(line);
                    touched.push(name.trim().to_owned());
                }
                VariableEdit::Retype { name, data_type, string_bytes } => {
                    let rep = db
                        .retype_variable(name, data_type, *string_bytes, lang.as_mut())
                        .map_err(fail)?;
                    let mut line = format!("retyped {} ({} → {}, id {})", rep.name, rep.old_type, rep.new_type, rep.var_id);
                    if !rep.cleared.is_empty() {
                        line += &format!("; cleared: {}", rep.cleared.join(", "));
                    }
                    for w in rep.warnings {
                        notes.push(format!("{field}: {w}"));
                    }
                    changes.push(line);
                    touched.push(rep.name);
                }
                VariableEdit::DeleteAlarm { name } => {
                    let t = lang.as_mut().ok_or_else(|| fail(lang_missing.clone()))?;
                    db.delete_alarm(name, t).map_err(fail)?;
                    changes.push(format!("removed alarm from {}", name.trim()));
                    touched.push(name.trim().to_owned());
                }
                VariableEdit::Delete { name, force } => {
                    let v = db.find_var(name).cloned().ok_or_else(|| fail(format!("no variable named \"{}\"", name.trim())))?;
                    if !force {
                        let u = usage_cache.get_or_insert_with(|| usage::scan(&db, &streams));
                        let used = usage::uses_of(u, &v.name);
                        if !used.is_empty() {
                            return Err(fail(format!(
                                "\"{}\" is referenced in {} place(s) in the project ({}): update them first, or delete with force: true (Vijeo will report an error wherever it is used)",
                                v.name,
                                used.len(),
                                used.join("; ")
                            )));
                        }
                    }
                    let texts = db.alarm_text_ids(&v);
                    db.delete_variable(&v.name).map_err(fail)?;
                    let mut line = format!("deleted {}", v.name);
                    match lang.as_mut() {
                        Some(t) => {
                            let gone: Vec<u32> = texts.into_iter().filter(|&id| t.has(id) && !db.text_shared(id, v.id)).collect();
                            for id in gone {
                                t.remove(id).map_err(fail)?;
                                line += " (with its alarm message)";
                            }
                            db.messages = t.texts();
                        }
                        None if !texts.is_empty() => notes.push(format!("{}: the alarm message for \"{}\" remains in the text table ({lang_missing})", field, v.name)),
                        None => {}
                    }
                    changes.push(line);
                }
                VariableEdit::Rename { name, new_name } => {
                    validate::identifier(&format!("{field}.new_name"), new_name.trim())?;
                    let v = db.find_var(name).cloned().ok_or_else(|| fail(format!("no variable named \"{}\"", name.trim())))?;
                    let before = usage_cache.take().unwrap_or_else(|| usage::scan(&db, &streams));
                    let old_uses = usage::uses_of(&before, &v.name);
                    if let Some(p) = old_uses.iter().find(|l| l.starts_with("Variables › Variable «")) {
                        return Err(fail(format!("\"{}\" is used in {p}: the MCP does not yet rewrite indirect reference parameters; change it in Vijeo", v.name)));
                    }
                    let new_full = db.rename_variable(&v.name, new_name).map_err(fail)?;
                    let rewritten_ind = db.rewrite_indirect_templates(&v.name, &new_full, false).map_err(fail)?;
                    let changed = usage::rename_in_streams(&mut streams, &|s| usage::rename_text(s, v.id, &v.name, &new_full)).map_err(fail)?;
                    let after = usage::scan(&db, &streams);
                    let new_uses = usage::uses_of(&after, &new_full);
                    let left = usage::uses_of(&after, &v.name);
                    let broken: Vec<&usage::Broken> = after.broken.iter().filter(|b| b.id == v.id).collect();
                    let mut stale = usage::stale_links(&streams, v.id, new_name.trim());
                    stale.extend(usage::placeholder_leftovers(&streams, &v.name, false));
                    if new_uses != old_uses || !left.is_empty() || !broken.is_empty() || !stale.is_empty() {
                        return Err(fail(format!(
                            "could not rename \"{}\" without losing references (before: {}; after: {}; still using old name: {}; broken links: {}): nothing was written",
                            v.name,
                            old_uses.join("; "),
                            new_uses.join("; "),
                            left.join("; "),
                            broken.len()
                        )));
                    }
                    usage_cache = Some(after);
                    rewritten.extend(changed);
                    let mut line = format!("renamed {} → {new_full} (in {} place(s): {})", v.name, new_uses.len(), new_uses.join("; "));
                    if !rewritten_ind.is_empty() {
                        line += &format!("; {} indirect template(s) updated", rewritten_ind.len());
                    }
                    changes.push(line);
                    touched.push(new_full);
                }
                VariableEdit::Move { name, to } => {
                    let to = to.trim().trim_matches('.');
                    if !to.is_empty() {
                        names(to)?;
                    }
                    let v = db.find_var(name).cloned().ok_or_else(|| fail(format!("no variable named \"{}\"", name.trim())))?;
                    let before = usage_cache.take().unwrap_or_else(|| usage::scan(&db, &streams));
                    let old_uses = usage::uses_of(&before, &v.name);
                    if let Some(p) = old_uses.iter().find(|l| l.starts_with("Variables › Variable «")) {
                        return Err(fail(format!("\"{}\" is used in {p}: the MCP does not yet rewrite indirect reference parameters; change it in Vijeo", v.name)));
                    }
                    let from = v.name.rsplit_once('.').and_then(|(p, _)| db.find_folder(p)).map(|f| f.id).unwrap_or(0);
                    let old_dirs = db.ancestors(from);
                    let chains_before = usage::chain_errors(&db, &streams);
                    let new_full = db.move_variable(&v.name, to).map_err(fail)?;
                    let rewritten_ind = db.rewrite_indirect_templates(&v.name, &new_full, false).map_err(fail)?;
                    let dest_dir = new_full.rsplit_once('.').and_then(|(p, _)| db.find_folder(p)).map(|f| f.id).unwrap_or(0);
                    let new_dirs = db.ancestors(dest_dir);
                    let changed = usage::try_rename_in_streams(&mut streams, &|s| usage::move_text(s, v.id, &v.name, &new_full, &old_dirs, &new_dirs)).map_err(fail)?;
                    let after = usage::scan(&db, &streams);
                    let new_uses = usage::uses_of(&after, &new_full);
                    let left = usage::uses_of(&after, &v.name);
                    let broken = after.broken.iter().filter(|b| b.id == v.id).count();
                    let mut stale = usage::stale_links(&streams, v.id, new_full.rsplit('.').next().unwrap_or(&new_full));
                    stale.extend(usage::placeholder_leftovers(&streams, &v.name, false));
                    if usage::chain_errors(&db, &streams) > chains_before {
                        stale.push("folder chains do not match the new hierarchy".into());
                    }
                    if new_uses != old_uses || !left.is_empty() || broken > 0 || !stale.is_empty() {
                        return Err(fail(format!(
                            "could not move \"{}\" without losing references (before: {}; after: {}; still using old name: {}; broken links: {broken}): nothing was written",
                            v.name,
                            old_uses.join("; "),
                            new_uses.join("; "),
                            left.join("; ")
                        )));
                    }
                    usage_cache = Some(after);
                    rewritten.extend(changed);
                    let mut line = format!("moved {} → {new_full} (in {} place(s): {})", v.name, new_uses.len(), new_uses.join("; "));
                    if !rewritten_ind.is_empty() {
                        line += &format!("; {} indirect template(s) updated", rewritten_ind.len());
                    }
                    changes.push(line);
                    touched.push(new_full);
                }
                VariableEdit::RenameFolder { path, new_name } => {
                    validate::identifier(&format!("{field}.new_name"), new_name.trim())?;
                    let folder = db.find_folder(path.trim().trim_matches('.')).cloned().ok_or_else(|| fail(format!("no folder named \"{}\"", path.trim())))?;
                    let inside = |db: &tagdb::TagDb, p: &str| -> Vec<String> {
                        let pre = format!("{p}.");
                        db.vars.iter().filter(|v| !v.system && v.name.starts_with(&pre)).map(|v| v.name.clone()).collect()
                    };
                    let before = usage_cache.take().unwrap_or_else(|| usage::scan(&db, &streams));
                    let old_vars = inside(&db, &folder.path);
                    let old_uses: Vec<Vec<String>> = old_vars.iter().map(|n| usage::uses_of(&before, n)).collect();
                    if let Some((n, p)) = old_vars.iter().zip(&old_uses).find_map(|(n, u)| u.iter().find(|l| l.starts_with("Variables › Variable «")).map(|p| (n, p))) {
                        return Err(fail(format!("\"{n}\" is used in {p}: the MCP does not yet rewrite indirect reference parameters; change it in Vijeo")));
                    }
                    let new_path = db.rename_folder(&folder.path, new_name).map_err(fail)?;
                    let rewritten_ind = db.rewrite_indirect_templates(&folder.path, &new_path, true).map_err(fail)?;
                    let changed = usage::rename_in_streams(&mut streams, &|s| usage::rename_folder_text(s, folder.id, &folder.path, &new_path)).map_err(fail)?;
                    let after = usage::scan(&db, &streams);
                    let moved = |n: &str| format!("{new_path}{}", &n[folder.path.len()..]);
                    let lost: Vec<String> = old_vars
                        .iter()
                        .zip(&old_uses)
                        .filter(|(n, u)| usage::uses_of(&after, &moved(n)) != **u || !usage::uses_of(&after, n).is_empty())
                        .map(|(n, _)| n.clone())
                        .collect();
                    let old_link = format!("{{F,2:1.{},{}}}", folder.id, folder.name);
                    let stale = streams
                        .iter()
                        .filter(|(p, _)| !p.ends_with("TagDatabase") && !p.ends_with("NameServer"))
                        .any(|(_, b)| objects::strings_in(b, 0).iter().any(|s| s.contains(&old_link)));
                    let stale = stale || !usage::placeholder_leftovers(&streams, &folder.path, true).is_empty();
                    let broken = after.broken.len() > before.broken.len() || stale;
                    if !lost.is_empty() || broken {
                        return Err(fail(format!(
                            "could not rename folder \"{}\" without losing references ({}{}): nothing was written",
                            folder.path,
                            if lost.is_empty() { String::new() } else { format!("for {}", lost.join(", ")) },
                            if broken { "; broken or stale-name links would remain" } else { "" }
                        )));
                    }
                    usage_cache = Some(after);
                    let sites: usize = old_uses.iter().map(Vec::len).sum();
                    rewritten.extend(changed);
                    let mut line = format!("renamed folder {} → {new_path} ({} variable(s), {sites} reference(s))", folder.path, old_vars.len());
                    if !rewritten_ind.is_empty() {
                        line += &format!("; {} indirect template(s) updated", rewritten_ind.len());
                    }
                    changes.push(line);
                    touched.extend(old_vars.iter().map(|n| moved(n)));
                }
                VariableEdit::MoveFolder { path, to } => {
                    let to = to.trim().trim_matches('.');
                    if !to.is_empty() {
                        names(to)?;
                    }
                    let folder = db.find_folder(path.trim().trim_matches('.')).cloned().ok_or_else(|| fail(format!("no folder named \"{}\"", path.trim())))?;
                    let inside = |db: &tagdb::TagDb, p: &str| -> Vec<String> {
                        let pre = format!("{p}.");
                        db.vars.iter().filter(|v| !v.system && v.name.starts_with(&pre)).map(|v| v.name.clone()).collect()
                    };
                    let before = usage_cache.take().unwrap_or_else(|| usage::scan(&db, &streams));
                    let old_vars = inside(&db, &folder.path);
                    let old_uses: Vec<Vec<String>> = old_vars.iter().map(|n| usage::uses_of(&before, n)).collect();
                    if let Some((n, p)) = old_vars.iter().zip(&old_uses).find_map(|(n, u)| u.iter().find(|l| l.starts_with("Variables › Variable «")).map(|p| (n, p))) {
                        return Err(fail(format!("\"{n}\" is used in {p}: the MCP does not yet rewrite indirect reference parameters; change it in Vijeo")));
                    }
                    let old_dirs = db.ancestors(folder.parent);
                    let chains_before = usage::chain_errors(&db, &streams);
                    let new_path = db.move_folder(&folder.path, to).map_err(fail)?;
                    let rewritten_ind = db.rewrite_indirect_templates(&folder.path, &new_path, true).map_err(fail)?;
                    let parent = db.find_folder(&new_path).map(|f| f.parent).unwrap_or(0);
                    let new_dirs = db.ancestors(parent);
                    let changed =
                        usage::try_rename_in_streams(&mut streams, &|s| usage::move_folder_text(s, folder.id, &folder.path, &new_path, &old_dirs, &new_dirs)).map_err(fail)?;
                    let after = usage::scan(&db, &streams);
                    let moved = |n: &str| format!("{new_path}{}", &n[folder.path.len()..]);
                    let lost: Vec<String> = old_vars
                        .iter()
                        .zip(&old_uses)
                        .filter(|(n, u)| usage::uses_of(&after, &moved(n)) != **u || !usage::uses_of(&after, n).is_empty())
                        .map(|(n, _)| n.clone())
                        .collect();
                    let stale = usage::chain_errors(&db, &streams) > chains_before || !usage::placeholder_leftovers(&streams, &folder.path, true).is_empty();
                    let broken = after.broken.len() > before.broken.len() || stale;
                    if !lost.is_empty() || broken {
                        return Err(fail(format!(
                            "could not move folder \"{}\" without losing references ({}{}): nothing was written",
                            folder.path,
                            if lost.is_empty() { String::new() } else { format!("for {}", lost.join(", ")) },
                            if broken { "; broken or stale-path links would remain" } else { "" }
                        )));
                    }
                    usage_cache = Some(after);
                    let sites: usize = old_uses.iter().map(Vec::len).sum();
                    rewritten.extend(changed);
                    let mut line = format!("moved folder {} → {new_path} ({} variable(s), {sites} reference(s))", folder.path, old_vars.len());
                    if !rewritten_ind.is_empty() {
                        line += &format!("; {} indirect template(s) updated", rewritten_ind.len());
                    }
                    changes.push(line);
                    touched.extend(old_vars.iter().map(|n| moved(n)));
                }
                VariableEdit::AddFolder { path } => {
                    names(path)?;
                    let created = db.add_folder(path).map_err(fail)?;
                    changes.push(if created { format!("created folder {}", path.trim()) } else { format!("folder {} already existed", path.trim()) });
                }
                VariableEdit::DeleteFolder { path } => {
                    db.delete_folder(path).map_err(fail)?;
                    changes.push(format!("deleted folder {}", path.trim()));
                }
                VariableEdit::AddDataType { name, members } => {
                    validate::identifier(&format!("{field}.name"), name.trim())?;
                    let specs: Vec<tagdb::MemberSpec> = members
                        .iter()
                        .map(|m| tagdb::MemberSpec { name: m.name.clone(), data_type: m.data_type.clone(), string_bytes: m.string_bytes })
                        .collect();
                    let code = db.add_data_type(name, &specs).map_err(fail)?;
                    changes.push(format!("created structure type {} (code {code}, {} member(s))", name.trim(), specs.len()));
                }
                VariableEdit::EditDataType {
                    name,
                    new_name,
                    add_members,
                    remove_members,
                    rename_members,
                    retype_members,
                } => {
                    if let Some(nn) = new_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        validate::identifier(&format!("{field}.new_name"), nn)?;
                    }
                    let dt_changes = tagdb::DataTypeChanges {
                        new_name: new_name.clone(),
                        add_members: add_members
                            .iter()
                            .map(|m| tagdb::MemberSpec { name: m.name.clone(), data_type: m.data_type.clone(), string_bytes: m.string_bytes })
                            .collect(),
                        remove_members: remove_members.clone(),
                        rename_members: rename_members
                            .iter()
                            .map(|r| tagdb::MemberRename { old_name: r.old_name.clone(), new_name: r.new_name.clone() })
                            .collect(),
                        retype_members: retype_members
                            .iter()
                            .map(|r| tagdb::MemberRetype { name: r.name.clone(), data_type: r.data_type.clone(), string_bytes: r.string_bytes })
                            .collect(),
                    };
                    let rep = db.edit_data_type(name, &dt_changes).map_err(fail)?;
                    let mut parts = Vec::new();
                    if rep.old_name != rep.new_name {
                        parts.push(format!("renamed → {}", rep.new_name));
                    }
                    if !rep.members_added.is_empty() {
                        parts.push(format!("+{}", rep.members_added.join(", +")));
                    }
                    if !rep.members_removed.is_empty() {
                        parts.push(format!("-{}", rep.members_removed.join(", -")));
                    }
                    if !rep.members_renamed.is_empty() {
                        let rs: Vec<String> = rep.members_renamed.iter().map(|(a, b)| format!("{a}→{b}")).collect();
                        parts.push(format!("renamed members: {}", rs.join(", ")));
                    }
                    if !rep.members_retyped.is_empty() {
                        let rs: Vec<String> = rep.members_retyped.iter().map(|(m, a, b)| format!("{m}: {a}→{b}")).collect();
                        parts.push(format!("retyped members: {}", rs.join(", ")));
                    }
                    if !rep.instances_updated.is_empty() {
                        parts.push(format!("{} instance(s) synced", rep.instances_updated.len()));
                    }
                    changes.push(format!(
                        "edited structure type {} (code {}): {}",
                        rep.old_name,
                        rep.key,
                        if parts.is_empty() { "no changes".into() } else { parts.join("; ") }
                    ));
                    touched.extend(rep.instances_updated);
                }
                VariableEdit::DeleteDataType { name, force } => {
                    let rep = db.delete_data_type(name, *force).map_err(fail)?;
                    let mut line = format!("deleted structure type {} (code {})", rep.name, rep.key);
                    if !rep.deleted_variables.is_empty() {
                        line += &format!(" (and {} instance(s))", rep.deleted_variables.len());
                    }
                    changes.push(line);
                }
                VariableEdit::AddStructureVariable { name, data_type, settings, member_settings } => {
                    names(name)?;
                    let ms: BTreeMap<String, tagdb::Settings> = member_settings.iter().map(|(k, v)| (k.clone(), settings_of(v))).collect();
                    db.add_structure_variable(name, data_type, &settings_of(settings), &ms).map_err(fail)?;
                    changes.push(format!("created structure {} ({data_type})", name.trim()));
                    touched.push(name.trim().to_owned());
                }
                VariableEdit::AddIndirect { name, data_type, template, param_var, description } => {
                    names(name)?;
                    db.add_indirect_variable(name, data_type, template, param_var, description.as_deref()).map_err(fail)?;
                    changes.push(format!("created indirect variable {} ({data_type}, template \"{template}\", parameter {param_var})", name.trim()));
                    touched.push(name.trim().to_owned());
                }
                VariableEdit::SetIndirectTemplate { name, template } => {
                    db.set_indirect_template(name, template).map_err(fail)?;
                    changes.push(format!("updated indirect template of {} → \"{template}\"", name.trim()));
                    touched.push(name.trim().to_owned());
                }
                VariableEdit::RenameAlarmGroup { old_name, new_name } => {
                    validate::identifier(&format!("{field}.new_name"), new_name.trim())?;
                    let id = db.rename_alarm_group(old_name, new_name).map_err(fail)?;
                    changes.push(format!("renamed alarm group \"{}\" → \"{}\" (id {id})", old_name.trim(), new_name.trim()));
                }
                VariableEdit::AddAlarmGroup { name } => {
                    validate::identifier(&format!("{field}.name"), name.trim())?;
                    let t = lang.as_mut().ok_or_else(|| fail(lang_missing.clone()))?;
                    let target_idx = db.active;
                    let added = tagdb::add_alarm_group_on_db(cfb, &mut db, t, target_idx, name).map_err(|e| fail(e.to_string()))?;
                    changes.push(format!("created alarm group \"{}\" (id {})", added.name, added.tagdb_id));
                }
                VariableEdit::Clone { source, name, scan_group, alarm_group, description, alarm_message } => {
                    names(name)?;
                    if alarm_message.is_some() && lang.is_none() {
                        return Err(fail(lang_missing.clone()));
                    }
                    let new_id = db
                        .clone_variable(
                            source,
                            name,
                            scan_group.as_deref(),
                            alarm_group.as_deref(),
                            alarm_message.as_deref(),
                            lang.as_mut(),
                        )
                        .map_err(fail)?;
                    if let Some(desc) = description {
                        db.set_variable(name, &tagdb::Settings { description: Some(desc.clone()), ..Default::default() })
                            .map_err(fail)?;
                    }
                    changes.push(format!("cloned {} → {} (id {new_id})", source.trim(), name.trim()));
                    touched.push(name.trim().to_owned());
                }
            }
        }
        db.commit_batch().map_err(|e| VijeoError::Internal(format!("commit TagDb: {e}")))?;
        if let Some(t) = lang.as_mut() {
            t.commit_batch().map_err(|e| VijeoError::Internal(format!("commit LangTable: {e}")))?;
            db.messages = t.texts();
        }
        Ok(())
    })();
    if let Err(e) = apply_res {
        db.abort_batch();
        if let Some(t) = lang.as_mut() {
            t.abort_batch();
        }
        return Err(e);
    }

    let expected = db.variables(&target, true, false);
    if write_to_cfb {
        let (tagdb_bytes, ns_bytes) = db.into_streams();
        swx::write_stream(cfb, "/Services/TagDatabase", &tagdb_bytes)?;
        swx::write_stream(cfb, "/Services/NameServer", &ns_bytes)?;
        if let (Some(p), Some(t)) = (&lang_path, &lang) {
            if Some(&t.b) != lang_before.as_ref() {
                swx::write_stream(cfb, p, &t.b)?;
            }
        }
        for (path, bytes) in streams.iter().filter(|(p, _)| rewritten.contains(p)) {
            swx::write_stream(cfb, &path.replace('\\', "/"), bytes)?;
        }
    }
    Ok((target, changes, touched, expected))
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

fn subsystems_of(cfb: &mut Cfb, target: Option<&str>, section: SubsystemSection) -> VijeoResult<VdzSubsystemsResult> {
    let names = swx::target_names(cfb).unwrap_or_default();
    let k = target_index(&names, target)?;
    let (security, recipes, data_logging, alarms) = match section {
        SubsystemSection::All => {
            let rep = subsystems::read_subsystems(cfb, k)?;
            let al = tagdb::read_alarm_groups(cfb, k)?.into_iter().map(map_alarm_group).collect();
            (Some(rep.security), Some(rep.recipes), Some(rep.data_logging), Some(al))
        }
        SubsystemSection::Security => (Some(subsystems::read_security(cfb, k)?), None, None, None),
        SubsystemSection::Recipes => (None, Some(subsystems::read_recipes(cfb, k)?), None, None),
        SubsystemSection::DataLogging => (None, None, Some(subsystems::read_data_logging(cfb, k)?), None),
        SubsystemSection::Alarms => {
            let al = tagdb::read_alarm_groups(cfb, k)?.into_iter().map(map_alarm_group).collect();
            (None, None, None, Some(al))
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
    Ok(VdzSubsystemsResult {
        target: names[k].clone(),
        section,
        security,
        security_target_flags,
        recipes,
        data_logging,
        alarms,
    })
}

pub(super) fn apply_extended_target_settings(
    cfb: &mut Cfb,
    t: &TargetConfig,
    changes: &ExtendedTargetConfigChanges,
) -> VijeoResult<Vec<ConfigChange>> {
    let Some(ext) = &changes.extended else {
        return Ok(Vec::new());
    };
    let to_configuration = match &ext.to_configuration {
        Some(raw) => Some(
            swx::TargetExtendedSettings::parse_to_configuration(raw)
                .map_err(|e| VijeoError::invalid("extended.to_configuration", e))?,
        ),
        None => None,
    };
    let control_time_slice = match &ext.control_time_slice {
        Some(raw) => Some(
            swx::TargetExtendedSettings::parse_control_time_slice(raw)
                .map_err(|e| VijeoError::invalid("extended.control_time_slice", e))?,
        ),
        None => None,
    };
    let download_method = match &ext.download_method {
        Some(raw) => Some(
            swx::TargetExtendedSettings::parse_download_method(raw)
                .map_err(|e| VijeoError::invalid("extended.download_method", e))?,
        ),
        None => None,
    };
    let edits = swx::TargetExtendedSettingsEdits {
        buzzer_enabled: ext.buzzer_enabled,
        startup_delay_seconds: ext.startup_delay_seconds,
        code_project_integrity_enabled: ext.code_project_integrity_enabled,
        to_configuration,
        control_time_slice,
        download_method,
        include_editor_project: ext.include_editor_project,
        preserve_generated_data: ext.preserve_generated_data,
        set_ip_at_runtime: ext.set_ip_at_runtime,
        allow_ftp_at_runtime: ext.allow_ftp_at_runtime,
        target_host_name: ext.target_host_name.clone(),
        web_server_enabled: ext.web_server_enabled,
        web_server_port: ext.web_server_port,
        file_browser_enabled: ext.file_browser_enabled,
        webgate_enabled: ext.webgate_enabled,
        webgate_initial_panel_id: ext.webgate_initial_panel_id,
        webgate_inactivity_timeout_min: ext.webgate_inactivity_timeout_min,
        data_sharing_enabled: ext.data_sharing_enabled,
        data_sharing_port: ext.data_sharing_port,
        remote_display_enabled: ext.remote_display_enabled,
        remote_view_only: ext.remote_view_only,
        target_discovery_enabled: ext.target_discovery_enabled,
    };
    if edits.is_empty() {
        return Ok(Vec::new());
    }
    swx::edit_target_extended_settings_in_cfb(cfb, &t.storage, &edits)
}

pub(super) fn apply_secondary_target_settings(
    cfb: &mut Cfb,
    t: &TargetConfig,
    changes: &ExtendedTargetConfigChanges,
) -> VijeoResult<Vec<ConfigChange>> {
    let Some(sec) = &changes.secondary else {
        return Ok(Vec::new());
    };
    let user_application_location = match &sec.user_application_location {
        Some(raw) => Some(
            swx::TargetSecondarySettings::parse_data_location(raw)
                .map_err(|e| VijeoError::invalid("secondary.user_application_location", e))?,
        ),
        None => None,
    };
    let web_server_files_location = match &sec.web_server_files_location {
        Some(raw) => Some(
            swx::TargetSecondarySettings::parse_data_location(raw)
                .map_err(|e| VijeoError::invalid("secondary.web_server_files_location", e))?,
        ),
        None => None,
    };
    let runtime_data_location = match &sec.runtime_data_location {
        Some(raw) => Some(
            swx::TargetSecondarySettings::parse_data_location(raw)
                .map_err(|e| VijeoError::invalid("secondary.runtime_data_location", e))?,
        ),
        None => None,
    };
    let edits = swx::TargetSecondarySettingsEdits {
        eth1_dhcp_enabled: sec.eth1_dhcp_enabled,
        eth1_dhcp_host_name: sec.eth1_dhcp_host_name.clone(),
        eth1_dns_server: sec.eth1_dns_server.clone(),
        eth2_dhcp_enabled: sec.eth2_dhcp_enabled,
        eth2_dhcp_host_name: sec.eth2_dhcp_host_name.clone(),
        eth2_dns_server: sec.eth2_dns_server.clone(),
        user_application_location,
        web_server_files_location,
        runtime_data_location,
        secondary_drive: sec.secondary_drive.clone(),
        optional_drive: sec.optional_drive.clone(),
        sram_data_flush_rate_ms: sec.sram_data_flush_rate_ms,
        low_space_notification_size: sec.low_space_notification_size,
        discard_queued_writes: sec.discard_queued_writes,
        disable_key_control: sec.disable_key_control,
        hide_mouse_cursor: sec.hide_mouse_cursor,
        runtime_always_on_top: sec.runtime_always_on_top,
        vjda_port: sec.vjda_port,
        remote_save_password: sec.remote_save_password,
    };
    if edits.is_empty() {
        return Ok(Vec::new());
    }
    let lines = swx::edit_target_secondary_settings_in_cfb(cfb, &t.storage, &edits)?;
    Ok(lines
        .into_iter()
        .map(|line| {
            let (field, after) = match line.split_once(':') {
                Some((f, v)) => (f.trim().to_owned(), v.trim().to_owned()),
                None => ("secondary".to_owned(), line),
            };
            ConfigChange { item: "secondary".into(), field, before: None, after }
        })
        .collect())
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

pub(super) fn apply_alarm_group_edit_on_cfb(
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
            let changes_log = vec![format!("edited alarm group '{}' → '{}'", name, info.name)];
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

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_equipment_add_on_cfb(
    cfb: &mut Cfb,
    t: &TargetConfig,
    driver: &str,
    name: &str,
    clone_from: Option<&str>,
    protocol_id: Option<&str>,
    config_overrides: &BTreeMap<String, String>,
    ip_address: Option<&str>,
    port: Option<u16>,
    unit_id: Option<u8>,
    scan_group_name: Option<&str>,
    scan_mode: Option<ScanRateMode>,
    scan_interval: Option<&str>,
    scan_rate_ms: Option<u32>,
) -> VijeoResult<swx::OfflineEquipmentAddResult> {
    let drv_match = t.drivers.iter().find(|d| d.name.eq_ignore_ascii_case(driver.trim()));
    let is_legacy_modbus_tcp = drv_match
        .is_some_and(|d| d.driver_id.as_deref() == Some("Schneider_Modbus_PDL_TCP") && !d.equipment.is_empty());
    let use_multi_driver = protocol_id.is_some() || !config_overrides.is_empty() || !is_legacy_modbus_tcp;
    if use_multi_driver {
        let mut overrides = config_overrides.clone();
        if let Some(ip) = ip_address.map(str::trim).filter(|s| !s.is_empty()) {
            if !overrides.keys().any(|k| k.eq_ignore_ascii_case("ip") || k.eq_ignore_ascii_case("ip_address")) {
                overrides.insert("ip_address".into(), ip.to_owned());
            }
        }
        if let Some(p) = port {
            if !overrides.keys().any(|k| k.eq_ignore_ascii_case("port")) {
                overrides.insert("port".into(), p.to_string());
            }
        }
        if let Some(u) = unit_id {
            if !overrides.keys().any(|k| k.eq_ignore_ascii_case("unit_id") || k.eq_ignore_ascii_case("unit")) {
                overrides.insert("unit_id".into(), u.to_string());
            }
        }
        let multi_req = swx::MultiDriverEquipmentAdd {
            driver: driver.to_owned(),
            name: name.to_owned(),
            clone_from: clone_from.map(str::to_owned),
            protocol_id: protocol_id.map(str::to_owned),
            config_overrides: overrides,
            scan_group_name: scan_group_name.map(str::to_owned),
            scan_mode,
            scan_interval: scan_interval.map(str::to_owned),
            scan_rate_ms,
        };
        // Note: `add_equipment_multi_driver` already syncs TagDatabase block 4010; do NOT double-sync.
        swx::add_equipment_multi_driver(cfb, &t.storage, &multi_req)
    } else {
        let resolved_rate = resolve_scan_rate_ms(scan_mode, scan_interval, scan_rate_ms)?;
        let swx_req = swx::OfflineEquipmentAdd {
            driver: driver.to_owned(),
            name: name.to_owned(),
            clone_from: clone_from.map(str::to_owned),
            ip_address: ip_address.map(str::to_owned),
            port,
            unit_id,
            scan_group_name: scan_group_name.map(str::to_owned),
            scan_rate_ms: resolved_rate,
        };
        let added = swx::add_equipment_offline(cfb, &t.storage, &swx_req)?;
        let explicit_sg = scan_group_name.map(str::trim).filter(|s| !s.is_empty());
        let tagdb_sg_name = explicit_sg.unwrap_or(&added.equipment.name);
        sync_scan_group_to_tagdb(cfb, &t.name, added.ns_scan_group_id, tagdb_sg_name)?;
        Ok(added)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_scangroup_edit_on_cfb(
    cfb: &mut Cfb,
    t: &TargetConfig,
    op: ScanGroupOp,
    driver: Option<&str>,
    equipment: Option<&str>,
    scan_group: Option<&str>,
    name: Option<&str>,
    clone_from: Option<&str>,
    new_name: Option<&str>,
    scan_mode: Option<ScanRateMode>,
    scan_interval: Option<&str>,
    scan_rate_ms: Option<u32>,
    force: bool,
    notes: &mut Vec<String>,
) -> VijeoResult<(String, String, ScanGroupInfo, Vec<ConfigChange>)> {
    match op {
        ScanGroupOp::Edit => {
            let resolved_rate = resolve_scan_rate_ms(scan_mode, scan_interval, scan_rate_ms)?;
            let sg_query = scan_group.or(name);
            let (drv_name, drv_storage, eq_name, eq_storage, resolved_sg) =
                resolve_scan_group_location(cfb, t, driver, equipment, sg_query)?;
            let swx_changes = swx::ScanGroupChanges { new_name: new_name.map(str::to_owned), scan_rate_ms: resolved_rate };
            let changes = swx::edit_scan_group(cfb, &t.storage, &drv_storage, &eq_storage, &resolved_sg, &swx_changes)?;
            if let Some(nn) = new_name.map(str::trim).filter(|s| !s.is_empty()) {
                if !resolved_sg.eq_ignore_ascii_case(nn) || resolved_sg != nn {
                    sync_scan_group_rename_in_tagdb(cfb, &t.name, &resolved_sg, nn)?;
                }
            }
            let final_name = new_name.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&resolved_sg);
            let updated_sg = swx::read_scan_groups(cfb, &t.storage, &drv_storage, &eq_storage)?
                .into_iter()
                .find(|sg| sg.name.eq_ignore_ascii_case(final_name))
                .map(map_scan_group)
                .ok_or_else(|| VijeoError::Internal(format!("scan group \"{final_name}\" was not found after editing")))?;
            Ok((drv_name, eq_name, updated_sg, changes))
        }
        ScanGroupOp::Add => {
            let eq = equipment
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| VijeoError::invalid("equipment", "`equipment` is required for scan group add"))?;
            let sg_name = name
                .or(new_name)
                .or(scan_group)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| VijeoError::invalid("name", "`name` (or `new_name`) is required for scan group add"))?;
            let add_req = swx::OfflineScanGroupAdd {
                driver: driver.map(str::to_owned),
                equipment: eq.to_owned(),
                name: sg_name.to_owned(),
                clone_from: clone_from.map(str::to_owned),
                scan_mode,
                scan_interval: scan_interval.map(str::to_owned),
                scan_rate_ms,
            };
            let added = swx::add_scan_group_offline(cfb, &t.storage, &add_req)?;
            if let Some(cf) = &added.cloned_from {
                notes.push(format!("cloned DeviceProperties from '{cf}'"));
            }
            let sg_info = map_scan_group(added.scan_group);
            let change = ConfigChange {
                item: format!("{}/{}", added.driver, added.equipment),
                field: "scan_group_add".into(),
                before: None,
                after: sg_info.name.clone(),
            };
            Ok((added.driver, added.equipment, sg_info, vec![change]))
        }
        ScanGroupOp::Delete => {
            if force {
                notes.push("note: Vijeo refuses deleting the last scan group on an equipment or one referenced by variables even with force=true".into());
            }
            let sg_query = scan_group.or(name);
            let (drv_name, _, eq_name, _, resolved_sg) = resolve_scan_group_location(cfb, t, driver, equipment, sg_query)?;
            let deleted = swx::delete_scan_group_offline(cfb, &t.storage, Some(&drv_name), &eq_name, &resolved_sg)?;
            let sg_info = ScanGroupInfo::from_raw(deleted.scan_group.clone(), deleted.storage, None, None);
            let change = ConfigChange {
                item: format!("{}/{}", deleted.driver, deleted.equipment),
                field: "scan_group_delete".into(),
                before: Some(deleted.scan_group),
                after: String::new(),
            };
            Ok((deleted.driver, deleted.equipment, sg_info, vec![change]))
        }
    }
}

pub(super) struct DriverEditOutcome {
    pub driver: String,
    pub manufacturer: Option<String>,
    pub driver_id: Option<String>,
    pub storage: String,
    pub equipments: Vec<String>,
    pub scan_groups: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_driver_edit_on_cfb(
    cfb: &mut Cfb,
    t: &TargetConfig,
    op: DriverEditOp,
    driver: Option<&str>,
    family: Option<&str>,
    force: bool,
    from_vdz: Option<&Path>,
    source_target: Option<&str>,
    source_driver: Option<&str>,
    new_name: Option<&str>,
    include_equipments: bool,
    equipment_name_prefix: Option<&str>,
    driver_config_overrides: &BTreeMap<String, Option<String>>,
) -> VijeoResult<DriverEditOutcome> {
    match op {
        DriverEditOp::Add => {
            let fam = family
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| VijeoError::invalid("family", "`family` is required for driver add (e.g. 'modbus_tcp', 'modbus_rtu', 'somachine')"))?;
            let req = swx::OfflineDriverAdd {
                family: fam.to_owned(),
                name: new_name.or(driver).map(str::to_owned),
                driver_config_overrides: driver_config_overrides.clone(),
            };
            let added = swx::add_driver_offline(cfb, &t.storage, &req)?;
            Ok(DriverEditOutcome {
                driver: added.driver,
                manufacturer: Some(added.manufacturer),
                driver_id: Some(added.driver_id),
                storage: added.storage,
                equipments: Vec::new(),
                scan_groups: Vec::new(),
            })
        }
        DriverEditOp::Delete => {
            let drv = driver
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| VijeoError::invalid("driver", "`driver` is required for driver delete"))?;
            let deleted = swx::delete_driver_offline(cfb, &t.storage, drv, force)?;
            Ok(DriverEditOutcome {
                driver: deleted.driver,
                manufacturer: None,
                driver_id: Some(deleted.driver_id),
                storage: deleted.storage,
                equipments: deleted.removed_equipments,
                scan_groups: deleted.removed_scan_groups,
            })
        }
        DriverEditOp::Import => {
            let src_path = from_vdz.ok_or_else(|| VijeoError::invalid("from_vdz", "`from_vdz` is required for driver import"))?;
            check_vdz_or_swx_input("from_vdz", src_path)?;
            let is_swx = src_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("swxcf"));
            let mut src_cfb = if is_swx { swx::open_swx(src_path)? } else { swx::open_vdz(src_path)? };
            let src_target_storage = match source_target.map(str::trim).filter(|s| !s.is_empty()) {
                Some(q) => {
                    let src_targets = swx::read_targets(&mut src_cfb, None);
                    let found = src_targets
                        .iter()
                        .find(|st| st.name.eq_ignore_ascii_case(q) || st.storage.eq_ignore_ascii_case(q))
                        .ok_or_else(|| {
                            let avail: Vec<&str> = src_targets.iter().map(|st| st.name.as_str()).collect();
                            VijeoError::invalid(
                                "source_target",
                                format!("source target '{q}' not found in {} (available: {})", src_path.display(), avail.join(", ")),
                            )
                        })?;
                    Some(found.storage.clone())
                }
                None => None,
            };
            let import_req = swx::OfflineDriverImport {
                source_target_storage: src_target_storage,
                source_driver: source_driver.map(str::to_owned),
                new_name: new_name.map(str::to_owned),
                include_equipments,
                equipment_name_prefix: equipment_name_prefix.map(str::to_owned),
                driver_config_overrides: driver_config_overrides.clone(),
            };
            let imported = swx::import_driver_from_cfb(cfb, &t.storage, &mut src_cfb, &import_req)?;
            Ok(DriverEditOutcome {
                driver: imported.driver,
                manufacturer: Some(imported.manufacturer),
                driver_id: Some(imported.driver_id),
                storage: imported.storage,
                equipments: imported.imported_equipments,
                scan_groups: imported.imported_scan_groups,
            })
        }
    }
}

pub(super) fn resolve_plc_dialog_table_op(
    explicit: Option<PlcDialogTableOp>,
    equipment: Option<&str>,
    has_edits: bool,
) -> PlcDialogTableOp {
    if let Some(op) = explicit {
        return op;
    }
    if has_edits {
        PlcDialogTableOp::Edit
    } else if equipment.is_some_and(|e| !e.trim().is_empty()) {
        PlcDialogTableOp::Read
    } else {
        PlcDialogTableOp::List
    }
}

fn map_plc_dialog_table(cfg: swx::PlcDialogTableConfig) -> PlcDialogTableInfo {
    PlcDialogTableInfo {
        driver: cfg.driver,
        driver_storage: cfg.driver_storage,
        equipment: cfg.equipment,
        equipment_storage: cfg.equipment_storage,
        enabled: cfg.enabled,
        start_address: cfg.start_address,
        read_address: cfg.read_address,
        cycle_time_ms: cfg.cycle_time_ms,
        alarm_group_id: cfg.alarm_group_id,
        alarm_group_name: cfg.alarm_group_name,
        plc_time_format: cfg.plc_time_format.as_str().to_owned(),
        hmi_time_format: cfg.hmi_time_format.as_str().to_owned(),
        function_ids: cfg.function_ids,
        functions: cfg.functions,
        alarm_table_size: cfg.alarm_table_size,
        free_format_print_table_size: cfg.free_format_print_table_size,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_plc_dialog_table_on_cfb(
    cfb: &mut Cfb,
    t: &TargetConfig,
    op: PlcDialogTableOp,
    driver: Option<&str>,
    equipment: Option<&str>,
    enabled: Option<bool>,
    start_address: Option<&str>,
    read_address: Option<&str>,
    cycle_time_ms: Option<u32>,
    alarm_group_name: Option<&str>,
    alarm_group_id: Option<u32>,
    plc_time_format: Option<&str>,
    hmi_time_format: Option<&str>,
    functions: Option<&[String]>,
    add_functions: &[String],
    remove_functions: &[String],
    alarm_table_size: Option<i16>,
    free_format_print_table_size: Option<i16>,
) -> VijeoResult<(Vec<PlcDialogTableInfo>, Option<PlcDialogTableInfo>, Vec<ConfigChange>)> {
    match op {
        PlcDialogTableOp::List => {
            let list = swx::list_plc_dialog_tables(cfb, &t.storage)?
                .into_iter()
                .map(map_plc_dialog_table)
                .collect();
            Ok((list, None, Vec::new()))
        }
        PlcDialogTableOp::Read => {
            let eq = equipment
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| VijeoError::invalid("equipment", "`equipment` is required for plc_dialog_table read"))?;
            let cfg = map_plc_dialog_table(swx::read_plc_dialog_table(cfb, &t.storage, driver, eq)?);
            Ok((vec![cfg.clone()], Some(cfg), Vec::new()))
        }
        PlcDialogTableOp::Edit => {
            let eq = equipment
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| VijeoError::invalid("equipment", "`equipment` is required for plc_dialog_table edit"))?;
            let plc_fmt = match plc_time_format {
                Some(raw) => Some(
                    swx::DialogTimeFormat::parse_str(raw)
                        .map_err(|e| VijeoError::invalid("plc_time_format", e))?,
                ),
                None => None,
            };
            let hmi_fmt = match hmi_time_format {
                Some(raw) => Some(
                    swx::DialogTimeFormat::parse_str(raw)
                        .map_err(|e| VijeoError::invalid("hmi_time_format", e))?,
                ),
                None => None,
            };
            let changes = swx::PlcDialogTableChanges {
                enabled,
                start_address: start_address.map(str::to_owned),
                read_address: read_address.map(str::to_owned),
                cycle_time_ms,
                alarm_group_name: alarm_group_name.map(str::to_owned),
                alarm_group_id,
                plc_time_format: plc_fmt,
                hmi_time_format: hmi_fmt,
                functions: functions.map(<[String]>::to_vec),
                add_functions: add_functions.to_vec(),
                remove_functions: remove_functions.to_vec(),
                alarm_table_size,
                free_format_print_table_size,
            };
            let (cfg, log) = swx::edit_plc_dialog_table(cfb, &t.storage, driver, eq, &changes)?;
            let info = map_plc_dialog_table(cfg);
            Ok((vec![info.clone()], Some(info), log))
        }
    }
}

pub(super) fn resolve_clone_source_target(vdz_bytes: &[u8], requested: Option<&str>) -> VijeoResult<String> {
    if let Some(t) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(t.to_owned());
    }
    let details = swx::list_targets_detailed(vdz_bytes)?;
    match details.as_slice() {
        [only] => Ok(only.name.clone()),
        [] => Err(VijeoError::Refused("the project contains no targets".into())),
        many => {
            let names: Vec<&str> = many.iter().map(|t| t.name.as_str()).collect();
            Err(VijeoError::invalid(
                "target",
                format!("the project has {} targets ({}): specify `target` / `source_target` to clone", many.len(), names.join(", ")),
            ))
        }
    }
}

fn map_target_detail(d: swx::TargetDetail) -> TargetDetailInfo {
    TargetDetailInfo {
        storage: d.storage,
        name: d.name,
        target_id: d.target_id,
        target_guid: d.target_guid,
        ns_name_id: d.ns_name_id,
        ns_root_group: d.ns_root_group,
        component_ids: d.component_ids,
        family: d.family,
        model: d.model,
        resolution: d.resolution,
        download_ip: d.download_ip,
        data_files_backup_dir: d.data_files_backup_dir,
        data_files_count: d.data_files_count,
    }
}

fn map_clone_target_outcome(o: swx::CloneTargetOutcome) -> CloneTargetInfo {
    CloneTargetInfo {
        source_name: o.source_name,
        source_storage: o.source_storage,
        source_target_id: o.source_target_id,
        new_name: o.new_name,
        new_storage: o.new_storage,
        new_target_id: o.new_target_id,
        new_component_ids: o.new_component_ids,
        copied_streams: o.copied_streams,
        remapped_ns_ids: o.remapped_ns_ids,
        copied_backup_entries: o.copied_backup_entries,
        model_changes: o.model_changes,
    }
}

fn map_delete_target_outcome(o: swx::DeleteTargetOutcome) -> DeleteTargetInfo {
    DeleteTargetInfo {
        deleted_name: o.deleted_name,
        deleted_storage: o.deleted_storage,
        deleted_target_id: o.deleted_target_id,
        removed_streams: o.removed_streams,
        removed_backup_entries: o.removed_backup_entries,
        remaining_targets: o.remaining_targets,
    }
}

pub(super) fn build_panel_props_edit_changes(
    back_color: Option<&str>,
    description: Option<&str>,
    security_group: Option<&str>,
    publish_to_webgate: Option<bool>,
    publish_to: Option<&str>,
    panel_id: Option<u32>,
) -> VijeoResult<screens::PanelPropsEditChanges> {
    let parsed_color = match back_color {
        Some(raw) => Some(screens::parse_rrggbb_to_colorref(raw).map_err(|e| VijeoError::invalid("back_color", e))?),
        None => None,
    };
    let parsed_pub = match publish_to {
        Some(raw) => Some(screens::parse_publish_to(raw).map_err(|e| VijeoError::invalid("publish_to", e))?),
        None => None,
    };
    Ok(screens::PanelPropsEditChanges {
        back_color: parsed_color,
        description: description.map(str::to_owned),
        security_group: security_group.map(str::to_owned),
        publish_to_webgate,
        publish_to: parsed_pub,
        panel_id,
    })
}

pub(super) fn resolve_src_vdz_target_index(src_vdz: &Path, target: Option<&str>, field: &str) -> VijeoResult<usize> {
    let is_swx = src_vdz.extension().is_some_and(|e| e.eq_ignore_ascii_case("swxcf"));
    let mut src_cfb = if is_swx { swx::open_swx(src_vdz)? } else { swx::open_vdz(src_vdz)? };
    let src_names = swx::target_names(&mut src_cfb).unwrap_or_default();
    if src_names.is_empty() {
        return Err(VijeoError::invalid(field, format!("source file {} contains no targets", src_vdz.display())));
    }
    target_index(&src_names, target)
}

pub(super) fn insert_panel_items_offline(
    cfb: &mut Cfb,
    k: usize,
    group: Option<&str>,
    panel: &str,
    items: &[PanelInsertItem],
    frame_dir: Option<&Path>,
    dry_run: bool,
) -> VijeoResult<panel_ops::OfflinePanelInsertResult> {
    let has_media_or_cross = items.iter().any(|it| {
        it.image_path.is_some()
            || it.from_vdz.is_some()
            || it.create.as_ref().is_some_and(|c| matches!(c, NewObject::MessageDisplay { .. } | NewObject::ImageDisplay { .. }))
    });
    if !has_media_or_cross {
        return panel_ops::insert_panel_offline(cfb, k, group, panel, items, frame_dir, dry_run)
            .map_err(|e| VijeoError::invalid("items", e));
    }

    let mut all_changes = Vec::new();
    let mut all_warnings = Vec::new();
    let mut all_notes = Vec::new();
    let mut last_screen = None;
    let mut last_objects = Vec::new();

    // When `dry_run` is true and there are multiple items, execute on the caller's disposable
    // in-memory CFB copy so name collisions and combined object lists are accurately validated
    // across items; the caller never writes to disk on `dry_run`.
    let step_dry_run = dry_run && items.len() == 1;

    for (i, item) in items.iter().enumerate() {
        let field = format!("items[{i}]");
        let res = if let Some(mut spec) = item.create.as_ref().and_then(widgets::build::native_list_spec_from_new_object) {
            if item.image_path.is_some()
                || item.toolchest.is_some()
                || item.from_panel.is_some()
                || item.from_vdz.is_some()
                || item.object.is_some()
                || !item.objects.is_empty()
            {
                return Err(VijeoError::invalid(
                    &field,
                    "`create` (message_display/image_display) cannot be combined with `image_path`, `toolchest`, `from_panel`, or `from_vdz`",
                ));
            }
            if !item.properties.is_empty() || !item.replace.is_empty() {
                return Err(VijeoError::invalid(&field, "`properties` and `replace` do not apply with `create`"));
            }
            if spec.visibility.is_none() {
                spec.visibility = item.visibility.clone();
            }
            let nl = panel_ops::OfflineNativeListInsert {
                spec,
                x: item.x,
                y: item.y,
                width: item.width,
                height: item.height,
                name: item.name.clone(),
            };
            panel_ops::insert_native_lists_offline(cfb, k, group, panel, &[nl], step_dry_run)
                .map_err(|e| VijeoError::invalid(&field, e))?
        } else if let Some(img_path) = &item.image_path {
            if item.create.is_some()
                || item.toolchest.is_some()
                || item.from_panel.is_some()
                || item.from_vdz.is_some()
                || item.object.is_some()
                || !item.objects.is_empty()
            {
                return Err(VijeoError::invalid(
                    &field,
                    "`image_path` cannot be combined with `create`, `toolchest`, `from_panel`, or `from_vdz`",
                ));
            }
            if !item.properties.is_empty() || !item.replace.is_empty() {
                return Err(VijeoError::invalid(&field, "`properties` and `replace` do not apply with `image_path`"));
            }
            if !img_path.is_file() {
                return Err(VijeoError::invalid(
                    format!("{field}.image_path"),
                    format!("image file does not exist: {}", img_path.display()),
                ));
            }
            panel_ops::insert_image_offline(
                cfb,
                k,
                group,
                panel,
                img_path,
                item.name.as_deref(),
                item.x,
                item.y,
                item.width,
                item.height,
                step_dry_run,
            )
            .map_err(|e| VijeoError::invalid(&field, e))?
        } else if let Some(src_vdz) = &item.from_vdz {
            if item.create.is_some() || item.toolchest.is_some() {
                return Err(VijeoError::invalid(
                    &field,
                    "`from_vdz` cannot be combined with `create` or `toolchest`",
                ));
            }
            if item.width.is_some() || item.height.is_some() {
                return Err(VijeoError::invalid(&field, "`width` and `height` do not apply with `from_vdz`"));
            }
            if !item.properties.is_empty() {
                return Err(VijeoError::invalid(&field, "`properties` does not apply with `from_vdz`"));
            }
            check_vdz_or_swx_input(&format!("{field}.from_vdz"), src_vdz)?;
            let src_panel = item
                .from_panel
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| VijeoError::invalid(format!("{field}.from_panel"), "`from_panel` is required with `from_vdz`"))?;
            let src_k = resolve_src_vdz_target_index(src_vdz, item.from_vdz_target.as_deref(), &format!("{field}.from_vdz_target"))?;
            let mut obj_paths: Vec<String> = Vec::new();
            if let Some(o) = item.object.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                obj_paths.push(o.to_owned());
            }
            for o in &item.objects {
                let t = o.trim();
                if !t.is_empty() {
                    obj_paths.push(t.to_owned());
                }
            }
            let replacements: Vec<(String, String)> = item.replace.iter().map(|r| (r.old.clone(), r.new.clone())).collect();
            let offset = (item.x != 0 || item.y != 0).then_some((item.x, item.y));
            let opts = panel_ops::CrossVdzCopyOptions {
                src_vdz_path: src_vdz,
                src_target_index: src_k,
                src_group: item.from_vdz_group.as_deref(),
                src_panel,
                object_paths: &obj_paths,
                replacements: &replacements,
                offset,
                dry_run: step_dry_run,
            };
            panel_ops::copy_objects_from_vdz(cfb, k, group, panel, &opts).map_err(|e| VijeoError::invalid(&field, e))?
        } else {
            panel_ops::insert_panel_offline(cfb, k, group, panel, std::slice::from_ref(item), frame_dir, step_dry_run)
                .map_err(|e| VijeoError::invalid(&field, e))?
        };
        all_changes.extend(res.changes);
        all_warnings.extend(res.warnings);
        all_notes.extend(res.notes);
        last_screen = Some(res.screen);
        last_objects = res.objects;
    }

    let screen = last_screen.ok_or_else(|| VijeoError::invalid("items", "nothing to insert"))?;
    Ok(panel_ops::OfflinePanelInsertResult {
        screen,
        applied: !dry_run,
        changes: all_changes,
        objects: last_objects,
        warnings: all_warnings,
        notes: all_notes,
    })
}

pub(super) fn map_language_infos(items: Vec<langdb::LanguageInfo>) -> Vec<LanguageInfo> {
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

pub(super) fn apply_language_edit_ops_on_cfb(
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
                changes.push(format!("renamed language \"{language}\" → \"{new_name}\""));
            }
            LanguageEditOp::SetInitial { language } => {
                let name = lang.set_initial_language(language).map_err(|e| VijeoError::invalid(&field, e))?;
                changes.push(format!("set initial language → \"{name}\""));
            }
            LanguageEditOp::SetActive { language } => {
                let name = lang.set_active_language(language).map_err(|e| VijeoError::invalid(&field, e))?;
                changes.push(format!("set active language → \"{name}\""));
            }
            LanguageEditOp::SetDefaultFont { language, properties } => {
                let summary = lang
                    .set_language_default_font(language, properties)
                    .map_err(|e| VijeoError::invalid(&field, e))?;
                changes.push(format!("set default font of \"{language}\" → {summary}"));
            }
            LanguageEditOp::ImportTranslations { rows } => {
                let import_rows: Vec<langdb::TranslationImportRow> = rows
                    .iter()
                    .map(|r| langdb::TranslationImportRow { string_id: r.string_id, texts: r.texts.clone() })
                    .collect();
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

fn map_action_trigger(t: &ActionTriggerSpec) -> actions::ActionTriggerSpec {
    match t {
        ActionTriggerSpec::Periodic { frequency, scheduling } => actions::ActionTriggerSpec::Periodic { frequency: *frequency, scheduling: scheduling.clone() },
        ActionTriggerSpec::WhileOpen { frequency, scheduling } => actions::ActionTriggerSpec::WhileOpen { frequency: *frequency, scheduling: scheduling.clone() },
        ActionTriggerSpec::Scheduled { schedule_kind, hour, minute, repeat_minutes, days_mask } => actions::ActionTriggerSpec::Scheduled {
            schedule_kind: schedule_kind.clone(),
            hour: *hour,
            minute: *minute,
            repeat_minutes: *repeat_minutes,
            days_mask: *days_mask,
        },
        ActionTriggerSpec::Conditional { variable, condition } => actions::ActionTriggerSpec::Conditional { variable: variable.clone(), condition: condition.clone() },
        ActionTriggerSpec::Event { event } => actions::ActionTriggerSpec::Event { event: event.clone() },
        ActionTriggerSpec::VariableAlarm { variable, condition } => actions::ActionTriggerSpec::VariableAlarm { variable: variable.clone(), condition: condition.clone() },
        ActionTriggerSpec::AlarmGroup { group_id, group_name, condition } => {
            actions::ActionTriggerSpec::AlarmGroup { group_id: *group_id, group_name: group_name.clone(), condition: condition.clone() }
        }
    }
}

pub(super) fn map_action_edit_op(op: &ActionEditOp) -> actions::ActionEditOp {
    match op {
        ActionEditOp::AddGlobal { trigger, interlock, description, operations } => actions::ActionEditOp::AddGlobal {
            trigger: map_action_trigger(trigger),
            interlock: interlock.clone(),
            description: description.clone(),
            operations: operations.clone(),
        },
        ActionEditOp::UpdateGlobal { index, trigger, interlock, description, operations } => actions::ActionEditOp::UpdateGlobal {
            index: *index,
            trigger: trigger.as_ref().map(map_action_trigger),
            interlock: interlock.clone(),
            description: description.clone(),
            operations: operations.clone(),
        },
        ActionEditOp::DeleteGlobal { index } => actions::ActionEditOp::DeleteGlobal { index: *index },
        ActionEditOp::AddPanelAction { group, panel, trigger, interlock, description, operations } => actions::ActionEditOp::AddPanelAction {
            group: group.clone(),
            panel: panel.clone(),
            trigger: map_action_trigger(trigger),
            interlock: interlock.clone(),
            description: description.clone(),
            operations: operations.clone(),
        },
        ActionEditOp::UpdatePanelAction { group, panel, index, trigger, interlock, description, operations } => actions::ActionEditOp::UpdatePanelAction {
            group: group.clone(),
            panel: panel.clone(),
            index: *index,
            trigger: trigger.as_ref().map(map_action_trigger),
            interlock: interlock.clone(),
            description: description.clone(),
            operations: operations.clone(),
        },
        ActionEditOp::DeletePanelAction { group, panel, index } => {
            actions::ActionEditOp::DeletePanelAction { group: group.clone(), panel: panel.clone(), index: *index }
        }
    }
}

pub(super) fn select_single_target(targets: Vec<TargetConfig>, target: Option<&str>) -> VijeoResult<TargetConfig> {
    match target {
        Some(n) => Ok(select_target(targets, Some(n))?.remove(0)),
        None if targets.len() == 1 => Ok(targets.into_iter().next().unwrap()),
        None => {
            let names: Vec<&str> = targets.iter().map(|t| t.name.as_str()).collect();
            Err(VijeoError::invalid("target", format!("the project has {} targets ({}): specify which one", targets.len(), names.join(", "))))
        }
    }
}

fn enrich_scan_groups(cfb: &mut Cfb, targets: &mut [TargetConfig]) {
    for t in targets {
        for d in &mut t.drivers {
            for e in &mut d.equipment {
                if let Ok(sgs) = swx::read_scan_groups(cfb, &t.storage, &d.storage, &e.storage) {
                    e.scan_group_details = sgs.into_iter().map(map_scan_group).collect();
                }
            }
        }
    }
}

fn map_scan_group(sg: swx::ScanGroupConfig) -> ScanGroupInfo {
    ScanGroupInfo::from_raw(sg.name, sg.storage, sg.scan_rate_ms, sg.data_sharing)
}

impl Vd63Backend {
    /// Validates a `.SwxCF` in memory with 100% parity (static rules + `ExprMgr` + `ScriptEngine.dll`).
    pub(super) fn validate_cfb_offline(&self, cfb: &mut Cfb, target: Option<&str>) -> VijeoResult<BuildResult> {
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

    /// Validates the `.vdz` destination for an offline write and checks that no open project is using it.
    pub(super) fn prepare_vdz_write(&self, vdz: &Path, save_as: Option<&Path>, overwrite: bool) -> VijeoResult<(PathBuf, Vec<String>)> {
        let dest = match save_as {
            Some(s) => {
                let d = validate::vdz_path("save_as", s, &self.protected)?;
                if d.exists() && !same_path(&d, vdz) && !overwrite {
                    return Err(VijeoError::invalid("save_as", format!("{} already exists (use overwrite=true to replace it)", d.display())));
                }
                d
            }
            None => validate::vdz_path("path", vdz, &self.protected)?,
        };
        if !dest.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid("save_as", format!("parent directory of {} does not exist", dest.display())));
        }
        let mut notes = Vec::new();
        for i in self.pool.lock().unwrap_or_else(|e| e.into_inner()).map.values() {
            let Some(p) = i.path() else { continue };
            if same_path(&p, &dest) {
                return Err(VijeoError::Refused(format!(
                    "{} is open as project {}: save it if needed, close it with project_close, and reopen it afterwards",
                    dest.display(),
                    i.id
                )));
            }
            if same_path(&p, vdz) && i.unsaved.load(Ordering::SeqCst) {
                notes.push(format!("project {} (open on this .vdz) has unsaved changes that are not reflected in the output", i.id));
            }
        }
        Ok((dest, notes))
    }

    /// Replaces `.SwxCF` inside `src_vdz` by writing to a unique temp file first and verifying re-read.
    pub(super) fn write_modified_vdz(&self, src_vdz: &Path, dest: &Path, cfb: Cfb) -> VijeoResult<()> {
        self.write_modified_vdz_with_data_files(src_vdz, dest, cfb, &[])
    }

    /// Replaces `.SwxCF` and applies optional `DataFileOp` entries inside `src_vdz` atomically.
    pub(super) fn write_modified_vdz_with_data_files(
        &self,
        src_vdz: &Path,
        dest: &Path,
        cfb: Cfb,
        data_ops: &[vdz::DataFileOp],
    ) -> VijeoResult<()> {
        let tmp = unique_tmp_path(dest);
        let r = (|| {
            vdz::replace_swx_and_data_files(src_vdz, &tmp, &swx::into_bytes(cfb)?, data_ops)?;
            swx::open_vdz(&tmp)?;
            std::fs::rename(&tmp, dest).map_err(|e| VijeoError::io(dest, e))
        })();
        if r.is_err() {
            let _ = std::fs::remove_file(&tmp);
        } else {
            self.swx_cache.invalidate(dest);
        }
        r
    }

    /// Writes raw `.vdz` bytes to a unique temp file, verifies `swx::open_vdz`, and atomically renames to `dest`.
    pub(super) fn write_verified_vdz_bytes(&self, dest: &Path, vdz_bytes: &[u8]) -> VijeoResult<()> {
        let tmp = unique_tmp_path(dest);
        let r = (|| {
            std::fs::write(&tmp, vdz_bytes).map_err(|e| VijeoError::io(&tmp, e))?;
            swx::open_vdz(&tmp)?;
            std::fs::rename(&tmp, dest).map_err(|e| VijeoError::io(dest, e))
        })();
        if r.is_err() {
            let _ = std::fs::remove_file(&tmp);
        } else {
            self.swx_cache.invalidate(dest);
        }
        r
    }

    /// Resolves optional model parameters for `vdz_target_lifecycle` (`op: "clone"`) via catalog or explicit overrides.
    pub(super) fn resolve_clone_model_spec(&self, spec: &TargetLifecycleSpec) -> VijeoResult<Option<swx::CloneTargetModelSpec>> {
        let has_model_selector = spec.new_model.as_deref().is_some_and(|s| !s.trim().is_empty());
        let has_explicit_model = spec.model.as_deref().is_some_and(|s| !s.trim().is_empty());
        let has_explicit_family = spec.family.as_deref().is_some_and(|s| !s.trim().is_empty());
        let has_explicit_dims = spec.width.is_some() || spec.height.is_some();
        if !has_model_selector && !has_explicit_model && !has_explicit_family && !has_explicit_dims {
            return Ok(None);
        }
        let selector_str = spec
            .new_model
            .as_deref()
            .or(spec.model.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let (Some(fam), Some(mdl), Some(w), Some(h)) = (
            spec.family.as_deref().map(str::trim).filter(|s| !s.is_empty()),
            selector_str,
            spec.width,
            spec.height,
        ) {
            return Ok(Some(swx::CloneTargetModelSpec {
                family: fam.to_owned(),
                model: mdl.to_owned(),
                width: w,
                height: h,
                display_unit_index: spec.display_unit_index,
                color_mode: spec.color_mode,
            }));
        }
        let sel_model = selector_str.ok_or_else(|| {
            VijeoError::invalid("new_model", "specify `new_model` (or explicit `family`, `model`, `width`, `height`)")
        })?;
        let sel = ModelSelector {
            model: sel_model.to_owned(),
            display: spec.display.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
        };
        let cat = self.catalog.get().map_err(|_| {
            VijeoError::invalid(
                "new_model",
                "Vijeo TargetInfo catalog is not available in pure offline mode: specify explicit `family`, `model`, `width`, and `height`",
            )
        })?;
        let resolved = cat.resolve_migration_target(&sel)?;
        Ok(Some(swx::CloneTargetModelSpec {
            family: spec
                .family
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or(resolved.family),
            model: resolved.model,
            width: spec.width.unwrap_or(resolved.screen_width),
            height: spec.height.unwrap_or(resolved.screen_height),
            display_unit_index: spec.display_unit_index.or(Some(resolved.display_unit_index)),
            color_mode: spec.color_mode.or(resolved.color_mode),
        }))
    }

    /// Resolves target model parameters (from the Vijeo catalog when available, or explicit overrides)
    /// and updates `/Targets/<storage>/PrimaryTarget/Document` in-memory.
    pub(super) fn apply_target_migrate_on_cfb(
        &self,
        cfb: &mut Cfb,
        k: usize,
        model: &str,
        display: Option<&str>,
        family_override: Option<&str>,
        resolution_override: Option<&str>,
    ) -> VijeoResult<TargetMigrateOutcome> {
        let targets = swx::read_targets(cfb, None);
        let t = targets
            .get(k)
            .ok_or_else(|| VijeoError::TargetNotFound(format!("target index {k} not found")))?
            .clone();
        let doc_path = format!("/Targets/{}/PrimaryTarget/Document", t.storage);
        let doc = swx::stream(cfb, &doc_path)
            .ok_or_else(|| VijeoError::Internal(format!("target '{}' has no {doc_path}", t.name)))?;

        let sel = ModelSelector {
            model: model.trim().to_owned(),
            display: display.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
        };
        let (family, internal_model, hmi_type, width, height, display_unit_index, color_mode) =
            if let Ok(cat) = self.catalog.get() {
                let spec = cat.resolve_migration_target(&sel)?;
                let (w, h) = match resolution_override {
                    Some(r) => parse_res_str(r)?,
                    None => (spec.screen_width, spec.screen_height),
                };
                let fam = family_override
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or(spec.family);
                (fam, spec.model, spec.hmi_type, w, h, Some(spec.display_unit_index), spec.color_mode)
            } else {
                let fam = family_override
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        VijeoError::invalid(
                            "family",
                            "Vijeo TargetInfo catalog is not available in pure offline mode: specify explicit `family` and `resolution` (e.g. family=\"Target_HMIGTO\", resolution=\"320x240\")",
                        )
                    })?
                    .to_owned();
                let res_raw = resolution_override.ok_or_else(|| {
                    VijeoError::invalid(
                        "resolution",
                        "Vijeo TargetInfo catalog is not available in pure offline mode: specify explicit `resolution` (e.g. \"320x240\")",
                    )
                })?;
                let (w, h) = parse_res_str(res_raw)?;
                let m = sel.model.clone();
                (fam, m.clone(), m, w, h, None, None)
            };

        let (new_doc, changes) = swx::edit_target_model(
            &doc,
            &swx::TargetModelEdits {
                family: &family,
                model: &internal_model,
                width,
                height,
                display_unit_index,
                color_mode,
            },
        )
        .map_err(|e| VijeoError::invalid("model", e))?;
        if new_doc != doc {
            swx::write_stream(cfb, &doc_path, &new_doc)?;
        }
        Ok(TargetMigrateOutcome {
            before_family: t.family,
            after_family: family,
            before_model: t.model,
            after_model: internal_model,
            after_hmi_type: hmi_type,
            before_resolution: t.resolution,
            after_resolution: format!("{width}x{height}"),
            changes,
        })
    }

    fn open_vdz_or_swx(&self, path: &Path) -> VijeoResult<Cfb> {
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("swxcf")) {
            self.swx_cache.open_swx(path)
        } else {
            self.swx_cache.open_vdz(path)
        }
    }

    fn validate_safe_output_path(&self, field: &str, path: &Path, required_ext: Option<&str>, overwrite: bool) -> VijeoResult<PathBuf> {
        if let Some(ext) = required_ext {
            if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
                return Err(VijeoError::invalid(field, format!("must have extension .{ext}")));
            }
        }
        let dest = validate::output_dir(field, path, &self.protected)?;
        if !dest.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid(field, format!("parent directory of {} does not exist", dest.display())));
        }
        if dest.exists() && !overwrite {
            return Err(VijeoError::invalid(field, format!("{} already exists (use overwrite=true to replace it)", dest.display())));
        }
        Ok(dest)
    }

    fn write_atomic_bytes(dest: &Path, bytes: &[u8]) -> VijeoResult<()> {
        let tmp = unique_tmp_path(dest);
        let r = std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, dest));
        if let Err(e) = r {
            let _ = std::fs::remove_file(&tmp);
            return Err(VijeoError::io(dest, e));
        }
        Ok(())
    }

    fn render_cfb_panel(&self, cfb: &mut Cfb, opts: &PanelRenderOptions) -> VijeoResult<VdzPanelRenderResult> {
        let save_dest = match &opts.save_svg {
            Some(p) => Some(self.validate_safe_output_path("save_svg", p, Some("svg"), opts.overwrite)?),
            None => None,
        };
        let png_dest = match &opts.save_png {
            Some(p) => Some(self.validate_safe_output_path("save_png", p, Some("png"), opts.overwrite)?),
            None => None,
        };
        let names = swx::target_names(cfb).unwrap_or_default();
        let k = target_index(&names, opts.target.as_deref())?;
        let ropts = render::RenderOptions {
            width: opts.width,
            height: opts.height,
            show_labels: opts.show_labels,
            show_variables: opts.show_variables,
            show_grid: opts.show_grid,
            highlight_issues: opts.highlight_issues,
        };
        let rendered = render::render_panel_svg(cfb, k, opts.group.as_deref(), &opts.panel, self.catalog.get().ok(), &ropts)
            .map_err(|e| VijeoError::invalid("panel", e))?;
        let svg_bytes = rendered.svg.len();
        if let Some(dest) = &save_dest {
            Self::write_atomic_bytes(dest, rendered.svg.as_bytes())?;
        }
        let png_base64 = if png_dest.is_some() || opts.include_image {
            let png_bytes = crate::render_png::svg_to_png(&rendered.svg)
                .map_err(|e| VijeoError::Internal(format!("failed to rasterize PNG: {e}")))?;
            if let Some(dest) = &png_dest {
                Self::write_atomic_bytes(dest, &png_bytes)?;
            }
            opts.include_image
                .then(|| crate::render_png::encode_png_base64(&png_bytes))
        } else {
            None
        };
        let include_svg = opts
            .include_svg
            .unwrap_or(save_dest.is_none() && png_dest.is_none() && !opts.include_image);
        let layout_issues = rendered
            .layout_issues
            .into_iter()
            .map(|i| LayoutIssue { kind: i.kind, object: i.object, detail: i.detail })
            .collect();
        Ok(VdzPanelRenderResult {
            target: rendered.target,
            group: rendered.group,
            panel: rendered.panel,
            width: rendered.width,
            height: rendered.height,
            object_count: rendered.object_count,
            svg_bytes,
            saved_path: save_dest,
            png_path: png_dest,
            svg: include_svg.then_some(rendered.svg),
            png_base64,
            layout_issues,
        })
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

pub(super) fn map_validation_report(r: vdz_validate::ValidationReport) -> ValidationReport {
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

/// Variable database of the `.vdz` and its target names in creation order (matching their blocks in the database).
pub(super) fn open_tagdb(cfb: &mut Cfb) -> VijeoResult<(tagdb::TagDb, Vec<String>)> {
    let tag = swx::stream(cfb, "/Services/TagDatabase").ok_or_else(|| VijeoError::Internal("the .vdz does not contain Services/TagDatabase".into()))?;
    let ns = swx::stream(cfb, "/Services/NameServer").ok_or_else(|| VijeoError::Internal("the .vdz does not contain Services/NameServer".into()))?;
    let db = tagdb::TagDb::parse(tag, ns)?;
    let names = swx::target_names(cfb).unwrap_or_default();
    if names.len() != db.targets {
        return Err(VijeoError::Internal(format!("the variable database has {} target block(s) while the project has {} target(s)", db.targets, names.len())));
    }
    Ok((db, names))
}

/// Variables of `target` (or of all targets if `None`, each tagged with its target).
fn variables_of(cfb: &mut Cfb, target: Option<&str>, elements: bool, system: bool) -> VijeoResult<Vec<VariableInfo>> {
    let (mut db, names) = open_tagdb(cfb)?;
    let wanted: Vec<usize> = match target {
        Some(t) => vec![target_index(&names, Some(t))?],
        None => (0..names.len()).collect(),
    };
    let mut out = Vec::new();
    for k in wanted {
        db.select(k)?;
        load_messages(cfb, &mut db, k);
        out.extend(db.variables(&names[k], elements, system));
    }
    Ok(out)
}

/// Screens of `target` (or of all targets if `None`), read selectively from `.SwxCF`.
fn screens_of(cfb: &mut Cfb, target: Option<&str>) -> VijeoResult<Vec<ScreenInfo>> {
    let names = swx::target_names(cfb).unwrap_or_default();
    let wanted: Vec<usize> = match target {
        Some(t) => vec![target_index(&names, Some(t))?],
        None => (0..names.len()).collect(),
    };
    let mut out = Vec::new();
    for k in wanted {
        for s in screens::list_screens(cfb, k, true) {
            out.push(ScreenInfo {
                target: names[k].clone(),
                group: s.group.to_owned(),
                path: s.path(),
                name: s.name.clone(),
                number: s.id,
                panel_ref: (s.group == screens::BASE).then(|| format!("BP:\\{}", s.path())),
                window_number: s.window.as_ref().map(|w| w.1),
                window: s.window.map(|w| w.0),
                window_width: s.window_width,
                window_height: s.window_height,
                objects: s.objects,
            });
        }
    }
    Ok(out)
}

/// Global actions of `target` (or of all targets if `None`), read offline from `.SwxCF`.
pub(super) fn actions_of(cfb: &mut Cfb, target: Option<&str>) -> VijeoResult<Vec<ActionInfo>> {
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

/// Panel report and actions of `target` (or of all targets if `None`), read offline from `.SwxCF`.
pub(super) fn panel_reports_of(cfb: &mut Cfb, target: Option<&str>) -> VijeoResult<Vec<PanelReport>> {
    let names = swx::target_names(cfb).unwrap_or_default();
    let wanted: Vec<usize> = match target {
        Some(t) => vec![target_index(&names, Some(t))?],
        None => (0..names.len()).collect(),
    };
    let mut out = Vec::new();
    for k in wanted {
        let streams: BTreeMap<String, Vec<u8>> = vdz::target_streams_matching(cfb, k, |p| {
            let in_screens = p.contains("/WindowList/") || p.contains("/PopupWindowList/");
            if !in_screens {
                return false;
            }
            let name = p.rsplit('/').next().unwrap_or("");
            matches!(name, "WindowList" | "FolderList" | "WindowEditorProperties" | "WindowObject" | "PopupWindows" | "PageListProperties" | "ActionsManagerStream")
        })
        .into_iter()
        .collect();
        out.extend(actions::panel_reports(&streams, &names[k]));
    }
    Ok(out)
}

/// Variable cross-references for `target` (or for all targets if `None`).
fn usage_of(cfb: &mut Cfb, target: Option<&str>, system: bool) -> VijeoResult<VariableUsage> {
    let (mut db, names) = open_tagdb(cfb)?;
    let wanted: Vec<usize> = match target {
        Some(t) => vec![target_index(&names, Some(t))?],
        None => (0..names.len()).collect(),
    };
    let mut out = VariableUsage { references: Vec::new(), broken: Vec::new() };
    for k in wanted {
        db.select(k)?;
        let mut u = usage::scan(&db, &target_streams(cfb, k));
        let with_members: BTreeSet<String> = u.references.keys().filter_map(|n| n.rsplit_once('.')).map(|(p, _)| p.to_owned()).collect();
        for v in db.variables(&names[k], true, system) {
            let mut references: Vec<String> = u.references.remove(&v.name).map(|s| s.into_iter().collect()).unwrap_or_default();
            // A structure instance counts as used if any of its members is used (each member is listed separately).
            if references.is_empty() && with_members.contains(&v.name) && db.find_var(&v.name).is_some() {
                references.push(format!("(members of \"{}\")", v.name));
            }
            out.references.push(CrossReference { target: names[k].clone(), variable: v.name, references });
        }
        out.broken.extend(u.broken.into_iter().map(|b| BrokenLink { target: names[k].clone(), location: b.location, name: b.name, id: b.id }));
    }
    Ok(out)
}

/// Index of `target` among the project's targets (case-insensitive); if `None`, the only target.
pub(super) fn target_index(names: &[String], target: Option<&str>) -> VijeoResult<usize> {
    match target {
        Some(t) => names.iter().position(|n| n.eq_ignore_ascii_case(t.trim())).ok_or_else(|| VijeoError::TargetNotFound(t.to_owned())),
        None if names.len() == 1 => Ok(0),
        None => Err(VijeoError::invalid("target", format!("the project has {} targets ({}): specify which one", names.len(), names.join(", ")))),
    }
}

/// Variable database of the `.vdz` positioned on `target` (or the only target if `None`), plus its name.
pub(super) fn read_tagdb(cfb: &mut Cfb, target: Option<&str>) -> VijeoResult<(tagdb::TagDb, String)> {
    let (mut db, names) = open_tagdb(cfb)?;
    let k = target_index(&names, target)?;
    db.select(k)?;
    load_messages(cfb, &mut db, k);
    Ok((db, names[k].clone()))
}

/// Loads target `k`'s texts (alarm messages) into `db.messages`; leaves them empty if missing or unrecognized.
fn load_messages(cfb: &mut Cfb, db: &mut tagdb::TagDb, k: usize) {
    if let Some((_, Ok(t))) = langdb::load(cfb, k) {
        db.messages = t.texts();
    }
}

/// Streams of the `.vdz` scanned for variable references of target `k`: filters before reading bytes.
fn target_streams(cfb: &mut Cfb, k: usize) -> Vec<(String, Vec<u8>)> {
    vdz::target_streams_matching(cfb, k, |_| true)
}

fn settings_of(s: &VariableSettings) -> tagdb::Settings {
    tagdb::Settings {
        source: s.source.clone(),
        scan_group: s.scan_group.clone(),
        address: s.address.clone(),
        description: s.description.clone(),
        initial_value: s.initial_value.clone(),
        logging_group: s.logging_group.clone(),
        string_bytes: s.string_bytes,
    }
}

fn extra_settings_of(s: &VariableSettings) -> tagdb::ExtraSettings {
    tagdb::ExtraSettings {
        sharing: s.sharing.clone(),
        retentive: s.retentive,
        input_range: s.input_range.as_ref().map(|r| tagdb::InputRangeSpec { enabled: r.enabled, min: r.min, max: r.max }),
        data_scaling: s.data_scaling.as_ref().map(|d| tagdb::DataScalingSpec {
            enabled: d.enabled,
            raw_min: d.raw_min,
            raw_max: d.raw_max,
            scaled_min: d.scaled_min,
            scaled_max: d.scaled_max,
        }),
    }
}

fn has_extra_settings(e: &tagdb::ExtraSettings) -> bool {
    e.sharing.is_some() || e.retentive.is_some() || e.input_range.is_some() || e.data_scaling.is_some()
}

fn apply_alarm(db: &mut tagdb::TagDb, name: &str, a: &vijeo_core::AlarmSettings, lang: &mut langdb::LangTable) -> Result<String, String> {
    let is_numeric = db.find_var(name).is_some_and(|v| {
        let code = v.props.iter().find(|p| p.id == tagdb::prop::TYPE).and_then(tagdb::Prop::int);
        matches!(db.data_type_name(code).as_str(), "INT" | "UINT" | "DINT" | "UDINT" | "Integer" | "REAL")
    });
    if is_numeric {
        db.set_numeric_alarm(name, &numeric_alarm_of(a), lang)
    } else {
        db.set_alarm(name, &alarm_of(a), lang)
    }
}

fn alarm_of(a: &vijeo_core::AlarmSettings) -> tagdb::AlarmSettings {
    tagdb::AlarmSettings { enabled: a.enabled, message: a.message.clone(), trigger: a.trigger.clone(), severity: a.severity, group: a.group.clone() }
}

fn numeric_alarm_of(a: &vijeo_core::AlarmSettings) -> tagdb::NumericAlarmSettings {
    tagdb::NumericAlarmSettings {
        enabled: a.enabled,
        message: a.message.clone(),
        alarm_type: a.alarm_type.clone(),
        deadband: a.deadband,
        lolo: a.lolo,
        lo: a.lo,
        hi: a.hi,
        hihi: a.hihi,
        target: a.target,
        minor: a.minor,
        major: a.major,
        severity: a.severity,
        group: a.group.clone(),
    }
}

/// Does `set` specify anything besides the alarm?
fn has_plain_settings(s: &VariableSettings) -> bool {
    s.source.is_some() || s.scan_group.is_some() || s.address.is_some() || s.description.is_some() || s.initial_value.is_some() || s.logging_group.is_some() || s.string_bytes.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Vd63Factory;

    #[test]
    fn overview_file_returns_compact_summary_on_real_vdz() {
        let backend = Vd63Factory::create_offline(&BackendConfig::default()).expect("offline backend");
        let cfg = backend.config().expect("ConfigOps");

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
