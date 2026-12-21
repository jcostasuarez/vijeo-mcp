//! Offline OfflineIoOps implementation: drivers, equipment, scan groups, and PLC Dialog Table.

use std::collections::BTreeMap;
use std::path::Path;

use vijeo_core::*;

use crate::swx;

use crate::backend::{check_vdz_input, Cfb, Vd63Backend};

use super::{
    check_vdz_or_swx_input, select_single_target, sync_equipment_remove_in_tagdb,
    sync_scan_group_rename_in_tagdb, sync_scan_group_to_tagdb,
};

impl OfflineIoOps for Vd63Backend {
    fn vdz_equipment_add(&self, req: &VdzEquipmentAddRequest) -> VijeoResult<VdzEquipmentAddResult> {
        self.require(Capability::OfflineIo)?;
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
        self.require(Capability::OfflineIo)?;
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
        self.require(Capability::OfflineIo)?;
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

    fn vdz_driver_edit(&self, req: &VdzDriverEditRequest) -> VijeoResult<VdzDriverEditResult> {
        self.require(Capability::OfflineIo)?;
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
        self.require(Capability::OfflineIo)?;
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
}

pub(in crate::backend) fn resolve_scan_group_location(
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


#[allow(clippy::too_many_arguments)]
pub(in crate::backend) fn apply_equipment_add_on_cfb(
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
        // The 4010 display name is the equipment. The linked NameServer ID
        // still resolves the explicit or generated DeviceList scan group.
        sync_scan_group_to_tagdb(cfb, &t.name, added.ns_scan_group_id, &added.equipment.name)?;
        Ok(added)
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::backend) fn apply_scangroup_edit_on_cfb(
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

pub(in crate::backend) struct DriverEditOutcome {
    pub driver: String,
    pub manufacturer: Option<String>,
    pub driver_id: Option<String>,
    pub storage: String,
    pub equipments: Vec<String>,
    pub scan_groups: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
pub(in crate::backend) fn apply_driver_edit_on_cfb(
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

pub(in crate::backend) fn resolve_plc_dialog_table_op(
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
pub(in crate::backend) fn apply_plc_dialog_table_on_cfb(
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


pub(in crate::backend) fn enrich_scan_groups(cfb: &mut Cfb, targets: &mut [TargetConfig]) {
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

pub(in crate::backend) fn map_scan_group(sg: swx::ScanGroupConfig) -> ScanGroupInfo {
    ScanGroupInfo::from_raw(sg.name, sg.storage, sg.scan_rate_ms, sg.data_sharing)
}
