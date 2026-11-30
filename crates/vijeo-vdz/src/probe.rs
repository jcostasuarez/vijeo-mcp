//! Cache for `--probe-models` (D5): which models the New Target wizard actually creates on this installation.
//!
//! The `creatable` rule assumes the standard license; the live probe creates and deletes a target of each
//! model and its result overrides the rule. Stored per installation and valid only while the catalogs
//! (`TargetInfo\*.dat`) do not change: a Vijeo update invalidates it.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use vijeo_core::{Installation, ModelProbe, ProbeOutcome, VijeoError, VijeoResult};

#[derive(Debug, Serialize, Deserialize)]
struct ProbeCache {
    product_version: String,
    frame_dir: PathBuf,
    /// Name, size, and timestamp of `TargetInfo\*.dat` files when probed.
    catalog: String,
    /// Seconds since 1970 of the last probe.
    probed_at: u64,
    models: Vec<ModelProbe>,
}

/// Default folder: `%LOCALAPPDATA%\vijeo-mcp`.
pub fn default_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("vijeo-mcp"))
}

pub fn cache_file(dir: &Path, inst: &Installation) -> PathBuf {
    dir.join(format!("models-{}.json", inst.product_version))
}

/// On-disk cache file for the decrypted catalog (`TargetInfo\*.dat`) of `inst`.
pub fn catalog_cache_file(dir: &Path, inst: &Installation) -> PathBuf {
    dir.join(format!("catalog-{}.json", inst.product_version))
}

/// On-disk cache file for the Toolchest metadata of `inst`.
pub fn toolchest_cache_file(dir: &Path, inst: &Installation) -> PathBuf {
    dir.join(format!("toolchest-{}.json", inst.product_version))
}

/// Fingerprint of the installation's catalogs.
pub fn catalog_stamp(frame_dir: &Path) -> String {
    let Ok(rd) = std::fs::read_dir(frame_dir.join("TargetInfo")) else { return String::new() };
    let mut parts: Vec<String> = rd
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("dat")))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            let secs = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
            Some(format!("{}:{}:{secs}", e.file_name().to_string_lossy(), m.len()))
        })
        .collect();
    parts.sort();
    parts.join(";")
}

pub fn same_dir(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().trim_end_matches('\\').eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches('\\'))
}

/// Saved results for `inst`; empty if there is no cache or it belongs to another installation or catalogs.
pub fn load(file: &Path, inst: &Installation) -> Vec<ModelProbe> {
    let Ok(text) = std::fs::read_to_string(file) else { return Vec::new() };
    match serde_json::from_str::<ProbeCache>(&text) {
        Ok(c) if c.product_version == inst.product_version.to_string() && same_dir(&c.frame_dir, &inst.frame_dir) && c.catalog == catalog_stamp(&inst.frame_dir) => c.models,
        Ok(_) => {
            tracing::info!(file = %file.display(), "--probe-models cache is from another installation or different catalogs: ignoring");
            Vec::new()
        }
        Err(e) => {
            tracing::warn!(file = %file.display(), "unreadable --probe-models cache: {e}");
            Vec::new()
        }
    }
}

/// Merges `new` with existing entries: a re-probed model is replaced unless the new probe
/// failed (`failed`) and the previous one did not.
pub fn merge(mut models: Vec<ModelProbe>, new: &[ModelProbe]) -> Vec<ModelProbe> {
    for n in new {
        match models.iter_mut().find(|m| m.internal_name.eq_ignore_ascii_case(&n.internal_name)) {
            Some(old) if n.outcome == ProbeOutcome::Failed && old.outcome != ProbeOutcome::Failed => {}
            Some(old) => *old = n.clone(),
            None => models.push(n.clone()),
        }
    }
    models.sort_by(|a, b| a.internal_name.cmp(&b.internal_name));
    models
}

/// Appends `new` to the cache for `inst` and writes it atomically (temp file + rename).
pub fn store(file: &Path, inst: &Installation, new: &[ModelProbe]) -> VijeoResult<()> {
    let cache = ProbeCache {
        product_version: inst.product_version.to_string(),
        frame_dir: inst.frame_dir.clone(),
        catalog: catalog_stamp(&inst.frame_dir),
        probed_at: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        models: merge(load(file, inst), new),
    };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| VijeoError::io(dir, e))?;
    }
    let json = serde_json::to_string_pretty(&cache).map_err(|e| VijeoError::Internal(format!("--probe-models cache: {e}")))?;
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| VijeoError::io(&tmp, e))?;
    std::fs::rename(&tmp, file).map_err(|e| VijeoError::io(file, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vijeo_core::Version;

    fn probe(name: &str, outcome: ProbeOutcome) -> ModelProbe {
        ModelProbe { internal_name: name.into(), hmi_type: name.into(), outcome, detail: None, duration_ms: 0 }
    }

    #[test]
    fn a_failure_does_not_erase_what_was_known() {
        let old = vec![probe("Model_A", ProbeOutcome::Created), probe("Model_B", ProbeOutcome::Failed), probe("Model_C", ProbeOutcome::Created)];
        let got = merge(old, &[probe("model_a", ProbeOutcome::Failed), probe("Model_B", ProbeOutcome::Rejected), probe("Model_D", ProbeOutcome::Created)]);
        let outcomes: Vec<(&str, ProbeOutcome)> = got.iter().map(|m| (m.internal_name.as_str(), m.outcome)).collect();
        assert_eq!(
            outcomes,
            [("Model_A", ProbeOutcome::Created), ("Model_B", ProbeOutcome::Rejected), ("Model_C", ProbeOutcome::Created), ("Model_D", ProbeOutcome::Created)]
        );
    }

    #[test]
    fn round_trips_and_checks_the_installation() {
        let dir = std::env::temp_dir().join(format!("vijeo-mcp-probe-test-{}", std::process::id()));
        let frame = dir.join("Vijeo-Frame");
        std::fs::create_dir_all(frame.join("TargetInfo")).unwrap();
        std::fs::write(frame.join("TargetInfo").join("Targets.dat"), b"x").unwrap();
        let inst = Installation { product_version: Version::parse("6.3.0.103").unwrap(), frame_dir: frame.clone(), registry_key: String::new() };
        let file = cache_file(&dir, &inst);
        assert!(load(&file, &inst).is_empty());
        store(&file, &inst, &[probe("Model_A", ProbeOutcome::Created)]).unwrap();
        store(&file, &inst, &[probe("Model_B", ProbeOutcome::Rejected)]).unwrap();
        assert_eq!(load(&file, &inst).len(), 2);
        let other = Installation { product_version: Version::parse("6.3.0.104").unwrap(), ..inst.clone() };
        assert!(load(&file, &other).is_empty(), "different version");
        std::fs::write(frame.join("TargetInfo").join("Targets.dat"), b"xy").unwrap();
        assert!(load(&file, &inst).is_empty(), "catalog changed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
