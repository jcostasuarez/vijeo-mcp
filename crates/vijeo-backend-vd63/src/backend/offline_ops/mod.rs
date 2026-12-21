//! Offline operations on `.vdz` / `.SwxCF`, organized by domain trait:
//! - `config`: `ConfigOps` (target hardware/network/driver config, migration, target lifecycle)
//! - `variables`: `OfflineVariableOps` (variables, usage, editing, CSV import/export)
//! - `panels`: `OfflinePanelOps` (screens, panel objects/reports, CRUD, folders, popup windows, SVG/PNG render)
//! - `io`: `OfflineIoOps` (drivers, equipment, scan groups, PLC Dialog Table)
//! - `subsystems`: `OfflineSubsystemOps` (actions, scripts, subsystems, languages, alarms, security, recipes, data logging, resources, toolchest, data files, function keys, peripherals)
//! - `analysis`: `OfflineAnalysisOps` (validation, diagnostics, simulation, repair, overview, diff, doc export, batch)

mod analysis;
mod config;
mod io;
mod panels;
mod subsystems;
mod variables;

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use vijeo_core::*;

use crate::{langdb, swx, tagdb, validate, vdz};

use super::cache::unique_tmp_path;
use super::{same_path, select_target, Cfb, Vd63Backend};

// Re-exports for sibling backend modules (`batch.rs`, `p2_ops.rs`, `repair.rs`, `report_ops.rs`).
pub(super) use config::{
    apply_extended_target_settings, apply_initial_panel_id, apply_secondary_target_settings,
    resolve_clone_source_target, swx_changes_from_extended,
};
pub(super) use io::{
    apply_driver_edit_on_cfb, apply_equipment_add_on_cfb, apply_plc_dialog_table_on_cfb,
    apply_scangroup_edit_on_cfb, enrich_scan_groups, map_scan_group, resolve_plc_dialog_table_op,
};
pub(super) use panels::{
    build_panel_props_edit_changes, clone_panel_dispatch, insert_panel_items_offline,
    panel_reports_of,
};
pub(super) use subsystems::{
    actions_of, apply_alarm_group_edit_on_cfb, apply_language_edit_ops_on_cfb,
    apply_security_user_edit_op, collect_welcome_screen_data_ops, map_datalog_edit_op,
    map_recipe_edit_op,
};
pub(super) use variables::{
    apply_variables_on_cfb, sync_equipment_remove_in_tagdb, sync_equipment_renames_in_tagdb,
    sync_scan_group_rename_in_tagdb, sync_scan_group_to_tagdb,
};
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


pub(super) fn resolve_src_vdz_target_index(src_vdz: &Path, target: Option<&str>, field: &str) -> VijeoResult<usize> {
    let is_swx = src_vdz.extension().is_some_and(|e| e.eq_ignore_ascii_case("swxcf"));
    let mut src_cfb = if is_swx { swx::open_swx(src_vdz)? } else { swx::open_vdz(src_vdz)? };
    let src_names = swx::target_names(&mut src_cfb).unwrap_or_default();
    if src_names.is_empty() {
        return Err(VijeoError::invalid(field, format!("source file {} contains no targets", src_vdz.display())));
    }
    target_index(&src_names, target)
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


impl Vd63Backend {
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


    pub(super) fn open_vdz_or_swx(&self, path: &Path) -> VijeoResult<Cfb> {
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("swxcf")) {
            self.swx_cache.open_swx(path)
        } else {
            self.swx_cache.open_vdz(path)
        }
    }

    pub(super) fn validate_safe_output_path(&self, field: &str, path: &Path, required_ext: Option<&str>, overwrite: bool) -> VijeoResult<PathBuf> {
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

    pub(super) fn write_atomic_bytes(dest: &Path, bytes: &[u8]) -> VijeoResult<()> {
        let tmp = unique_tmp_path(dest);
        let r = std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, dest));
        if let Err(e) = r {
            let _ = std::fs::remove_file(&tmp);
            return Err(VijeoError::io(dest, e));
        }
        Ok(())
    }

}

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
