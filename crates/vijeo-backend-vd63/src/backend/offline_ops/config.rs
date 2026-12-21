//! Offline ConfigOps implementation: target config read/edit, hardware migration, and target lifecycle.

use std::path::Path;

use vijeo_core::*;

use crate::{actions, swx, validator, vdz};

use crate::backend::cache::unique_tmp_path;
use crate::backend::{check_vdz_input, select_target, Cfb, Vd63Backend};

use super::{
    check_vdz_or_swx_input, collect_welcome_screen_data_ops, enrich_scan_groups,
    sync_equipment_renames_in_tagdb, target_index,
};

pub(in crate::backend) struct TargetMigrateOutcome {
    pub before_family: Option<String>,
    pub after_family: String,
    pub before_model: Option<String>,
    pub after_model: String,
    pub after_hmi_type: String,
    pub before_resolution: Option<String>,
    pub after_resolution: String,
    pub changes: Vec<String>,
}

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

    fn vdz_target_lifecycle(&self, req: &VdzTargetLifecycleRequest) -> VijeoResult<VdzTargetLifecycleResult> {
        self.require(Capability::OfflineTargets)?;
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


pub(in crate::backend) fn apply_initial_panel_id(cfb: &mut Cfb, t: &TargetConfig, changes: &ExtendedTargetConfigChanges) -> VijeoResult<Option<ConfigChange>> {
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


pub(in crate::backend) fn swx_changes_from_extended(changes: &ExtendedTargetConfigChanges) -> VijeoResult<swx::ExtendedTargetChanges> {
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


pub(in crate::backend) fn apply_extended_target_settings(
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

pub(in crate::backend) fn apply_secondary_target_settings(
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


pub(in crate::backend) fn resolve_clone_source_target(vdz_bytes: &[u8], requested: Option<&str>) -> VijeoResult<String> {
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


impl Vd63Backend {
    pub(in crate::backend) fn resolve_clone_model_spec(&self, spec: &TargetLifecycleSpec) -> VijeoResult<Option<swx::CloneTargetModelSpec>> {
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
    pub(in crate::backend) fn apply_target_migrate_on_cfb(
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

}