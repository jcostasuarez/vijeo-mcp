//! Validate a disposable working copy and publish to a new path without replacing any existing file.
use super::{cache::unique_tmp_path, check_vdz_input, same_path, Vd63Backend};
use std::{
    fs,
    io::{Cursor, Write},
    path::Path,
};
use vijeo_core::{report_progress, Capability, VdzRepairReport, VdzRepairRequest, VijeoError, VijeoResult};
use vijeo_vdz::{repair, swx, vdz};

fn read(path: &Path) -> VijeoResult<Vec<u8>> {
    fs::read(path).map_err(|e| VijeoError::io(path, e))
}

fn backup(path: &Path, bytes: &[u8]) -> VijeoResult<()> {
    let mut file = fs::OpenOptions::new().create_new(true).write(true).open(path).map_err(|e| VijeoError::io(path, e))?;
    let result = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = result {
        let _ = fs::remove_file(path);
        return Err(VijeoError::io(path, e));
    }
    if read(path)? != bytes {
        return Err(VijeoError::Refused("Backup verification failed".into()));
    }
    Ok(())
}

impl Vd63Backend {
    pub(super) fn repair_project(&self, req: &VdzRepairRequest) -> VijeoResult<VdzRepairReport> {
        self.require(Capability::OfflineVariables)?;
        check_vdz_input("path", &req.path)?;
        let mut notes = vec![];
        let mut new_path = |path: &Path| -> VijeoResult<_> {
            let (dest, warnings) = self.prepare_vdz_write(&req.path, Some(path), false)?;
            if dest.exists() || same_path(&dest, &req.path) {
                return Err(VijeoError::Refused(format!("Repair requires a new path: {}", dest.display())));
            }
            notes.extend(warnings);
            Ok(dest)
        };
        let dest = req.save_as.as_deref().map(&mut new_path).transpose()?;
        let extra = req.backup_path.as_deref().map(&mut new_path).transpose()?;
        if !req.dry_run && dest.is_none() {
            return Err(VijeoError::invalid("save_as", "Choose a new .vdz file to apply repairs"));
        }
        if let (Some(a), Some(b)) = (&dest, &extra) {
            if same_path(a, b) {
                return Err(VijeoError::invalid("backup_path", "Output and backup paths must differ"));
            }
        }
        report_progress(1, 4, "Reading original archive");
        let original = read(&req.path)?;
        let mut zip = zip::ZipArchive::new(Cursor::new(&original)).map_err(|e| VijeoError::io(&req.path, e))?;
        let names = zip
            .file_names()
            .filter(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf"))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let [name] = names.as_slice() else { return Err(VijeoError::Refused("Expected a single project stream".into())) };
        let mut bytes = Vec::new();
        use std::io::Read;
        zip.by_name(name).map_err(|e| VijeoError::io(&req.path, e))?.read_to_end(&mut bytes).map_err(|e| VijeoError::io(&req.path, e))?;
        let mut c = cfb::CompoundFile::open(Cursor::new(bytes)).map_err(|e| VijeoError::io(&req.path, e))?;
        report_progress(2, 4, "Planning and validating offline repairs");
        let cat = self.catalog.get().ok();
        let mut result = repair::plan(&mut c, cat, req)?;
        result.notes.extend(notes);
        if result.changes.is_empty() {
            result.notes.push("No applicable changes. No files created.".into());
            return Ok(result);
        }
        if req.dry_run {
            return Ok(result);
        }
        let dest = dest.ok_or_else(|| VijeoError::invalid("save_as", "Missing destination"))?;
        report_progress(3, 4, "Reopening and verifying staged project");
        let dir = unique_tmp_path(&dest);
        fs::create_dir(&dir).map_err(|e| VijeoError::io(&dir, e))?;
        let src = dir.join("original.vdz");
        let tmp = dir.join("candidate.vdz");
        let written = (|| -> VijeoResult<()> {
            fs::write(&src, &original).map_err(|e| VijeoError::io(&src, e))?;
            let expected = swx::into_bytes(c)?;
            vdz::replace_swx(&src, &tmp, &expected)?;
            if vdz::read_swx_bytes(&tmp)? != expected {
                return Err(VijeoError::Refused("Repacked project differs from verified bytes".into()));
            }
            let mut reopened = swx::open_vdz(&tmp)?;
            let mut repeat = req.clone();
            repeat.scaling.clear();
            repeat.eth2 = None;
            repeat.panels.clear();
            repeat.dry_run = true;
            let check = repair::plan(&mut reopened, cat, &repeat)?;
            if !check.changes.is_empty()
                || check.targets != result.targets
                || (check.before_errors, check.before_warnings) != (result.after_errors, result.after_warnings)
            {
                return Err(VijeoError::Refused("Reopened project failed verification or still requires automatic repairs".into()));
            }
            if read(&req.path)? != original {
                return Err(VijeoError::Refused("Source changed during repair".into()));
            }
            if let Some(path) = &extra {
                backup(path, &original)?;
            }
            // Both names are on the destination volume. hard_link provides atomic no-clobber publication.
            fs::hard_link(&tmp, &dest).map_err(|e| VijeoError::io(&dest, e))?;
            Ok(())
        })();
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(&src);
        let _ = fs::remove_dir(&dir);
        written?;
        self.swx_cache.invalidate(&dest);
        result.output = Some(dest);
        result.backup = extra;
        result.written = true;
        report_progress(4, 4, "Verified copy saved");
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use vijeo_core::BackendConfig;
    use vijeo_vdz::{panel_ops, screens};

    #[test]
    fn repair_publication_preserves_source_backup_and_existing_files() {
        let dir = unique_tmp_path(&std::env::temp_dir().join("repair27"));
        fs::create_dir(&dir).unwrap();
        let src = dir.join("legacy.vdz");
        let dst = dir.join("fixed.vdz");
        let bak = dir.join("backup.vdz");
        let seed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../vijeo-vdz/assets/seed_project.vdz");
        let mut c = swx::open_vdz(&seed).unwrap();
        let item=serde_json::from_value(json!({"name":"Button27","width":100,"height":40,"x":5,"y":5,"create":{"type":"switch","label":"GO","on_touch":[{"op":"change_panel","panel":"Panel1"}]}})).unwrap();
        panel_ops::insert_panel_offline(&mut c, 0, None, "Panel1", &[item], None, false).unwrap();
        let panel = screens::list_screens(&mut c, 0, false).remove(0);
        let component = panel.dir.split_once("/WindowList/").unwrap().0;
        let path = format!("{component}/NativePartStorage/NativePartStream");
        let mut style = swx::stream(&mut c, &path).unwrap();
        style[8..12].fill(0);
        swx::write_stream(&mut c, &path, &style).unwrap();
        vdz::replace_swx(&seed, &src, &swx::into_bytes(c).unwrap()).unwrap();
        let bytes = read(&src).unwrap();
        let backend = Vd63Backend::new_offline(&BackendConfig::default()).unwrap();
        let mut req: VdzRepairRequest = serde_json::from_value(json!({"path":src,"save_as":dst,"backup_path":bak})).unwrap();
        let dry = backend.config().unwrap().vdz_repair(&req).unwrap();
        assert!(dry.verified && !dry.written && !dst.exists() && !bak.exists());
        req.dry_run = false;
        req.save_as = Some(src.clone());
        assert!(backend.config().unwrap().vdz_repair(&req).is_err());
        req.save_as = Some(dst.clone());
        let real = backend.config().unwrap().vdz_repair(&req).unwrap();
        assert!(real.written && real.verified);
        assert_eq!(dry.changes, real.changes);
        assert_eq!(read(&src).unwrap(), bytes);
        assert_eq!(read(&bak).unwrap(), bytes);
        let repaired = read(&dst).unwrap();
        assert_ne!(repaired, bytes);
        assert!(backend.config().unwrap().vdz_repair(&req).is_err());
        assert_eq!(read(&dst).unwrap(), repaired);
        req.path = dst.clone();
        req.backup_path = None;
        req.save_as = Some(dir.join("unused.vdz"));
        let noop = backend.config().unwrap().vdz_repair(&req).unwrap();
        assert!(!noop.written && noop.changes.is_empty() && !dir.join("unused.vdz").exists());
        for path in [src, dst, bak] {
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }
}
