//! Offline OfflineVariableOps implementation: variable listing, usage/cross-references, editing, and CSV import/export.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::Ordering;

use vijeo_core::*;

use crate::{langdb, objects, swx, tagdb, usage, validate, varcsv, vdz};

use crate::backend::cache::unique_tmp_path;
use crate::backend::{check_vdz_input, Cfb, Vd63Backend};

use super::{check_vdz_or_swx_input, load_messages, open_tagdb, read_tagdb, target_index, target_streams};

pub(in crate::backend) type AppliedVariables = (String, Vec<String>, Vec<String>, Vec<VariableInfo>);

impl OfflineVariableOps for Vd63Backend {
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
}

pub(in crate::backend) fn sync_scan_group_to_tagdb(cfb: &mut Cfb, target_name: &str, ns_scan_group_id: u32, sg_name: &str) -> VijeoResult<()> {
    let (mut db, _) = read_tagdb(cfb, Some(target_name))?;
    db.add_scan_group(ns_scan_group_id, sg_name)
        .map_err(|e| VijeoError::Internal(format!("failed to register scan group \"{sg_name}\" in TagDatabase: {e}")))?;
    let (tagdb_bytes, _) = db.into_streams();
    swx::write_stream(cfb, "/Services/TagDatabase", &tagdb_bytes)?;
    Ok(())
}

pub(in crate::backend) fn sync_scan_group_rename_in_tagdb(cfb: &mut Cfb, target_name: &str, old_name: &str, new_name: &str) -> VijeoResult<()> {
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

pub(in crate::backend) fn sync_equipment_renames_in_tagdb(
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
                    "warning: script(s) still reference old equipment Â«{}Â» (LProtocol, not rewritten): {}",
                    r.old_name,
                    script_hits.join("; ")
                ));
            }
        }
    }
    Ok(())
}

pub(in crate::backend) fn sync_equipment_remove_in_tagdb(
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
pub(in crate::backend) fn apply_variables_on_cfb(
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
                        line = format!("retyped {} ({} â†’ {})", rep.name, rep.old_type, rep.new_type);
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
                    let mut line = format!("retyped {} ({} â†’ {}, id {})", rep.name, rep.old_type, rep.new_type, rep.var_id);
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
                    if let Some(p) = old_uses.iter().find(|l| l.starts_with("Variables â€º Variable Â«")) {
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
                    let mut line = format!("renamed {} â†’ {new_full} (in {} place(s): {})", v.name, new_uses.len(), new_uses.join("; "));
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
                    if let Some(p) = old_uses.iter().find(|l| l.starts_with("Variables â€º Variable Â«")) {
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
                    let mut line = format!("moved {} â†’ {new_full} (in {} place(s): {})", v.name, new_uses.len(), new_uses.join("; "));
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
                    if let Some((n, p)) = old_vars.iter().zip(&old_uses).find_map(|(n, u)| u.iter().find(|l| l.starts_with("Variables â€º Variable Â«")).map(|p| (n, p))) {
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
                    let mut line = format!("renamed folder {} â†’ {new_path} ({} variable(s), {sites} reference(s))", folder.path, old_vars.len());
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
                    if let Some((n, p)) = old_vars.iter().zip(&old_uses).find_map(|(n, u)| u.iter().find(|l| l.starts_with("Variables â€º Variable Â«")).map(|p| (n, p))) {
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
                    let mut line = format!("moved folder {} â†’ {new_path} ({} variable(s), {sites} reference(s))", folder.path, old_vars.len());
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
                        parts.push(format!("renamed â†’ {}", rep.new_name));
                    }
                    if !rep.members_added.is_empty() {
                        parts.push(format!("+{}", rep.members_added.join(", +")));
                    }
                    if !rep.members_removed.is_empty() {
                        parts.push(format!("-{}", rep.members_removed.join(", -")));
                    }
                    if !rep.members_renamed.is_empty() {
                        let rs: Vec<String> = rep.members_renamed.iter().map(|(a, b)| format!("{a}â†’{b}")).collect();
                        parts.push(format!("renamed members: {}", rs.join(", ")));
                    }
                    if !rep.members_retyped.is_empty() {
                        let rs: Vec<String> = rep.members_retyped.iter().map(|(m, a, b)| format!("{m}: {a}â†’{b}")).collect();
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
                    changes.push(format!("updated indirect template of {} â†’ \"{template}\"", name.trim()));
                    touched.push(name.trim().to_owned());
                }
                VariableEdit::RenameAlarmGroup { old_name, new_name } => {
                    validate::identifier(&format!("{field}.new_name"), new_name.trim())?;
                    let id = db.rename_alarm_group(old_name, new_name).map_err(fail)?;
                    changes.push(format!("renamed alarm group \"{}\" â†’ \"{}\" (id {id})", old_name.trim(), new_name.trim()));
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
                    changes.push(format!("cloned {} â†’ {} (id {new_id})", source.trim(), name.trim()));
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


pub(in crate::backend) fn variables_of(cfb: &mut Cfb, target: Option<&str>, elements: bool, system: bool) -> VijeoResult<Vec<VariableInfo>> {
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
