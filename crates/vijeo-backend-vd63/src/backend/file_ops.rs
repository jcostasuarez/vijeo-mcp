//! File operations: XSD validation, CSV generation, DataConverter, and `.vdz` management.

use std::path::{Path, PathBuf};

use vijeo_core::*;

use crate::{dataconv, langdb, swx, validate, varcsv, vdz, xsd};

use super::cache::unique_tmp_path;
use super::offline_ops::read_tagdb;
use super::{check_vdz_input, same_path, select_target, Vd63Backend};

/// Variable CSV ready to write, along with findings from comparing against the project.
pub(super) struct GeneratedCsv {
    pub(super) bytes: Vec<u8>,
    pub(super) variables: usize,
    pub(super) folders: usize,
    pub(super) language: String,
    /// Variables that already exist in the target.
    pub(super) repeated: Vec<String>,
    pub(super) warnings: Vec<String>,
    pub(super) notes: Vec<String>,
}

impl Vd63Backend {
    /// Variables and scan groups for `target` in project `p` (or its only target),
    /// read directly from `.SwxCF` without Export Project.
    fn csv_context(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<(Option<String>, Vec<VariableInfo>, Vec<String>)> {
        let inst = self.get(p)?;
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        let (db, name) = read_tagdb(&mut cfb, target)?;
        let lang = langdb::load(&mut cfb, db.active).and_then(|(_, r)| r.ok()).and_then(|t| t.language_names().first().map(|s| (*s).to_owned()));
        let vars = db.variables(&name, true, false);
        let mut groups: Vec<String> = Vec::new();
        for c in select_target(swx::read_targets(&mut cfb, None), Some(&name))? {
            for d in c.drivers {
                for e in d.equipment {
                    groups.push(e.name.clone());
                    groups.extend(e.scan_groups);
                }
            }
        }
        Ok((lang, vars, groups))
    }

    /// Generates the CSV for `variables`; with `project`, takes its language and warns about duplicate names and
    /// scan groups that do not belong to any equipment in the target.
    pub(super) fn generate_csv(
        &self,
        variables: &[VariableSpec],
        language: Option<&str>,
        encoding: CsvEncoding,
        project: Option<(ProjectId, Option<&str>)>,
    ) -> VijeoResult<GeneratedCsv> {
        let mut warnings = Vec::new();
        let mut notes = Vec::new();
        let context = match project {
            Some((p, target)) => Some(self.csv_context(p, target)?),
            None => None,
        };
        let language = match (language, context.as_ref().and_then(|c| c.0.clone())) {
            (Some(l), Some(pl)) if !l.trim().eq_ignore_ascii_case(&pl) => {
                warnings.push(format!("the project's first language is \"{pl}\" but \"{}\" was requested", l.trim()));
                l.trim().to_owned()
            }
            (Some(l), _) => l.trim().to_owned(),
            (None, Some(pl)) => pl,
            (None, None) => {
                notes.push("without project, the language column is named \"Language1 ID\": if the project uses another language (e.g., \"Idioma1\" in Spanish installs), specify it in language".into());
                "Language1".into()
            }
        };
        let v = self.inst.product_version;
        let csv = varcsv::build(variables, &language, &format!("{}.{}.{}", v.major, v.minor, v.patch))?;
        let mut repeated = Vec::new();
        if let Some((_, existing, groups)) = &context {
            let names: std::collections::BTreeSet<String> = existing.iter().map(|v| v.name.to_lowercase()).collect();
            repeated = csv.rows.iter().filter(|r| names.contains(&r.name.to_lowercase())).map(|r| r.name.clone()).collect();
            let mut unknown: Vec<&str> = csv.rows.iter().filter_map(|r| r.scan_group.as_deref()).filter(|g| !groups.iter().any(|x| x.eq_ignore_ascii_case(g))).collect();
            unknown.sort();
            unknown.dedup();
            if !unknown.is_empty() {
                warnings.push(format!("scan groups that do not belong to any equipment in the target (Vijeo will ask which equipment to assign them to): {}", unknown.join(", ")));
            }
        }
        let (bytes, lossy) = varcsv::encode(&csv.text, encoding == CsvEncoding::Unicode);
        if lossy {
            warnings.push(format!(
                "some characters do not exist in OEM code page {} and were written as \"?\": use encoding=unicode",
                vijeo_ui::text::oem_code_page()
            ));
        }
        Ok(GeneratedCsv { bytes, variables: csv.rows.len(), folders: csv.folders.len(), language, repeated, warnings, notes })
    }

    /// Refuses if `p` is open as a project in the MCP (its window would not see the change and would overwrite it on save).
    fn refuse_open(&self, field: &str, p: &Path) -> VijeoResult<()> {
        for i in self.pool.lock().unwrap_or_else(|e| e.into_inner()).map.values() {
            if i.path().is_some_and(|q| same_path(&q, p)) {
                return Err(VijeoError::Refused(format!("{field}: {} is open as project {}: close it first with project_close", p.display(), i.id)));
            }
        }
        Ok(())
    }

    /// Valid `.vdz` destination: outside protected directories, with an existing parent directory, not open in the MCP,
    /// and if it already exists, only allowed with `overwrite` (unless it is `src`).
    fn vdz_target(&self, field: &str, dest: &Path, overwrite: bool, src: Option<&Path>) -> VijeoResult<PathBuf> {
        let d = validate::vdz_path(field, dest, &self.protected)?;
        if !d.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid(field, format!("parent directory of {} does not exist", d.display())));
        }
        let is_src = src.is_some_and(|s| same_path(s, &d));
        if d.exists() && !is_src && !overwrite {
            return Err(VijeoError::invalid(field, format!("{} already exists (use overwrite=true to replace it)", d.display())));
        }
        self.refuse_open(field, &d)?;
        Ok(d)
    }

    /// Note if Vijeo already has a project with this name in its workspace list.
    fn vijeo_list_note(&self, name: &str) -> Option<String> {
        self.workspace.join(name).exists().then(|| {
            format!("Vijeo already has a project \"{name}\" in its list: project_show_in_vijeo would refuse to open this one (change the name with name)")
        })
    }
}

impl FileOps for Vd63Backend {
    fn validate_xml(&self, path: &Path, max_issues: usize) -> VijeoResult<XmlValidation> {
        self.require(Capability::XmlValidate)?;
        // Read-only: any directory is allowed.
        if !path.is_absolute() || !path.is_file() {
            return Err(VijeoError::invalid("path", format!("{} is not an absolute path to an existing file", path.display())));
        }
        let mut r = xsd::validate(path, &self.inst.frame_dir.join(self.profile.public_xsd), max_issues.clamp(1, 1000))?;
        if !r.valid && r.fatal.is_none() {
            r.notes.push(
                "the .vxml files exported by Vijeo 6.3 do not fully validate against public.xsd either (e.g., Download without DHCP/UseNAT/DNS, PopPanel without Condition, \
                 alarm RTN/UNACK/ACK attributes): compare against the exported XML of the same project before treating an error as real"
                    .into(),
            );
        }
        Ok(r)
    }

    fn variables_csv(&self, req: &VariableCsvRequest) -> VijeoResult<VariableCsvResult> {
        self.require(Capability::VariableCsv)?;
        if !req.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv")) {
            return Err(VijeoError::invalid("path", "must be a .csv file"));
        }
        let dest = validate::output_dir("path", &req.path, &self.protected)?;
        if dest.exists() && !req.overwrite {
            return Err(VijeoError::invalid("path", format!("{} already exists (use overwrite=true to replace it)", dest.display())));
        }
        if !dest.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid("path", "destination directory does not exist"));
        }
        let project = match req.project {
            Some(p) => Some((p, req.target.as_deref())),
            None if req.target.is_some() => return Err(VijeoError::invalid("target", "only valid with project")),
            None => None,
        };
        let g = self.generate_csv(&req.variables, req.language.as_deref(), req.encoding, project)?;
        let mut warnings = g.warnings;
        let mut notes = g.notes;
        if !g.repeated.is_empty() {
            warnings.push(format!(
                "{} variable(s) already exist in the target and are only replaced if you choose \"Overwrite existing variables\" on import: {}",
                g.repeated.len(),
                g.repeated.iter().take(20).cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        let tmp = unique_tmp_path(&dest);
        std::fs::write(&tmp, &g.bytes).and_then(|_| std::fs::rename(&tmp, &dest)).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            VijeoError::io(&dest, e)
        })?;
        notes.push("import it with variables_import (csv) or in Vijeo via right-click on Variables › Import Variables (CSV type, comma delimiter)".into());
        if req.encoding == CsvEncoding::Unicode {
            notes.push("Unicode CSV (UTF-16 with BOM) has not been tested for import; OEM is the format exported by Vijeo".into());
        }
        Ok(VariableCsvResult { path: dest, variables: g.variables, folders: g.folders, encoding: req.encoding, language: g.language, warnings, notes })
    }

    fn convert_data(&self, req: &DataConvertRequest) -> VijeoResult<DataConvertResult> {
        self.require(Capability::DataConvert)?;
        if !req.input.is_absolute() || !req.input.exists() {
            return Err(VijeoError::invalid("input", format!("{} is not an existing absolute path", req.input.display())));
        }
        let output = validate::output_dir("output", &req.output, &self.protected)?;
        if let Some(rp) = &req.recipe_dir {
            if !rp.is_absolute() || !rp.is_dir() {
                return Err(VijeoError::invalid("recipe_dir", format!("{} is not an existing directory", rp.display())));
            }
            if same_path(rp, &output) {
                return Err(VijeoError::invalid("recipe_dir", "must be different from output (DataConverter validates one against the other)"));
            }
        }
        std::fs::create_dir_all(&output).map_err(|e| VijeoError::io(&output, e))?;
        let req = DataConvertRequest { output, ..req.clone() };
        dataconv::run(&self.inst.frame_dir.join(dataconv::EXE), &req, self.cfg.build_timeout)
    }

    fn copy_vdz(&self, src: &Path, dest: &Path, name: Option<&str>, overwrite: bool) -> VijeoResult<VdzFileResult> {
        self.require(Capability::VdzFiles)?;
        // Source is read-only: any .vdz is allowed (including installation examples).
        check_vdz_input("path", src)?;
        let dest = self.vdz_target("dest", dest, overwrite, Some(src))?;
        if same_path(src, &dest) {
            return Err(VijeoError::invalid("dest", "is the same file as path"));
        }
        let old = swx::project_name(src)?;
        let (name, mut notes) = project_name_for(name, &dest, &old)?;
        write_vdz_copy(src, &dest, &name)?;
        self.swx_cache.invalidate(&dest);
        notes.extend(self.vijeo_list_note(&name));
        Ok(VdzFileResult { path: dest, name, from: Some(src.to_path_buf()), notes })
    }

    fn rename_vdz(&self, src: &Path, dest: Option<&Path>, name: Option<&str>, overwrite: bool) -> VijeoResult<VdzFileResult> {
        self.require(Capability::VdzFiles)?;
        check_vdz_input("path", src)?;
        let src = validate::vdz_path("path", src, &self.protected)?;
        if dest.is_none() && name.is_none() {
            return Err(VijeoError::invalid("dest", "specify dest (new file), name (new project name), or both"));
        }
        self.refuse_open("path", &src)?;
        let dest = match dest {
            Some(d) => self.vdz_target("dest", d, overwrite, Some(&src))?,
            None => src.clone(),
        };
        let old = swx::project_name(&src)?;
        let (new_name, mut notes) = match (name, dest != src) {
            (None, false) => (old.clone(), Vec::new()),
            _ => project_name_for(name, &dest, &old)?,
        };
        let moved = !same_path(&src, &dest);
        let case_only = moved && src.to_string_lossy().eq_ignore_ascii_case(&dest.to_string_lossy());
        if new_name == old && !moved && !case_only {
            return Err(VijeoError::invalid("name", format!("the project is already named \"{old}\" and the file path is unchanged")));
        }
        if new_name != old {
            write_vdz_copy(&src, &dest, &new_name)?;
            if moved && !case_only {
                std::fs::remove_file(&src).map_err(|e| VijeoError::io(&src, format!("the new .vdz was written to {}, but the original could not be deleted: {e}", dest.display())))?;
            }
        } else if std::fs::rename(&src, &dest).is_err() {
            // Different drive: copy, verify, and delete the original.
            write_vdz_copy(&src, &dest, &new_name)?;
            std::fs::remove_file(&src).map_err(|e| VijeoError::io(&src, format!("the .vdz was copied to {}, but the original could not be deleted: {e}", dest.display())))?;
        }
        self.swx_cache.invalidate(&src);
        self.swx_cache.invalidate(&dest);
        if new_name != old {
            notes.push(format!("project name: \"{old}\" → \"{new_name}\""));
        }
        notes.extend(self.vijeo_list_note(&new_name));
        Ok(VdzFileResult { path: dest, name: new_name, from: Some(src), notes })
    }

    fn delete_vdz(&self, path: &Path) -> VijeoResult<VdzFileResult> {
        self.require(Capability::VdzFiles)?;
        check_vdz_input("path", path)?;
        let path = validate::vdz_path("path", path, &self.protected)?;
        self.refuse_open("path", &path)?;
        let name = swx::project_name(&path)?;
        vijeo_ui::process::recycle(&path)?;
        self.swx_cache.invalidate(&path);
        Ok(VdzFileResult {
            path,
            name,
            from: None,
            notes: vec!["moved to the Recycle Bin: can be recovered from there (not permanently deleted)".into()],
        })
    }

    fn create_project_vdz(&self, req: &VdzProjectNewRequest) -> VijeoResult<VdzProjectNewResult> {
        self.require(Capability::VdzFiles)?;
        let dest = validate::vdz_path("dest", &req.dest, &self.protected)?;
        if dest.exists() && !req.overwrite {
            return Err(VijeoError::invalid("dest", format!("{} already exists (use overwrite=true to replace it)", dest.display())));
        }
        self.refuse_open("dest", &dest)?;

        let catalog_dirs: Vec<PathBuf> = if self.offline_only || self.inst.frame_dir.as_os_str().is_empty() {
            Vec::new()
        } else {
            vec![self.inst.frame_dir.clone()]
        };

        let opts = vdz::NewProjectOptions {
            project_name: req.project_name.clone().unwrap_or_default(),
            target_name: req.target_name.clone(),
            model: req.model.clone(),
            family: req.family.clone(),
            width: req.width,
            height: req.height,
            display_unit_index: req.display_unit_index,
            color_mode: req.color_mode,
            ip_address: req.ip_address.clone(),
            subnet_mask: req.subnet_mask.clone(),
            description: req.description.clone(),
            overwrite: req.overwrite,
        };

        let outcome = vdz::create_project_offline(&dest, &opts, &catalog_dirs)?;
        self.swx_cache.invalidate(&dest);

        let mut notes = Vec::new();
        if self.profile.exact_minor < 3 {
            notes.push(format!(
                "created from the embedded Vijeo 6.3 seed archive; Vijeo-Designer {} cannot open newer 6.3 .vdz files (edit an existing {} .vdz when targeting the {} IDE)",
                self.profile.ui.version_label, self.profile.ui.version_label, self.profile.ui.version_label
            ));
        }
        notes.extend(self.vijeo_list_note(&outcome.project_name));
        Ok(VdzProjectNewResult {
            path: outcome.path,
            project_name: outcome.project_name,
            target_name: outcome.target_name,
            family: outcome.family,
            model: outcome.model,
            resolution: outcome.resolution,
            ip_address: outcome.ip_address,
            migration_changes: outcome.migration_changes,
            warnings: outcome.warnings,
            notes,
        })
    }
}

/// Project name for a copy or rename: the requested one, or otherwise the destination filename stem if it is
/// a valid name (if not, the previous name is kept).
fn project_name_for(name: Option<&str>, dest: &Path, old: &str) -> VijeoResult<(String, Vec<String>)> {
    if let Some(n) = name.map(str::trim) {
        validate::name("name", n)?;
        return Ok((n.to_owned(), Vec::new()));
    }
    let stem = dest.file_stem().and_then(|s| s.to_str()).unwrap_or_default().trim().to_owned();
    if validate::name("name", &stem).is_ok() {
        Ok((stem, Vec::new()))
    } else {
        Ok((old.to_owned(), vec![format!("\"{stem}\" is not a valid project name: keeping \"{old}\" (pass name to change it)")]))
    }
}

/// Writes `src` with project name `name` to `dest`: stages to a sibling temp file and only moves it into place if re-read succeeds.
fn write_vdz_copy(src: &Path, dest: &Path, name: &str) -> VijeoResult<()> {
    let tmp = unique_tmp_path(dest);
    let r = (|| {
        vdz::copy_with_project_name(src, &tmp, name)?;
        swx::open_vdz(&tmp)?;
        let got = swx::project_name(&tmp)?;
        if got != name {
            return Err(VijeoError::Internal(format!("the copy ended up named \"{got}\" instead of \"{name}\"")));
        }
        std::fs::rename(&tmp, dest).map_err(|e| VijeoError::io(dest, e))
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}
