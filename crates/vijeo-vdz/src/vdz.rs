//! A `.vdz` file is a ZIP archive containing `<name>.SwxCF`, `DataFilesBackup/`, and `SymbolTables/`.
//! The project name is determined solely by the `.SwxCF` entry name: the MCP opens copies under a
//! temporary name ([`TEMP_PREFIX`]), which Vijeo unpacks into `Vijeo-Manager\<temp>`, and when saving
//! re-packages that folder under the final name.

use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use vijeo_core::{DownloadChanges, ModelSelector, VijeoError, VijeoResult};

/// Prefix for MCP temporary projects in the workspace; only folders with this prefix are deleted.
pub const TEMP_PREFIX: &str = "MCP_TMP_";

/// Unique temporary project name (valid for the New Project wizard: ASCII, no dots).
pub fn temp_project_name() -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    format!("{TEMP_PREFIX}{}_{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst))
}

/// Packages a project folder (`Vijeo-Manager\<stored>`) as a `.vdz`: `<stored>.SwxCF` as
/// `<name>.SwxCF` (the project name), `DataFilesBackup/`, and `SymbolTables/`.
pub fn package_vdz(project_dir: &Path, stored: &str, name: &str, dest: &Path) -> VijeoResult<()> {
    use zip::write::SimpleFileOptions;
    let swx = project_dir.join(format!("{stored}.SwxCF"));
    if !swx.is_file() {
        return Err(VijeoError::Internal(format!("Vijeo did not save {}", swx.display())));
    }
    let file = std::fs::File::create(dest).map_err(|e| VijeoError::io(dest, e))?;
    let mut zw = zip::ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(1));
    let io = |e: std::io::Error| VijeoError::io(dest, e);
    let zerr = |e: zip::result::ZipError| VijeoError::io(dest, e);
    zw.start_file(format!("{name}.SwxCF"), opts).map_err(zerr)?;
    std::io::copy(&mut std::fs::File::open(&swx).map_err(|e| VijeoError::io(&swx, e))?, &mut zw).map_err(io)?;
    for dir in ["DataFilesBackup", "SymbolTables"] {
        zw.add_directory(format!("{dir}/"), opts).map_err(zerr)?;
        add_tree(&mut zw, &project_dir.join(dir), dir, opts).map_err(io)?;
    }
    zw.finish().map_err(zerr)?;
    Ok(())
}

/// Copies `src` to `dest` renaming the project to `name`. The project name is solely the
/// `<name>.SwxCF` entry in the ZIP; entries are copied without recompressing.
pub fn copy_with_project_name(src: &Path, dest: &Path, name: &str) -> VijeoResult<()> {
    fn zerr(p: &Path) -> impl Fn(zip::result::ZipError) -> VijeoError + '_ {
        move |e| VijeoError::io(p, e)
    }
    let mut za = zip::ZipArchive::new(std::fs::File::open(src).map_err(|e| VijeoError::io(src, e))?).map_err(zerr(src))?;
    let is_swx = |n: &str| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf");
    let found = za.file_names().filter(|n| is_swx(n)).count();
    if found != 1 {
        return Err(VijeoError::invalid("path", format!("{} does not look like a Vijeo project: found {found} .SwxCF files in the ZIP root", src.display())));
    }
    let mut zw = zip::ZipWriter::new(std::fs::File::create(dest).map_err(|e| VijeoError::io(dest, e))?);
    for i in 0..za.len() {
        let f = za.by_index_raw(i).map_err(zerr(src))?;
        let entry = f.name().to_owned();
        if is_swx(&entry) {
            zw.raw_copy_file_rename(f, format!("{name}.SwxCF")).map_err(zerr(dest))?;
        } else {
            zw.raw_copy_file(f).map_err(zerr(dest))?;
        }
    }
    zw.finish().map_err(zerr(dest))?;
    Ok(())
}

/// File-level operation on non-`.SwxCF` entries in a `.vdz` archive (e.g. `DataFilesBackup/T_1/Splash.jpg`).
#[derive(Debug, Clone)]
pub enum DataFileOp {
    /// Add or overwrite an entry at `zip_path` (using `/` separators).
    Put { zip_path: String, bytes: Vec<u8> },
    /// Remove an existing entry matching `zip_path` (case-insensitive).
    Remove { zip_path: String },
}

/// Maps a target storage name (e.g. `"Target 1"`) to its `.vdz` data-files directory (`"DataFilesBackup/T_1"`).
pub fn target_data_backup_dir(target_storage: &str) -> Option<String> {
    let num: u32 = target_storage.trim().strip_prefix("Target")?.trim().parse().ok()?;
    Some(format!("DataFilesBackup/T_{num}"))
}

/// Copies `src` to `dest` with new contents for its `.SwxCF` (same entry name); all other entries
/// are copied without recompressing.
pub fn replace_swx(src: &Path, dest: &Path, swx: &[u8]) -> VijeoResult<()> {
    replace_swx_and_data_files(src, dest, swx, &[])
}

/// Copies `src` to `dest` with new contents for its `.SwxCF` (same entry name) and applies any
/// `DataFileOp` additions/replacements/removals (such as bundling a custom Welcome Screen image
/// under `DataFilesBackup/T_<N>/<filename>`). All untouched entries are copied without recompressing.
pub fn replace_swx_and_data_files(src: &Path, dest: &Path, swx: &[u8], ops: &[DataFileOp]) -> VijeoResult<()> {
    use std::collections::HashSet;
    use std::io::Write;
    fn zerr(p: &Path) -> impl Fn(zip::result::ZipError) -> VijeoError + '_ {
        move |e| VijeoError::io(p, e)
    }
    let norm = |s: &str| s.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase();
    let mut skip: HashSet<String> = HashSet::new();
    for op in ops {
        match op {
            DataFileOp::Put { zip_path, .. } | DataFileOp::Remove { zip_path } => {
                skip.insert(norm(zip_path));
            }
        }
    }

    let mut za = zip::ZipArchive::new(std::fs::File::open(src).map_err(|e| VijeoError::io(src, e))?).map_err(zerr(src))?;
    let is_swx = |n: &str| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf");
    let mut zw = zip::ZipWriter::new(std::fs::File::create(dest).map_err(|e| VijeoError::io(dest, e))?);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(1));
    let mut replaced = false;
    let mut existing_dirs: HashSet<String> = HashSet::new();
    for i in 0..za.len() {
        let f = za.by_index_raw(i).map_err(zerr(src))?;
        let ename = f.name().to_owned();
        if ename.ends_with('/') {
            existing_dirs.insert(norm(&ename));
        }
        if is_swx(&ename) && !replaced {
            drop(f);
            zw.start_file(ename, opts).map_err(zerr(dest))?;
            zw.write_all(swx).map_err(|e| VijeoError::io(dest, e))?;
            replaced = true;
        } else if skip.contains(&norm(&ename)) {
            drop(f);
        } else {
            zw.raw_copy_file(f).map_err(zerr(dest))?;
        }
    }
    if !replaced {
        return Err(VijeoError::io(src, "the .vdz does not contain any .SwxCF file"));
    }
    // Emit added/updated files (ensuring parent directories exist in the archive).
    for op in ops {
        if let DataFileOp::Put { zip_path, bytes } = op {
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
                    zw.add_directory(&dir_entry, opts).map_err(zerr(dest))?;
                }
            }
            zw.start_file(clean, opts).map_err(zerr(dest))?;
            zw.write_all(bytes).map_err(|e| VijeoError::io(dest, e))?;
        }
    }
    zw.finish().map_err(zerr(dest))?;
    Ok(())
}

fn add_tree(zw: &mut zip::ZipWriter<std::fs::File>, dir: &Path, prefix: &str, opts: zip::write::SimpleFileOptions) -> std::io::Result<()> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Ok(()) };
    let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let rel = format!("{prefix}/{}", e.file_name().to_string_lossy());
        if e.file_type()?.is_dir() {
            zw.add_directory(format!("{rel}/"), opts)?;
            add_tree(zw, &e.path(), &rel, opts)?;
        } else {
            zw.start_file(rel, opts)?;
            std::io::copy(&mut std::fs::File::open(e.path())?, zw)?;
        }
    }
    Ok(())
}

/// Removes a temporary project folder from the workspace. Only accepts `<workspace>\MCP_TMP_*`; retries
/// for a bit because Vijeo may take a moment to release file handles on exit.
pub fn remove_temp_project(workspace: &Path, name: &str) -> VijeoResult<()> {
    if !name.starts_with(TEMP_PREFIX) || name.contains(['\\', '/', '.']) {
        return Err(VijeoError::Internal(format!("refused to delete '{name}' from workspace: not an MCP temporary project")));
    }
    let dir = workspace.join(name);
    let mut last = None;
    for _ in 0..20 {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => last = Some(e),
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(VijeoError::io(&dir, last.map(|e| e.to_string()).unwrap_or_default()))
}

type Cfb = cfb::CompoundFile<std::io::Cursor<Vec<u8>>>;

/// Reads only the bytes of `<project>.SwxCF` from a `.vdz` archive.
#[allow(dead_code)]
pub fn read_swx_bytes(vdz: &Path) -> VijeoResult<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(vdz).map_err(|e| VijeoError::io(vdz, e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| VijeoError::io(vdz, format!("not a valid .vdz file: {e}")))?;
    let name = zip
        .file_names()
        .find(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf"))
        .map(str::to_owned)
        .ok_or_else(|| VijeoError::io(vdz, "the .vdz does not contain any .SwxCF file"))?;
    let mut buf = Vec::new();
    zip.by_name(&name).and_then(|mut f| f.read_to_end(&mut buf).map_err(Into::into)).map_err(|e| VijeoError::io(vdz, e))?;
    Ok(buf)
}

/// Reads only the streams under storage `prefix` (e.g., `/Targets/Target 1`) whose `/`-normalized paths
/// match `predicate`. Avoids walking and reading unrelated storages in the `.SwxCF`.
pub fn streams_under_matching<F>(cfb: &mut Cfb, prefix: &str, predicate: F) -> Vec<(String, Vec<u8>)>
where
    F: Fn(&str) -> bool,
{
    let Ok(walk) = cfb.walk_storage(prefix) else { return Vec::new() };
    let paths: Vec<String> = walk
        .filter(|e| e.is_stream())
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .filter(|p| predicate(p))
        .collect();
    paths.into_iter().filter_map(|p| crate::swx::stream(cfb, &p).map(|b| (p, b))).collect()
}

/// Reads all streams under `prefix` (`/`-normalized paths).
pub fn streams_under(cfb: &mut Cfb, prefix: &str) -> Vec<(String, Vec<u8>)> {
    streams_under_matching(cfb, prefix, |_| true)
}

/// Reads only streams belonging to `target_index` (plus shared root streams, excluding other targets)
/// whose `/`-normalized paths match `predicate`.
#[allow(dead_code)]
pub fn target_streams_matching<F>(cfb: &mut Cfb, target_index: usize, predicate: F) -> Vec<(String, Vec<u8>)>
where
    F: Fn(&str) -> bool,
{
    let others: Vec<String> = crate::swx::target_storages(cfb)
        .into_iter()
        .enumerate()
        .filter(|(i, _)| *i != target_index)
        .map(|(_, s)| format!("/Targets/{s}/"))
        .collect();
    let paths: Vec<String> = cfb
        .walk()
        .filter(|e| e.is_stream())
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .filter(|p| !others.iter().any(|o| p.starts_with(o.as_str())) && predicate(p))
        .collect();
    paths.into_iter().filter_map(|p| crate::swx::stream(cfb, &p).map(|b| (p, b))).collect()
}

/// Screen metadata and object streams for a target (`WindowList`, `FolderList`, `WindowEditorProperties`,
/// `WindowObject`, `PopupWindows`, `PageListProperties`, and optionally `GraphicalObject`). Skips images,
/// JPEG thumbnails, symbol tables, and other targets.
pub fn target_screen_streams(cfb: &mut Cfb, target_index: usize, include_graphical: bool) -> Vec<(String, Vec<u8>)> {
    let Some(storage) = crate::swx::target_storages(cfb).into_iter().nth(target_index) else { return Vec::new() };
    let base = format!("/Targets/{storage}");
    streams_under_matching(cfb, &base, |p| {
        let in_screens = p.contains("/WindowList/") || p.contains("/PopupWindowList/");
        if !in_screens {
            return false;
        }
        let name = p.rsplit('/').next().unwrap_or("");
        matches!(name, "WindowList" | "FolderList" | "WindowEditorProperties" | "WindowObject" | "PopupWindows" | "PageListProperties")
            || (include_graphical && name == "GraphicalObject")
    })
}

/// Embedded minimal Vijeo-Designer 6.3 seed project archive (`SeedProject.SwxCF`, single target
/// `Target1` on `Model_HMIGTO5310` 640x480, single base panel `Panel1`, 0 user variables, 0 drivers).
pub const SEED_PROJECT_VDZ: &[u8] = include_bytes!("../assets/seed_project.vdz");

const SEED_FAMILY: &str = "Target_HMIGTO";
const SEED_MODEL: &str = "Model_HMIGTO5310";
const SEED_WIDTH: u16 = 640;
const SEED_HEIGHT: u16 = 480;
const SEED_DISPLAY_UNIT_INDEX: u16 = u16::MAX;
const SEED_COLOR_MODE: u16 = 7; // 64K Colors

/// Options for creating a new Vijeo-Designer 6.3 `.vdz` project completely offline from the
/// embedded minimal seed archive.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewProjectOptions {
    /// Project name (becomes `<project_name>.SwxCF` inside the `.vdz`). When empty in
    /// [`create_project_offline`], defaults to the destination filename stem.
    #[serde(default)]
    pub project_name: String,
    /// Optional initial target name (defaults to `"Target1"`).
    #[serde(default)]
    pub target_name: Option<String>,
    /// Optional hardware model selector (e.g. `"HMIGTO2310"`, `"HMIGTO5310"`,
    /// `"HMIG3U:HMIDT642"`, or `"Model_HMIGTO2310"`).
    #[serde(default)]
    pub model: Option<String>,
    /// Optional hardware family override (e.g. `"Target_HMIGTO"`, `"Target_HMIGTU"`).
    #[serde(default)]
    pub family: Option<String>,
    /// Optional screen width override in pixels (`1..=8192`).
    #[serde(default)]
    pub width: Option<u16>,
    /// Optional screen height override in pixels (`1..=8192`).
    #[serde(default)]
    pub height: Option<u16>,
    /// Optional modular display unit index (`0..N` for modular models, `0xFFFF` for fixed display).
    #[serde(default)]
    pub display_unit_index: Option<u16>,
    /// Optional `CTargetColorMode` enum value (`3`=24-bit, `7`=64K, `6`=16-gray, etc.).
    #[serde(default)]
    pub color_mode: Option<u16>,
    /// Optional Ethernet download IPv4 address (e.g. `"192.168.1.10"`).
    #[serde(default)]
    pub ip_address: Option<String>,
    /// Optional Ethernet download subnet mask (e.g. `"255.255.255.0"`).
    #[serde(default)]
    pub subnet_mask: Option<String>,
    /// Optional target description.
    #[serde(default)]
    pub description: Option<String>,
    /// Whether [`create_project_offline`] may replace an existing destination file.
    #[serde(default)]
    pub overwrite: bool,
}

/// Summary of an offline `.vdz` project created by [`create_project_bytes`] or
/// [`create_project_offline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewProjectOutcome {
    pub path: PathBuf,
    pub project_name: String,
    pub target_name: String,
    pub family: String,
    pub model: String,
    pub resolution: String,
    pub ip_address: Option<String>,
    pub migration_changes: Vec<String>,
    pub warnings: Vec<String>,
}

/// Default Vijeo-Designer installation `Vijeo-Frame` directories checked when `catalog_dirs` is empty.
fn default_vijeo_frame_dirs() -> Vec<PathBuf> {
    vec![
        PathBuf::from(r"C:\Program Files (x86)\Schneider Electric\Vijeo-Designer 6.3\Vijeo-Frame"),
        PathBuf::from(r"C:\Program Files\Schneider Electric\Vijeo-Designer 6.3\Vijeo-Frame"),
        PathBuf::from(r"C:\Program Files (x86)\Schneider Electric\Vijeo-Designer 6.2\Vijeo-Frame"),
        PathBuf::from(r"C:\Program Files\Schneider Electric\Vijeo-Designer 6.2\Vijeo-Frame"),
    ]
}

/// Attempts to load a [`crate::catalog::Catalog`] from either a `Vijeo-Frame` directory (containing
/// `TargetInfo/Targets.dat`) or a `TargetInfo` directory directly (containing `Targets.dat`).
fn try_load_catalog_dir(dir: &Path) -> Option<crate::catalog::Catalog> {
    if dir.join("TargetInfo").join("Targets.dat").is_file() {
        return crate::catalog::Catalog::load(dir).ok();
    }
    if dir.join("Targets.dat").is_file() {
        if let Some(parent) = dir.parent() {
            return crate::catalog::Catalog::load(parent).ok();
        }
    }
    None
}

/// Loads the first available HMI catalog from `catalog_dirs`, or from standard Windows Vijeo-Designer
/// installation paths when `catalog_dirs` is empty.
fn load_catalog(catalog_dirs: &[PathBuf]) -> Option<crate::catalog::Catalog> {
    if !catalog_dirs.is_empty() {
        for dir in catalog_dirs {
            if let Some(cat) = try_load_catalog_dir(dir) {
                return Some(cat);
            }
        }
        return None;
    }
    for dir in default_vijeo_frame_dirs() {
        if let Some(cat) = try_load_catalog_dir(&dir) {
            return Some(cat);
        }
    }
    None
}

/// Encodes a string as an MFC `CArchive` UTF-16 `CString` (`FF FE FF <len> + UTF-16LE`).
fn mfc_encode_utf16(s: &str) -> Vec<u8> {
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut out = Vec::with_capacity(10 + units.len() * 2);
    out.extend_from_slice(&[0xFF, 0xFE, 0xFF]);
    if units.len() < 0xFF {
        out.push(units.len() as u8);
    } else if units.len() < 0xFFFF {
        out.push(0xFF);
        out.extend_from_slice(&(units.len() as u16).to_le_bytes());
    } else {
        out.push(0xFF);
        out.extend_from_slice(&0xFFFFu16.to_le_bytes());
        out.extend_from_slice(&(units.len() as u32).to_le_bytes());
    }
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

/// Derives a deterministic 27-character ASCII `TargetRuntimeID` from the project and target names.
fn derive_runtime_id(project_name: &str, target_name: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in project_name.as_bytes().iter().chain(b":").chain(target_name.as_bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("VIJEO-PROJ-{h:016X}")
}

/// Replaces `TargetRuntimeID` in `PrimaryTarget/Document` and verifies structural EOF integrity.
fn update_target_runtime_id(doc: &[u8], new_id: &str) -> VijeoResult<Vec<u8>> {
    let layout = crate::swx::parse_target_doc_layout(doc)
        .ok_or_else(|| VijeoError::Internal("unrecognized PrimaryTarget/Document layout in seed project".into()))?;
    let mut out = doc.to_vec();
    out.splice(layout.target_runtime_id.start..layout.target_runtime_id.end, mfc_encode_utf16(new_id));
    let rt = crate::swx::parse_target_doc_layout(&out)
        .ok_or_else(|| VijeoError::Internal("PrimaryTarget/Document failed structural verification after TargetRuntimeID update".into()))?;
    if rt.parsed_end != out.len() && layout.parsed_end == doc.len() {
        return Err(VijeoError::Internal(format!(
            "PrimaryTarget/Document length mismatch after TargetRuntimeID update ({} of {} bytes)",
            rt.parsed_end,
            out.len()
        )));
    }
    Ok(out)
}

struct ResolvedHardware {
    family: String,
    model: String,
    width: u16,
    height: u16,
    display_unit_index: Option<u16>,
    color_mode: Option<u16>,
    dual_ethernet: bool,
}

fn is_seed_model_alias(raw: &str) -> bool {
    raw.eq_ignore_ascii_case(SEED_MODEL)
        || raw.eq_ignore_ascii_case("HMIGTO5310")
        || raw.eq_ignore_ascii_case("HMIGTO5310/5315")
}

fn resolve_hardware_spec(
    opts: &NewProjectOptions,
    catalog_dirs: &[PathBuf],
    warnings: &mut Vec<String>,
) -> VijeoResult<Option<ResolvedHardware>> {
    let family_override = opts.family.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let has_any = opts.model.is_some()
        || family_override.is_some()
        || opts.width.is_some()
        || opts.height.is_some()
        || opts.display_unit_index.is_some()
        || opts.color_mode.is_some();
    if !has_any {
        return Ok(None);
    }

    if let Some(raw_model) = opts.model.as_deref() {
        let raw_model = raw_model.trim();
        if raw_model.is_empty() {
            return Err(VijeoError::invalid("model", "cannot be empty"));
        }

        let catalog = load_catalog(catalog_dirs);
        if let Some(cat) = catalog {
            let sel = ModelSelector { model: raw_model.to_owned(), display: None };
            match cat.resolve_migration_target(&sel) {
                Ok(spec) => {
                    return Ok(Some(ResolvedHardware {
                        family: family_override.map(str::to_owned).unwrap_or(spec.family),
                        model: spec.model,
                        width: opts.width.unwrap_or(spec.screen_width),
                        height: opts.height.unwrap_or(spec.screen_height),
                        display_unit_index: opts.display_unit_index.or(Some(spec.display_unit_index)),
                        color_mode: opts.color_mode.or(spec.color_mode),
                        dual_ethernet: spec.dual_ethernet,
                    }));
                }
                Err(err) => {
                    if let (Some(fam), Some(w), Some(h)) = (family_override, opts.width, opts.height) {
                        warnings.push(format!(
                            "model '{raw_model}' was not found in the local TargetInfo catalog; applying explicit family/model/resolution ({fam}, {w}x{h})"
                        ));
                        return Ok(Some(ResolvedHardware {
                            family: fam.to_owned(),
                            model: raw_model.to_owned(),
                            width: w,
                            height: h,
                            display_unit_index: opts.display_unit_index,
                            color_mode: opts.color_mode,
                            dual_ethernet: false,
                        }));
                    }
                    return Err(err);
                }
            }
        }

        // Pure offline mode (no TargetInfo catalog available).
        if let (Some(fam), Some(w), Some(h)) = (family_override, opts.width, opts.height) {
            return Ok(Some(ResolvedHardware {
                family: fam.to_owned(),
                model: raw_model.to_owned(),
                width: w,
                height: h,
                display_unit_index: opts.display_unit_index,
                color_mode: opts.color_mode,
                dual_ethernet: false,
            }));
        }
        if is_seed_model_alias(raw_model) {
            return Ok(Some(ResolvedHardware {
                family: family_override.unwrap_or(SEED_FAMILY).to_owned(),
                model: SEED_MODEL.to_owned(),
                width: opts.width.unwrap_or(SEED_WIDTH),
                height: opts.height.unwrap_or(SEED_HEIGHT),
                display_unit_index: opts.display_unit_index.or(Some(SEED_DISPLAY_UNIT_INDEX)),
                color_mode: opts.color_mode.or(Some(SEED_COLOR_MODE)),
                dual_ethernet: false,
            }));
        }
        return Err(VijeoError::invalid(
            "model",
            format!(
                "Vijeo TargetInfo catalog is not available offline to resolve model '{raw_model}': specify explicit family, width, and height, or omit model to use the default seed target ({SEED_MODEL})"
            ),
        ));
    }

    // No model name provided, but explicit hardware overrides (family/resolution/display_unit/color_mode) were given.
    Ok(Some(ResolvedHardware {
        family: family_override.unwrap_or(SEED_FAMILY).to_owned(),
        model: SEED_MODEL.to_owned(),
        width: opts.width.unwrap_or(SEED_WIDTH),
        height: opts.height.unwrap_or(SEED_HEIGHT),
        display_unit_index: opts.display_unit_index,
        color_mode: opts.color_mode,
        dual_ethernet: false,
    }))
}

struct SeedZipEntry {
    name: String,
    is_dir: bool,
    data: Vec<u8>,
}

/// Unpacks the embedded seed `.vdz`, returning `(swx_bytes, non_swx_entries)`.
fn unpack_seed_vdz() -> VijeoResult<(Vec<u8>, Vec<SeedZipEntry>)> {
    let mut za = zip::ZipArchive::new(Cursor::new(SEED_PROJECT_VDZ))
        .map_err(|e| VijeoError::Internal(format!("embedded seed_project.vdz is not a valid ZIP archive: {e}")))?;
    let mut swx_bytes = None;
    let mut others = Vec::with_capacity(za.len());
    for i in 0..za.len() {
        let mut f = za
            .by_index(i)
            .map_err(|e| VijeoError::Internal(format!("failed to read seed_project.vdz entry {i}: {e}")))?;
        let ename = f.name().to_owned();
        let is_dir = ename.ends_with('/');
        if !ename.contains('/') && ename.to_ascii_lowercase().ends_with(".swxcf") {
            let mut buf = Vec::new();
            f.read_to_end(&mut buf)
                .map_err(|e| VijeoError::Internal(format!("failed to read seed .SwxCF: {e}")))?;
            swx_bytes = Some(buf);
        } else {
            let mut buf = Vec::new();
            if !is_dir {
                f.read_to_end(&mut buf)
                    .map_err(|e| VijeoError::Internal(format!("failed to read seed entry '{ename}': {e}")))?;
            }
            others.push(SeedZipEntry { name: ename, is_dir, data: buf });
        }
    }
    let swx = swx_bytes.ok_or_else(|| VijeoError::Internal("embedded seed_project.vdz has no .SwxCF entry".into()))?;
    Ok((swx, others))
}

/// Packs `<project_name>.SwxCF` and all non-`.SwxCF` seed entries into a `.vdz` ZIP byte vector.
fn pack_vdz_bytes(project_name: &str, swx_bytes: &[u8], others: &[SeedZipEntry]) -> VijeoResult<Vec<u8>> {
    use zip::write::SimpleFileOptions;
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(1));
        let zerr = |e: zip::result::ZipError| VijeoError::Internal(format!("failed to build .vdz archive: {e}"));
        zw.start_file(format!("{project_name}.SwxCF"), opts).map_err(zerr)?;
        zw.write_all(swx_bytes)
            .map_err(|e| VijeoError::Internal(format!("failed to write .SwxCF to .vdz archive: {e}")))?;
        for entry in others {
            if entry.is_dir {
                zw.add_directory(&entry.name, opts).map_err(zerr)?;
            } else {
                zw.start_file(&entry.name, opts).map_err(zerr)?;
                zw.write_all(&entry.data)
                    .map_err(|e| VijeoError::Internal(format!("failed to write '{}' to .vdz archive: {e}", entry.name)))?;
            }
        }
        zw.finish().map_err(zerr)?;
    }
    Ok(cursor.into_inner())
}

/// Creates a brand-new Vijeo-Designer 6.3 `.vdz` project completely in memory from the embedded
/// minimal seed archive, applying optional target renaming, hardware model migration, and network /
/// description configuration.
///
/// Works 100% offline even when Vijeo-Designer is not installed (uses the default seed hardware
/// `Target_HMIGTO` / `Model_HMIGTO5310` 640x480 when `model` is omitted, or explicit
/// `family`/`model`/`width`/`height` when `TargetInfo` is unavailable).
pub fn create_project_bytes(
    opts: &NewProjectOptions,
    catalog_dirs: &[PathBuf],
) -> VijeoResult<(Vec<u8>, NewProjectOutcome)> {
    let project_name = opts.project_name.trim();
    crate::validate::name("project_name", project_name)?;

    let requested_target_name = match opts.target_name.as_deref() {
        Some(raw) => {
            let tn = raw.trim();
            crate::validate::name("target_name", tn)?;
            Some(tn.to_owned())
        }
        None => None,
    };

    let mut warnings = Vec::new();
    let hw = resolve_hardware_spec(opts, catalog_dirs, &mut warnings)?;

    let (swx_bytes, zip_others) = unpack_seed_vdz()?;
    let mut cfb = cfb::CompoundFile::open(Cursor::new(swx_bytes))
        .map_err(|e| VijeoError::Internal(format!("embedded seed .SwxCF is not a valid OLE compound file: {e}")))?;

    let initial_targets = crate::swx::read_targets(&mut cfb, None);
    let initial_target = initial_targets
        .into_iter()
        .next()
        .ok_or_else(|| VijeoError::Internal("embedded seed project contains no targets".into()))?;
    let storage = initial_target.storage.clone();
    let doc_path = format!("/Targets/{storage}/PrimaryTarget/Document");

    // 1. Hardware target migration (model / family / resolution / display_unit_index / color_mode).
    let mut migration_changes = Vec::new();
    let mut dual_ethernet = false;
    if let Some(ref spec) = hw {
        dual_ethernet = spec.dual_ethernet;
        let doc = crate::swx::stream(&mut cfb, &doc_path)
            .ok_or_else(|| VijeoError::Internal(format!("seed project is missing {doc_path}")))?;
        let edits = crate::swx::TargetModelEdits {
            family: &spec.family,
            model: &spec.model,
            width: spec.width,
            height: spec.height,
            display_unit_index: spec.display_unit_index,
            color_mode: spec.color_mode,
        };
        let (new_doc, changes) =
            crate::swx::edit_target_model(&doc, &edits).map_err(|e| VijeoError::invalid("model", e))?;
        migration_changes = changes;
        if new_doc != doc {
            crate::swx::write_stream(&mut cfb, &doc_path, &new_doc)?;
        }
    }

    // 2. Rename the initial target in /Services/NameServer if requested.
    let final_target_name = requested_target_name.as_deref().unwrap_or(&initial_target.name);
    if final_target_name != initial_target.name {
        crate::swx::rename_target_in_nameserver(&mut cfb, &initial_target.name, final_target_name)?;
    }

    // 3. Assign a deterministic per-project TargetRuntimeID so generated projects never share the seed ID.
    {
        let doc = crate::swx::stream(&mut cfb, &doc_path)
            .ok_or_else(|| VijeoError::Internal(format!("seed project is missing {doc_path}")))?;
        let rtid = derive_runtime_id(project_name, final_target_name);
        let new_doc = update_target_runtime_id(&doc, &rtid)?;
        if new_doc != doc {
            crate::swx::write_stream(&mut cfb, &doc_path, &new_doc)?;
        }
    }

    // 4. Apply Ethernet download IP / subnet mask and target description if requested.
    if opts.ip_address.is_some() || opts.subnet_mask.is_some() || opts.description.is_some() {
        let current = crate::swx::read_targets(&mut cfb, None)
            .into_iter()
            .next()
            .ok_or_else(|| VijeoError::Internal("target disappeared after migration".into()))?;
        let download = if opts.ip_address.is_some() || opts.subnet_mask.is_some() {
            Some(DownloadChanges {
                ip_address: opts.ip_address.clone(),
                subnet_mask: opts.subnet_mask.clone(),
                default_gateway: None,
            })
        } else {
            None
        };
        let props = opts.description.as_ref().map(|d| crate::swx::TargetPropsChanges {
            description: Some(d.clone()),
            ..Default::default()
        });
        let changes = crate::swx::ExtendedTargetChanges {
            download,
            props,
            ..Default::default()
        };
        crate::swx::edit_target_extended(&mut cfb, &current, &changes, dual_ethernet)?;
    }

    // 5. Re-read final target metadata from the modified CFB for an authoritative outcome.
    let final_target = crate::swx::read_targets(&mut cfb, None)
        .into_iter()
        .next()
        .ok_or_else(|| VijeoError::Internal("created project contains no targets".into()))?;
    let final_swx = crate::swx::into_bytes(cfb)?;
    let vdz_bytes = pack_vdz_bytes(project_name, &final_swx, &zip_others)?;

    let ip_address = final_target
        .download
        .ip_address
        .filter(|ip| !ip.is_empty() && ip != "0.0.0.0");

    let outcome = NewProjectOutcome {
        path: PathBuf::new(),
        project_name: project_name.to_owned(),
        target_name: final_target.name,
        family: final_target.family.unwrap_or_else(|| SEED_FAMILY.to_owned()),
        model: final_target.model.unwrap_or_else(|| SEED_MODEL.to_owned()),
        resolution: final_target.resolution.unwrap_or_else(|| format!("{SEED_WIDTH}x{SEED_HEIGHT}")),
        ip_address,
        migration_changes,
        warnings,
    };

    Ok((vdz_bytes, outcome))
}

fn unique_sibling_tmp(dest: &Path) -> PathBuf {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let base = dest.file_name().unwrap_or_default().to_string_lossy();
    dest.with_file_name(format!("{base}.mcp-tmp-{}-{n}", std::process::id()))
}

/// Creates a brand-new Vijeo-Designer 6.3 `.vdz` project on disk completely offline.
///
/// - If `opts.project_name` is empty, defaults to the stem of `dest`.
/// - Refuses to overwrite an existing `dest` unless `opts.overwrite == true`.
/// - Stages the archive to a sibling temp file, verifies it can be re-read as a valid `.vdz`/`.SwxCF`
///   with the expected project name, and atomically moves it into `dest`.
pub fn create_project_offline(
    dest: &Path,
    opts: &NewProjectOptions,
    catalog_dirs: &[PathBuf],
) -> VijeoResult<NewProjectOutcome> {
    if !dest.extension().is_some_and(|e| e.eq_ignore_ascii_case("vdz")) {
        return Err(VijeoError::invalid("dest", "destination path must have a .vdz extension"));
    }
    if dest.exists() && !opts.overwrite {
        return Err(VijeoError::invalid(
            "dest",
            format!("{} already exists (use overwrite=true to replace it)", dest.display()),
        ));
    }

    let mut effective_opts = opts.clone();
    if effective_opts.project_name.trim().is_empty() {
        let stem = dest
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .unwrap_or_default();
        if stem.is_empty() {
            return Err(VijeoError::invalid(
                "project_name",
                "cannot be empty and could not be derived from destination filename",
            ));
        }
        effective_opts.project_name = stem.to_owned();
    }

    let (bytes, mut outcome) = create_project_bytes(&effective_opts, catalog_dirs)?;

    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| VijeoError::io(parent, e))?;
        }
    }

    // Stage to a sibling temporary file, verify readability and project name, then rename into place.
    let tmp = unique_sibling_tmp(dest);
    let write_res = (|| {
        std::fs::write(&tmp, &bytes).map_err(|e| VijeoError::io(&tmp, e))?;
        let mut reopened = crate::swx::open_vdz(&tmp)?;
        let got_name = crate::swx::project_name(&tmp)?;
        if got_name != outcome.project_name {
            return Err(VijeoError::Internal(format!(
                "created project ended up named \"{got_name}\" instead of \"{}\"",
                outcome.project_name
            )));
        }
        if crate::swx::read_targets(&mut reopened, None).is_empty() {
            return Err(VijeoError::Internal("created project failed re-read target check".into()));
        }
        std::fs::rename(&tmp, dest).map_err(|e| VijeoError::io(dest, e))
    })();
    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write_res?;

    outcome.path = dest.to_path_buf();
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_names_are_valid_and_unique() {
        let (a, b) = (temp_project_name(), temp_project_name());
        assert_ne!(a, b);
        assert!(a.starts_with(TEMP_PREFIX));
        crate::validate::name("name", &a).unwrap();
    }

    #[test]
    fn only_temp_projects_are_removed() {
        let ws = std::env::temp_dir().join("vijeo-mcp-test-ws");
        for bad in ["PLANTA_LAB3", "MCP_TMP_..\\x", "", "MCP_TMP_a.b"] {
            assert!(remove_temp_project(&ws, bad).is_err(), "{bad}");
        }
        assert!(remove_temp_project(&ws, "MCP_TMP_no_existe").is_ok());
    }

    #[test]
    fn renames_project_entry_only() {
        use std::io::{Read, Write};
        use zip::write::SimpleFileOptions;
        let dir = std::env::temp_dir().join(format!("vijeo-mcp-rename-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (src, dest) = (dir.join("src.vdz"), dir.join("dest.vdz"));
        let write = |path: &Path, entries: &[(&str, &[u8])]| {
            let mut zw = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
            let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(1));
            for (n, data) in entries {
                if n.ends_with('/') {
                    zw.add_directory(*n, opts).unwrap();
                } else {
                    zw.start_file(*n, opts).unwrap();
                    zw.write_all(data).unwrap();
                }
            }
            zw.finish().unwrap();
        };
        write(&src, &[("Compact_Modbus SL_M221 Book.SwxCF", b"cfb"), ("DataFilesBackup/", b""), ("DataFilesBackup/T_1/Splash.jpg", b"jpg")]);
        copy_with_project_name(&src, &dest, "MCP_TMP_B1").unwrap();
        let mut z = zip::ZipArchive::new(std::fs::File::open(&dest).unwrap()).unwrap();
        assert_eq!(z.file_names().collect::<std::collections::BTreeSet<_>>(), ["DataFilesBackup/", "DataFilesBackup/T_1/Splash.jpg", "MCP_TMP_B1.SwxCF"].into());
        let mut s = String::new();
        z.by_name("MCP_TMP_B1.SwxCF").unwrap().read_to_string(&mut s).unwrap();
        assert_eq!(s, "cfb");

        // Without a .SwxCF in the root it is not a valid project.
        write(&src, &[("sub/x.SwxCF", b"cfb")]);
        assert!(copy_with_project_name(&src, &dest, "MCP_TMP_B1").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_swx_and_selective_stream_readers() {
        use std::io::{Cursor, Write};
        use zip::write::SimpleFileOptions;
        let dir = std::env::temp_dir().join(format!("vijeo-mcp-vdz-sel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("proj.vdz");
        let dst = dir.join("proj_out.vdz");

        // Build a synthetic CFB with 2 targets, screen streams, and large dummy data.
        let mut cfb = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        for st in [
            "/Targets",
            "/Targets/Target 1",
            "/Targets/Target 1/Component 1",
            "/Targets/Target 1/Component 1/WindowList",
            "/Targets/Target 1/Component 1/WindowList/BasePanelsList",
            "/Targets/Target 1/Component 1/WindowList/BasePanelsList/Panel0",
            "/Targets/Target 1/Component 1/WindowList/BasePanelsList/JpegList1",
            "/Targets/Target 2",
            "/Targets/Target 2/Component 1",
            "/Targets/Target 2/Component 1/WindowList",
            "/Targets/Target 2/Component 1/WindowList/BasePanelsList",
            "/Services",
        ] {
            cfb.create_storage(st).unwrap();
        }
        let put = |c: &mut Cfb, p: &str, data: &[u8]| c.create_stream(p).unwrap().write_all(data).unwrap();
        put(&mut cfb, "/Services/TagDatabase", b"tags");
        put(&mut cfb, "/Targets/Target 1/Component 1/WindowList/BasePanelsList/WindowList", b"wl1");
        put(&mut cfb, "/Targets/Target 1/Component 1/WindowList/BasePanelsList/Panel0/WindowObject", b"wo1");
        put(&mut cfb, "/Targets/Target 1/Component 1/WindowList/BasePanelsList/Panel0/GraphicalObject", b"go1");
        put(&mut cfb, "/Targets/Target 1/Component 1/WindowList/BasePanelsList/JpegList1/JpegImageData", &[0xAA; 1024]);
        put(&mut cfb, "/Targets/Target 2/Component 1/WindowList/BasePanelsList/WindowList", b"wl2");
        cfb.flush().unwrap();
        let swx_bytes = cfb.into_inner().into_inner();

        {
            let mut zw = zip::ZipWriter::new(std::fs::File::create(&src).unwrap());
            let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(1));
            zw.start_file("Demo.SwxCF", opts).unwrap();
            zw.write_all(&swx_bytes).unwrap();
            zw.add_directory("DataFilesBackup/", opts).unwrap();
            zw.finish().unwrap();
        }

        // read_swx_bytes + replace_swx (Deflate level 1)
        assert_eq!(read_swx_bytes(&src).unwrap(), swx_bytes);
        replace_swx(&src, &dst, &swx_bytes).unwrap();
        assert_eq!(read_swx_bytes(&dst).unwrap(), swx_bytes);

        // Selective readers
        let mut reopened = cfb::CompoundFile::open(Cursor::new(swx_bytes)).unwrap();
        let meta_only = target_screen_streams(&mut reopened, 0, false);
        let meta_paths: Vec<&str> = meta_only.iter().map(|(p, _)| p.as_str()).collect();
        assert!(meta_paths.contains(&"/Targets/Target 1/Component 1/WindowList/BasePanelsList/WindowList"));
        assert!(meta_paths.contains(&"/Targets/Target 1/Component 1/WindowList/BasePanelsList/Panel0/WindowObject"));
        assert!(!meta_paths.iter().any(|p| p.ends_with("GraphicalObject")));
        assert!(!meta_paths.iter().any(|p| p.contains("JpegImageData")));
        assert!(!meta_paths.iter().any(|p| p.contains("Target 2")));

        let with_go = target_screen_streams(&mut reopened, 0, true);
        assert!(with_go.iter().any(|(p, _)| p.ends_with("GraphicalObject")));
        assert!(!with_go.iter().any(|(p, _)| p.contains("JpegImageData")));

        let matched = target_streams_matching(&mut reopened, 0, |p| p.ends_with("TagDatabase") || p.ends_with("WindowList"));
        let mpaths: Vec<&str> = matched.iter().map(|(p, _)| p.as_str()).collect();
        assert!(mpaths.contains(&"/Services/TagDatabase"));
        assert!(mpaths.contains(&"/Targets/Target 1/Component 1/WindowList/BasePanelsList/WindowList"));
        assert!(!mpaths.iter().any(|p| p.contains("Target 2")));

        let under_t2 = streams_under(&mut reopened, "/Targets/Target 2");
        assert_eq!(under_t2.len(), 1);
        assert_eq!(under_t2[0].1, b"wl2");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn open_vdz_bytes_as_cfb(vdz_bytes: &[u8]) -> (String, Cfb) {
        let mut za = zip::ZipArchive::new(Cursor::new(vdz_bytes)).unwrap();
        let swx_name = za
            .file_names()
            .find(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf"))
            .unwrap()
            .to_owned();
        let mut buf = Vec::new();
        za.by_name(&swx_name).unwrap().read_to_end(&mut buf).unwrap();
        let cfb = cfb::CompoundFile::open(Cursor::new(buf)).unwrap();
        (swx_name, cfb)
    }

    #[test]
    fn seed_project_is_compact_and_valid() {
        assert!(
            SEED_PROJECT_VDZ.len() <= 30_000,
            "seed_project.vdz should be <= 30 KB (got {} bytes)",
            SEED_PROJECT_VDZ.len()
        );
        let (swx_name, mut cfb) = open_vdz_bytes_as_cfb(SEED_PROJECT_VDZ);
        assert_eq!(swx_name, "SeedProject.SwxCF");
        let targets = crate::swx::read_targets(&mut cfb, None);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].name, "Target1");
        assert_eq!(targets[0].family.as_deref(), Some(SEED_FAMILY));
        assert_eq!(targets[0].model.as_deref(), Some(SEED_MODEL));
        assert_eq!(targets[0].resolution.as_deref(), Some("640x480"));
        assert!(targets[0].drivers.is_empty());

        let rep = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert!(rep.valid, "seed project must have 0 validation errors: {:?}", rep.diagnostics);
        assert_eq!(rep.errors, 0);
    }

    #[test]
    fn create_project_bytes_default_offline() {
        let missing_catalog = vec![PathBuf::from(r"C:\nonexistent-vijeo-dir-for-test")];
        let opts = NewProjectOptions {
            project_name: "OfflineDemo".into(),
            ..Default::default()
        };
        let (bytes, outcome) = create_project_bytes(&opts, &missing_catalog).unwrap();
        assert_eq!(outcome.project_name, "OfflineDemo");
        assert_eq!(outcome.target_name, "Target1");
        assert_eq!(outcome.family, SEED_FAMILY);
        assert_eq!(outcome.model, SEED_MODEL);
        assert_eq!(outcome.resolution, "640x480");
        assert_eq!(outcome.ip_address, None);
        assert!(outcome.migration_changes.is_empty());

        let (swx_name, mut cfb) = open_vdz_bytes_as_cfb(&bytes);
        assert_eq!(swx_name, "OfflineDemo.SwxCF");
        let doc = crate::swx::stream(&mut cfb, "/Targets/Target 1/PrimaryTarget/Document").unwrap();
        let layout = crate::swx::parse_target_doc_layout(&doc).unwrap();
        assert_ne!(layout.target_runtime_id.value, "VIJEO-SEED-0000000000000000");
        assert!(layout.target_runtime_id.value.starts_with("VIJEO-PROJ-"));

        let rep = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert!(rep.valid && rep.errors == 0, "{:?}", rep.diagnostics);
    }

    #[test]
    fn create_project_bytes_rename_target_ip_and_description() {
        let missing_catalog = vec![PathBuf::from(r"C:\nonexistent-vijeo-dir-for-test")];
        let opts = NewProjectOptions {
            project_name: "PlantLine1".into(),
            target_name: Some("HMI_Line1".into()),
            ip_address: Some("192.168.10.25".into()),
            subnet_mask: Some("255.255.255.0".into()),
            description: Some("Main operator panel".into()),
            ..Default::default()
        };
        let (bytes, outcome) = create_project_bytes(&opts, &missing_catalog).unwrap();
        assert_eq!(outcome.project_name, "PlantLine1");
        assert_eq!(outcome.target_name, "HMI_Line1");
        assert_eq!(outcome.ip_address.as_deref(), Some("192.168.10.25"));

        let (swx_name, mut cfb) = open_vdz_bytes_as_cfb(&bytes);
        assert_eq!(swx_name, "PlantLine1.SwxCF");
        let targets = crate::swx::read_targets(&mut cfb, None);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].name, "HMI_Line1");
        assert_eq!(targets[0].download.ip_address.as_deref(), Some("192.168.10.25"));
        assert_eq!(targets[0].download.subnet_mask.as_deref(), Some("255.255.255.0"));
        assert_eq!(targets[0].description.as_deref(), Some("Main operator panel"));

        let rep = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert!(rep.valid && rep.errors == 0, "{:?}", rep.diagnostics);
    }

    #[test]
    fn create_project_bytes_explicit_hardware_without_catalog() {
        let missing_catalog = vec![PathBuf::from(r"C:\nonexistent-vijeo-dir-for-test")];
        let opts = NewProjectOptions {
            project_name: "CompactHMI".into(),
            model: Some("Model_HMIGTO2310".into()),
            family: Some("Target_HMIGTO".into()),
            width: Some(320),
            height: Some(240),
            display_unit_index: Some(u16::MAX),
            color_mode: Some(7),
            ..Default::default()
        };
        let (bytes, outcome) = create_project_bytes(&opts, &missing_catalog).unwrap();
        assert_eq!(outcome.family, "Target_HMIGTO");
        assert_eq!(outcome.model, "Model_HMIGTO2310");
        assert_eq!(outcome.resolution, "320x240");
        assert!(!outcome.migration_changes.is_empty());

        let (_, mut cfb) = open_vdz_bytes_as_cfb(&bytes);
        let targets = crate::swx::read_targets(&mut cfb, None);
        assert_eq!(targets[0].model.as_deref(), Some("Model_HMIGTO2310"));
        assert_eq!(targets[0].resolution.as_deref(), Some("320x240"));
        let rep = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert!(rep.valid && rep.errors == 0, "{:?}", rep.diagnostics);

        // Requesting a non-seed model without catalog and without explicit family/width/height must fail cleanly.
        let incomplete = NewProjectOptions {
            project_name: "NeedsCatalog".into(),
            model: Some("HMIGTO2310".into()),
            ..Default::default()
        };
        let err = create_project_bytes(&incomplete, &missing_catalog).unwrap_err().to_string();
        assert!(err.contains("TargetInfo"), "{err}");
    }

    #[test]
    fn create_project_bytes_validation_errors() {
        let missing_catalog = vec![PathBuf::from(r"C:\nonexistent-vijeo-dir-for-test")];
        for bad_proj in ["", "   ", "bad.name", "bad/name"] {
            let opts = NewProjectOptions { project_name: bad_proj.into(), ..Default::default() };
            assert!(create_project_bytes(&opts, &missing_catalog).is_err(), "{bad_proj:?}");
        }
        for bad_target in ["", "   ", "bad.target"] {
            let opts = NewProjectOptions {
                project_name: "ValidProj".into(),
                target_name: Some(bad_target.into()),
                ..Default::default()
            };
            assert!(create_project_bytes(&opts, &missing_catalog).is_err(), "{bad_target:?}");
        }
        let bad_ip = NewProjectOptions {
            project_name: "ValidProj".into(),
            ip_address: Some("0.0.0.0".into()),
            ..Default::default()
        };
        assert!(create_project_bytes(&bad_ip, &missing_catalog).is_err());

        let bad_mask = NewProjectOptions {
            project_name: "ValidProj".into(),
            subnet_mask: Some("255.0.255.0".into()),
            ..Default::default()
        };
        assert!(create_project_bytes(&bad_mask, &missing_catalog).is_err());
    }

    #[test]
    fn create_project_offline_atomic_write_default_name_and_overwrite() {
        let missing_catalog = vec![PathBuf::from(r"C:\nonexistent-vijeo-dir-for-test")];
        let dir = std::env::temp_dir().join(format!("vijeo-mcp-newproj-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dest = dir.join("MyPlant.vdz");

        // Rejects non-.vdz extension.
        assert!(create_project_offline(&dir.join("MyPlant.zip"), &NewProjectOptions::default(), &missing_catalog).is_err());

        // Empty project_name defaults to destination stem ("MyPlant").
        let opts = NewProjectOptions {
            ip_address: Some("10.0.0.50".into()),
            subnet_mask: Some("255.255.255.0".into()),
            ..Default::default()
        };
        let out = create_project_offline(&dest, &opts, &missing_catalog).unwrap();
        assert_eq!(out.path, dest);
        assert_eq!(out.project_name, "MyPlant");
        assert_eq!(out.ip_address.as_deref(), Some("10.0.0.50"));
        assert_eq!(crate::swx::project_name(&dest).unwrap(), "MyPlant");

        let rep = crate::vdz_validate::validate_vdz(&dest, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert!(rep.valid && rep.errors == 0, "{:?}", rep.diagnostics);

        // Refuses overwrite when overwrite == false.
        assert!(create_project_offline(&dest, &opts, &missing_catalog).is_err());

        // Succeeds when overwrite == true and leaves no temporary sibling files.
        let opts2 = NewProjectOptions {
            project_name: "MyPlantV2".into(),
            target_name: Some("HMI_Main".into()),
            overwrite: true,
            ..Default::default()
        };
        let out2 = create_project_offline(&dest, &opts2, &missing_catalog).unwrap();
        assert_eq!(out2.project_name, "MyPlantV2");
        assert_eq!(out2.target_name, "HMI_Main");
        assert_eq!(crate::swx::project_name(&dest).unwrap(), "MyPlantV2");
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".mcp-tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn create_project_bytes_with_local_vijeo_catalog() {
        let frame_dir = PathBuf::from(r"C:\Program Files (x86)\Schneider Electric\Vijeo-Designer 6.3\Vijeo-Frame");
        let ti_dir = frame_dir.join("TargetInfo");
        if !ti_dir.exists() {
            return;
        }

        // Fixed-display GTO model via Vijeo-Frame directory.
        let opts_gto = NewProjectOptions {
            project_name: "GtoCompact".into(),
            model: Some("HMIGTO2310".into()),
            ..Default::default()
        };
        let (bytes_gto, out_gto) = create_project_bytes(&opts_gto, std::slice::from_ref(&frame_dir)).unwrap();
        assert_eq!(out_gto.family, "Target_HMIGTO");
        assert_eq!(out_gto.model, "Model_HMIGTO2310");
        assert_eq!(out_gto.resolution, "320x240");
        assert!(!out_gto.migration_changes.is_empty());
        let (_, mut cfb_gto) = open_vdz_bytes_as_cfb(&bytes_gto);
        let rep_gto = crate::vdz_validate::validate_cfb(&mut cfb_gto, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert!(rep_gto.valid && rep_gto.errors == 0, "{:?}", rep_gto.diagnostics);

        // Modular dual-Ethernet GTU model passing TargetInfo directory directly.
        let opts_gtu = NewProjectOptions {
            project_name: "GtuModular".into(),
            target_name: Some("HMI_GTU".into()),
            model: Some("HMIG3U:HMIDT642".into()),
            ip_address: Some("10.10.0.50".into()),
            subnet_mask: Some("255.255.255.0".into()),
            description: Some("Modular GTU station".into()),
            ..Default::default()
        };
        let (bytes_gtu, out_gtu) = create_project_bytes(&opts_gtu, std::slice::from_ref(&ti_dir)).unwrap();
        assert_eq!(out_gtu.family, "Target_HMIGTU");
        assert_eq!(out_gtu.model, "Model_HMIG3U");
        assert_eq!(out_gtu.target_name, "HMI_GTU");
        assert_eq!(out_gtu.ip_address.as_deref(), Some("10.10.0.50"));
        assert!(!out_gtu.migration_changes.is_empty());

        let (_, mut cfb_gtu) = open_vdz_bytes_as_cfb(&bytes_gtu);
        let doc = crate::swx::stream(&mut cfb_gtu, "/Targets/Target 1/PrimaryTarget/Document").unwrap();
        let layout = crate::swx::parse_target_doc_layout(&doc).unwrap();
        assert_eq!(layout.parsed_end, doc.len());
        let rep_gtu = crate::vdz_validate::validate_cfb(&mut cfb_gtu, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
        assert!(rep_gtu.valid && rep_gtu.errors == 0, "{:?}", rep_gtu.diagnostics);
    }
}
