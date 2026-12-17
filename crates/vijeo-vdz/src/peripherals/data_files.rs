//! Vijeo-Designer 6.3 DataFiles (`DataFiles.dll`) decoder, editor, and `.vdz` backup synchronizer.
//!
//! # Verified Binary Layout (`DataFiles.dll`, under `/Targets/<Target>/Component <M>/DataFileList/`)
//! - `DataFileList` (`FUN_60c25b54` Save / `FUN_60c26ca9` Load):
//!   `count: u32 | count × BSTR | trailing_zero: u8`
//!   Default categories: `["Sound", "Text", "FEP", "VIDEO", "BROWSER"]`.
//! - `DataFilesProperties` (`FUN_60c26e61` Save / `FUN_60c2549c` Load, 10 B):
//!   `version: u32 (6) | flags: u32 (0) | download_to: u16 (0=MainDrive, 1=SecondaryDrive, 2=OptionalDrive)`.
//! - `Sound/Data`, `Text/Data`, `VIDEO/Data` (`FUN_60c2d30e` Save / `FUN_60c2d03b` Load):
//!   `version: u32 (6) | count: u32 | count × (flags: u32, alias: BSTR, data_file_path: BSTR, [ver>5: timestamp: u64]) | trailing_zero: u8`.
//! - `BROWSER/Properties`, `FEP/Properties` (`FUN_60c32016` Save / `FUN_60c31de7` Load, 20 B when empty):
//!   `version: u32 (7) | option: u16 (0) | folder_path: BSTR | folder_date_stamp: u64`.
//! - Physical backup files inside `.vdz` ZIP (`FUN_60c2366f` `GetBackupDirectory`, `FUN_60c2b451`
//!   backup copy, and `FUN_60c2da28` Build All / resolver):
//!   `DataFilesBackup/T_<N>/{Sound,Text,Video}/<alias><ext>` (using `Format(L"%s\\%s%s", dir, alias, ext)`
//!   where `<ext>` is extracted from `DataFilePath`, e.g. `.wav`, `.txt`, `.mpg`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use vijeo_core::{VijeoError, VijeoResult};

use crate::swx;
use crate::vdz::{self, DataFileOp};
use crate::widgets::bin::{Reader, Writer};

use super::{ensure_storage, open_vdz_or_swx, target_main_component, target_storage_name, Cfb};

pub const DEFAULT_CATEGORIES: [&str; 5] = ["Sound", "Text", "FEP", "VIDEO", "BROWSER"];
pub const DATA_FILES_PROPERTIES_VERSION: u32 = 6;
pub const DATA_FILE_STREAM_VERSION: u32 = 6;
pub const FOLDER_PROPERTIES_VERSION: u32 = 7;

/// DataFile category supported by Vijeo-Designer 6.3 (`DataFiles.dll`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataFileCategory {
    Sound,
    Text,
    Video,
    Browser,
    Fep,
}

impl DataFileCategory {
    /// Storage name inside `.SwxCF` `DataFileList/<name>`.
    pub fn stream_storage_name(self) -> &'static str {
        match self {
            DataFileCategory::Sound => "Sound",
            DataFileCategory::Text => "Text",
            DataFileCategory::Video => "VIDEO",
            DataFileCategory::Browser => "BROWSER",
            DataFileCategory::Fep => "FEP",
        }
    }

    /// Folder name under `DataFilesBackup/T_<N>/` inside the `.vdz` ZIP (`DataFiles.dll` `FUN_60c2366f`).
    pub fn backup_dir_name(self) -> Option<&'static str> {
        match self {
            DataFileCategory::Sound => Some("Sound"),
            DataFileCategory::Text => Some("Text"),
            DataFileCategory::Video => Some("Video"),
            DataFileCategory::Browser => Some("Browser"),
            DataFileCategory::Fep => None,
        }
    }

    /// Returns true for file-list categories (`Sound`, `Text`, `Video`) backed by a `<Cat>/Data` stream.
    pub fn is_file_list(self) -> bool {
        matches!(self, DataFileCategory::Sound | DataFileCategory::Text | DataFileCategory::Video)
    }

    /// Parses a category name (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "sound" | "audio" => Some(DataFileCategory::Sound),
            "text" | "txt" => Some(DataFileCategory::Text),
            "video" => Some(DataFileCategory::Video),
            "browser" | "web" => Some(DataFileCategory::Browser),
            "fep" => Some(DataFileCategory::Fep),
            _ => None,
        }
    }
}

/// Download destination drive for target DataFiles (`DataFilesProperties` `u16`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataFileDownloadTo {
    MainDrive = 0,
    SecondaryDrive = 1,
    OptionalDrive = 2,
}

impl DataFileDownloadTo {
    pub fn from_raw(v: u16) -> Option<Self> {
        match v {
            0 => Some(DataFileDownloadTo::MainDrive),
            1 => Some(DataFileDownloadTo::SecondaryDrive),
            2 => Some(DataFileDownloadTo::OptionalDrive),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u16 {
        self as u16
    }
}

/// Decoded `DataFileList/DataFilesProperties` stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataFilesProperties {
    pub version: u32,
    pub flags: u32,
    pub download_to_raw: u16,
    pub download_to: Option<DataFileDownloadTo>,
}

impl Default for DataFilesProperties {
    fn default() -> Self {
        Self {
            version: DATA_FILES_PROPERTIES_VERSION,
            flags: 0,
            download_to_raw: 0,
            download_to: Some(DataFileDownloadTo::MainDrive),
        }
    }
}

/// Single registered file entry in `DataFileList/{Sound,Text,VIDEO}/Data`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataFileEntry {
    pub category: DataFileCategory,
    pub flags: u32,
    pub alias: String,
    pub data_file_path: String,
    /// Raw 64-bit timestamp stored by Vijeo (`version > 5`).
    pub timestamp: u64,
    /// Expected `.vdz` backup path (`DataFilesBackup/T_<N>/<Dir>/<alias><ext>`), if derivable.
    pub expected_backup_path: Option<String>,
    /// Whether a matching physical file was found in the `.vdz` ZIP (`None` when reading a bare `.SwxCF`).
    pub has_backup_in_vdz: Option<bool>,
}

/// Decoded `DataFileList/{BROWSER,FEP}/Properties` folder stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataFilesFolderConfig {
    pub category: DataFileCategory,
    pub version: u32,
    pub option: u16,
    pub folder_path: String,
    pub folder_date_stamp: u64,
}

/// Physical file found inside `DataFilesBackup/T_<N>/` in a `.vdz` archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataFileBackupEntry {
    pub zip_path: String,
    pub size_bytes: u64,
}

/// Complete DataFiles inventory for one target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataFilesInventory {
    pub target_index: usize,
    pub target_storage: String,
    pub component_path: String,
    pub categories: Vec<String>,
    pub properties: DataFilesProperties,
    pub entries: Vec<DataFileEntry>,
    pub folders: Vec<DataFilesFolderConfig>,
    pub backup_dir: Option<String>,
    pub backup_files: Vec<DataFileBackupEntry>,
}

/// Request to register a Sound, Text, or Video data file and bundle its backup in `.vdz`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddDataFileRequest {
    pub category: DataFileCategory,
    pub alias: String,
    /// Optional explicit filename inside `DataFilesBackup/T_<N>/<Cat>/<file_name>`.
    /// Derived from `source_path`, `data_file_path`, or `alias` if omitted.
    pub file_name: Option<String>,
    /// Optional disk path to read file contents from (used when `bytes` is `None`).
    pub source_path: Option<PathBuf>,
    /// Optional inline file bytes (takes precedence over `source_path`).
    pub bytes: Option<Vec<u8>>,
    /// Optional `DataFilePath` stored in `.SwxCF`. Defaults to `file_name` (or `source_path` filename).
    pub data_file_path: Option<String>,
    /// Optional `DataFilesProperties.download_to` override.
    pub download_to: Option<DataFileDownloadTo>,
    /// If true, replaces an existing entry with the same alias (case-insensitive).
    pub overwrite: bool,
}

/// Edits to `DataFilesProperties` and optional `BROWSER`/`FEP` folder properties.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataFilesPropertiesEdits {
    pub download_to: Option<DataFileDownloadTo>,
    pub browser_folder_path: Option<String>,
    pub fep_folder_path: Option<String>,
}

/// Result of adding or deleting a DataFile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataFileMutationOutcome {
    pub category: DataFileCategory,
    pub alias: String,
    pub data_file_path: String,
    pub backup_zip_path: Option<String>,
    pub total_in_category: usize,
}

// ============================================================================
// Low-level stream parsers & serializers
// ============================================================================

/// Parses `DataFileList/DataFileList` (`u32 count | count × BSTR | optional trailing u8`).
pub fn parse_data_file_list(bytes: &[u8]) -> Result<Vec<String>, String> {
    let mut r = Reader::new(bytes);
    let count = r.u32()? as usize;
    if count > 256 {
        return Err(format!("DataFileList: unreasonable category count {count}"));
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(r.bstr()?);
    }
    Ok(out)
}

/// Serializes `DataFileList/DataFileList` matching `DataFiles.dll` `FUN_60c25b54` (including trailing zero byte).
pub fn serialize_data_file_list(categories: &[String]) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(categories.len() as u32);
    for cat in categories {
        w.bstr(cat);
    }
    w.u8(0);
    w.o
}

/// Parses `DataFileList/DataFilesProperties`.
pub fn parse_data_files_properties(bytes: &[u8]) -> Result<DataFilesProperties, String> {
    let mut r = Reader::new(bytes);
    let version = r.u32()?;
    let flags = r.u32()?;
    let download_to_raw = r.u16()?;
    Ok(DataFilesProperties {
        version,
        flags,
        download_to_raw,
        download_to: DataFileDownloadTo::from_raw(download_to_raw),
    })
}

/// Serializes `DataFileList/DataFilesProperties` matching `DataFiles.dll` `FUN_60c26e61`.
pub fn serialize_data_files_properties(props: &DataFilesProperties) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(props.version);
    w.u32(props.flags);
    w.u16(props.download_to_raw);
    w.o
}

/// Raw entry in `Sound/Data`, `Text/Data`, or `VIDEO/Data`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawDataFileEntry {
    pub flags: u32,
    pub alias: String,
    pub data_file_path: String,
    pub timestamp: u64,
}

/// Parses `DataFileList/{Sound,Text,VIDEO}/Data`.
pub fn parse_data_file_category_stream(bytes: &[u8]) -> Result<(u32, Vec<RawDataFileEntry>), String> {
    let mut r = Reader::new(bytes);
    let version = r.u32()?;
    let count = r.u32()? as usize;
    if count > 65_536 {
        return Err(format!("DataFiles Data stream: unreasonable entry count {count}"));
    }
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let flags = r.u32()?;
        let alias = r.bstr()?;
        let data_file_path = r.bstr()?;
        let timestamp = if version > 5 {
            let b = r.bytes(8)?;
            u64::from_le_bytes(b.try_into().unwrap())
        } else {
            0
        };
        entries.push(RawDataFileEntry { flags, alias, data_file_path, timestamp });
    }
    Ok((version, entries))
}

/// Serializes `DataFileList/{Sound,Text,VIDEO}/Data` matching `DataFiles.dll` `FUN_60c2d30e`.
pub fn serialize_data_file_category_stream(version: u32, entries: &[RawDataFileEntry]) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(version);
    w.u32(entries.len() as u32);
    for entry in entries {
        w.u32(entry.flags);
        w.bstr(&entry.alias);
        w.bstr(&entry.data_file_path);
        if version > 5 {
            w.bytes(&entry.timestamp.to_le_bytes());
        }
    }
    w.u8(0);
    w.o
}

/// Parses `DataFileList/{BROWSER,FEP}/Properties`.
pub fn parse_data_files_folder_properties(
    category: DataFileCategory,
    bytes: &[u8],
) -> Result<DataFilesFolderConfig, String> {
    let mut r = Reader::new(bytes);
    let version = r.u32()?;
    let option = r.u16()?;
    let folder_path = r.bstr()?;
    let ts_bytes = r.bytes(8)?;
    let folder_date_stamp = u64::from_le_bytes(ts_bytes.try_into().unwrap());
    Ok(DataFilesFolderConfig { category, version, option, folder_path, folder_date_stamp })
}

/// Serializes `DataFileList/{BROWSER,FEP}/Properties` matching `DataFiles.dll` `FUN_60c32016`.
pub fn serialize_data_files_folder_properties(cfg: &DataFilesFolderConfig) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(cfg.version);
    w.u16(cfg.option);
    w.bstr(&cfg.folder_path);
    w.bytes(&cfg.folder_date_stamp.to_le_bytes());
    w.o
}

// ============================================================================
// High-level CFB & .vdz APIs
// ============================================================================

fn extract_basename(path_str: &str) -> Option<&str> {
    let trimmed = path_str.trim();
    if trimmed.is_empty() {
        return None;
    }
    let name = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    if name.is_empty() { None } else { Some(name) }
}

fn extract_extension(path_str: &str) -> &str {
    let Some(base) = extract_basename(path_str) else {
        return "";
    };
    match base.rfind('.') {
        Some(idx) => &base[idx..],
        None => "",
    }
}

fn validate_safe_alias(alias: &str) -> VijeoResult<()> {
    if alias.is_empty()
        || alias == "."
        || alias == ".."
        || alias.contains("..")
        || alias.contains(['\\', '/', '\0', ':', '*', '?', '"', '<', '>', '|', ','])
    {
        return Err(VijeoError::invalid("alias", format!("invalid data file alias '{alias}'")));
    }
    Ok(())
}

fn validate_safe_filename(name: &str) -> VijeoResult<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['\\', '/', '\0'])
        || name.contains("..")
    {
        return Err(VijeoError::invalid("file_name", format!("invalid data file name '{name}'")));
    }
    Ok(())
}

/// Vijeo-Designer 6.3 (`Error 2096`) requires `[Data Files][Text]` backups to be Unicode
/// (UTF-16LE with `0xFF 0xFE` BOM). If `bytes` is valid UTF-8 without a UTF-16 BOM, strips any
/// leading UTF-8 BOM (`\u{FEFF}`) and re-encodes as UTF-16LE with `0xFF 0xFE` BOM.
/// Already-UTF-16 payloads (`FF FE` / `FE FF`) and non-UTF-8 payloads are preserved unchanged.
fn normalize_text_data_file_bytes(bytes: Vec<u8>) -> Vec<u8> {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return bytes;
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return bytes;
    };
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut out = Vec::with_capacity(2 + text.len() * 2);
    out.extend_from_slice(&[0xFF, 0xFE]);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// Computes Vijeo's canonical `.vdz` backup path (`DataFiles.dll` `FUN_60c2b451` & `FUN_60c2da28`):
/// `DataFilesBackup/T_<N>/{Sound,Text,Video}/<alias><ext>`, where `<ext>` comes from `data_file_path`.
fn expected_backup_zip_path(
    backup_dir: Option<&str>,
    category: DataFileCategory,
    alias: &str,
    data_file_path: &str,
) -> Option<String> {
    let base = backup_dir?;
    let sub = category.backup_dir_name()?;
    let trimmed_alias = alias.trim();
    if trimmed_alias.is_empty() {
        return None;
    }
    let ext = extract_extension(data_file_path);
    Some(format!("{base}/{sub}/{trimmed_alias}{ext}"))
}

fn list_vdz_backup_entries(vdz_path: &Path, backup_dir: &str) -> VijeoResult<Vec<DataFileBackupEntry>> {
    let file = std::fs::File::open(vdz_path).map_err(|e| VijeoError::io(vdz_path, e))?;
    let mut za = zip::ZipArchive::new(file)
        .map_err(|e| VijeoError::io(vdz_path, format!("not a valid .vdz archive: {e}")))?;
    let prefix = format!("{}/", backup_dir.trim_end_matches('/').to_ascii_lowercase());
    let mut out = Vec::new();
    for i in 0..za.len() {
        let f = za.by_index(i).map_err(|e| VijeoError::io(vdz_path, e))?;
        let name = f.name().replace('\\', "/");
        if name.ends_with('/') {
            continue;
        }
        if name.to_ascii_lowercase().starts_with(&prefix) {
            out.push(DataFileBackupEntry { zip_path: name, size_bytes: f.size() });
        }
    }
    out.sort_by(|a, b| a.zip_path.cmp(&b.zip_path));
    Ok(out)
}

/// Lists all DataFiles registered in an open `.SwxCF` compound file for `target_index`.
pub fn list_data_files_from_cfb(cfb: &mut Cfb, target_index: usize) -> VijeoResult<DataFilesInventory> {
    let target_storage = target_storage_name(cfb, target_index)?;
    let component_path = target_main_component(cfb, target_index)?;
    let dfl_root = format!("{component_path}/DataFileList");
    let backup_dir = vdz::target_data_backup_dir(&target_storage);

    let categories = match swx::stream(cfb, &format!("{dfl_root}/DataFileList")) {
        Some(bytes) => parse_data_file_list(&bytes)
            .map_err(|e| VijeoError::Internal(format!("failed to parse DataFileList: {e}")))?,
        None => Vec::new(),
    };

    let properties = match swx::stream(cfb, &format!("{dfl_root}/DataFilesProperties")) {
        Some(bytes) => parse_data_files_properties(&bytes)
            .map_err(|e| VijeoError::Internal(format!("failed to parse DataFilesProperties: {e}")))?,
        None => DataFilesProperties::default(),
    };

    let mut entries = Vec::new();
    for cat in [DataFileCategory::Sound, DataFileCategory::Text, DataFileCategory::Video] {
        let path = format!("{dfl_root}/{}/Data", cat.stream_storage_name());
        if let Some(bytes) = swx::stream(cfb, &path) {
            let (_, raw_entries) = parse_data_file_category_stream(&bytes)
                .map_err(|e| VijeoError::Internal(format!("failed to parse {path}: {e}")))?;
            for raw in raw_entries {
                let expected =
                    expected_backup_zip_path(backup_dir.as_deref(), cat, &raw.alias, &raw.data_file_path);
                entries.push(DataFileEntry {
                    category: cat,
                    flags: raw.flags,
                    alias: raw.alias,
                    data_file_path: raw.data_file_path,
                    timestamp: raw.timestamp,
                    expected_backup_path: expected,
                    has_backup_in_vdz: None,
                });
            }
        }
    }

    let mut folders = Vec::new();
    for cat in [DataFileCategory::Browser, DataFileCategory::Fep] {
        let path = format!("{dfl_root}/{}/Properties", cat.stream_storage_name());
        if let Some(bytes) = swx::stream(cfb, &path) {
            let cfg = parse_data_files_folder_properties(cat, &bytes)
                .map_err(|e| VijeoError::Internal(format!("failed to parse {path}: {e}")))?;
            folders.push(cfg);
        }
    }

    Ok(DataFilesInventory {
        target_index,
        target_storage,
        component_path,
        categories,
        properties,
        entries,
        folders,
        backup_dir,
        backup_files: Vec::new(),
    })
}

/// Lists all DataFiles registered in a `.vdz` (or standalone `.SwxCF`) and cross-checks physical files
/// bundled in `DataFilesBackup/T_<N>/` when given a `.vdz` archive.
pub fn list_data_files(vdz_path: &Path, target_index: usize) -> VijeoResult<DataFilesInventory> {
    let mut cfb = open_vdz_or_swx(vdz_path)?;
    let mut inv = list_data_files_from_cfb(&mut cfb, target_index)?;

    let is_swx = vdz_path.to_string_lossy().to_ascii_lowercase().ends_with(".swxcf");
    if !is_swx {
        if let Some(ref bdir) = inv.backup_dir {
            let backups = list_vdz_backup_entries(vdz_path, bdir)?;
            let lower_set: std::collections::HashSet<String> =
                backups.iter().map(|b| b.zip_path.to_ascii_lowercase()).collect();
            for entry in &mut inv.entries {
                entry.has_backup_in_vdz = Some(
                    entry
                        .expected_backup_path
                        .as_ref()
                        .is_some_and(|p| lower_set.contains(&p.to_ascii_lowercase())),
                );
            }
            inv.backup_files = backups;
        }
    }
    Ok(inv)
}

/// Ensures `DataFileList` root, `DataFileList` stream, and `DataFilesProperties` stream exist.
fn ensure_data_file_list_scaffold(cfb: &mut Cfb, dfl_root: &str) -> VijeoResult<()> {
    ensure_storage(cfb, dfl_root)?;
    let list_stream = format!("{dfl_root}/DataFileList");
    if !cfb.is_stream(&list_stream) {
        let defaults: Vec<String> = DEFAULT_CATEGORIES.iter().map(|s| (*s).to_owned()).collect();
        swx::write_stream(cfb, &list_stream, &serialize_data_file_list(&defaults))?;
    }
    let props_stream = format!("{dfl_root}/DataFilesProperties");
    if !cfb.is_stream(&props_stream) {
        swx::write_stream(
            cfb,
            &props_stream,
            &serialize_data_files_properties(&DataFilesProperties::default()),
        )?;
    }
    Ok(())
}

/// Adds a Sound, Text, or Video data file into the in-memory `.SwxCF` and returns the corresponding
/// `.vdz` [`DataFileOp`] entries to keep `DataFilesBackup/T_<N>/<Category>/` in sync.
pub fn add_data_file_in_cfb(
    cfb: &mut Cfb,
    target_index: usize,
    req: &AddDataFileRequest,
) -> VijeoResult<(DataFileMutationOutcome, Vec<DataFileOp>)> {
    if !req.category.is_file_list() {
        return Err(VijeoError::invalid(
            "category",
            format!(
                "category {:?} uses folder properties rather than individual file entries; use edit_data_files_properties",
                req.category
            ),
        ));
    }
    let alias = req.alias.trim();
    validate_safe_alias(alias)?;

    let payload = if let Some(ref bytes) = req.bytes {
        bytes.clone()
    } else if let Some(ref src) = req.source_path {
        std::fs::read(src).map_err(|e| VijeoError::io(src, e))?
    } else {
        return Err(VijeoError::invalid(
            "bytes",
            "either bytes or source_path must be provided when adding a data file",
        ));
    };
    let payload = if req.category == DataFileCategory::Text {
        normalize_text_data_file_bytes(payload)
    } else {
        payload
    };

    let file_name = if let Some(ref name) = req.file_name {
        name.trim().to_owned()
    } else if let Some(ref src) = req.source_path {
        src.file_name()
            .and_then(|s| s.to_str())
            .map(str::to_owned)
            .ok_or_else(|| VijeoError::invalid("source_path", "source_path has no valid filename"))?
    } else if let Some(ref dfp) = req.data_file_path {
        extract_basename(dfp)
            .map(str::to_owned)
            .ok_or_else(|| VijeoError::invalid("data_file_path", "data_file_path has no valid filename"))?
    } else {
        alias.to_owned()
    };
    validate_safe_filename(&file_name)?;

    let stored_path = req
        .data_file_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| file_name.clone());

    let target_storage = target_storage_name(cfb, target_index)?;
    let component_path = target_main_component(cfb, target_index)?;
    let dfl_root = format!("{component_path}/DataFileList");
    ensure_data_file_list_scaffold(cfb, &dfl_root)?;

    let cat_storage = format!("{dfl_root}/{}", req.category.stream_storage_name());
    ensure_storage(cfb, &cat_storage)?;
    let data_stream = format!("{cat_storage}/Data");

    let (version, mut entries) = match swx::stream(cfb, &data_stream) {
        Some(bytes) => parse_data_file_category_stream(&bytes)
            .map_err(|e| VijeoError::Internal(format!("failed to parse {data_stream}: {e}")))?,
        None => (DATA_FILE_STREAM_VERSION, Vec::new()),
    };

    let mut ops = Vec::new();
    let backup_dir = vdz::target_data_backup_dir(&target_storage);

    if let Some(pos) = entries.iter().position(|e| e.alias.eq_ignore_ascii_case(alias)) {
        if !req.overwrite {
            return Err(VijeoError::invalid(
                "alias",
                format!("data file alias '{alias}' already exists in {:?}; set overwrite=true to replace", req.category),
            ));
        }
        // Remove old backup file if its `<alias><ext>` path differs from the new one.
        if let Some(old_zip) = expected_backup_zip_path(
            backup_dir.as_deref(),
            req.category,
            &entries[pos].alias,
            &entries[pos].data_file_path,
        ) {
            let new_zip = expected_backup_zip_path(backup_dir.as_deref(), req.category, alias, &stored_path);
            if new_zip.as_deref().map(|n| !n.eq_ignore_ascii_case(&old_zip)).unwrap_or(true) {
                ops.push(DataFileOp::Remove { zip_path: old_zip });
            }
        }
        entries[pos] = RawDataFileEntry {
            flags: 0,
            alias: alias.to_owned(),
            data_file_path: stored_path.clone(),
            timestamp: 0,
        };
    } else {
        entries.push(RawDataFileEntry {
            flags: 0,
            alias: alias.to_owned(),
            data_file_path: stored_path.clone(),
            timestamp: 0,
        });
    }

    let serialized = serialize_data_file_category_stream(version.max(DATA_FILE_STREAM_VERSION), &entries);
    swx::write_stream(cfb, &data_stream, &serialized)?;

    if let Some(dl) = req.download_to {
        let props_stream = format!("{dfl_root}/DataFilesProperties");
        let mut props = swx::stream(cfb, &props_stream)
            .and_then(|b| parse_data_files_properties(&b).ok())
            .unwrap_or_default();
        props.download_to_raw = dl.to_raw();
        props.download_to = Some(dl);
        swx::write_stream(cfb, &props_stream, &serialize_data_files_properties(&props))?;
    }

    let backup_zip_path = expected_backup_zip_path(backup_dir.as_deref(), req.category, alias, &stored_path);
    if let Some(ref zp) = backup_zip_path {
        ops.push(DataFileOp::Put { zip_path: zp.clone(), bytes: payload });
    }

    Ok((
        DataFileMutationOutcome {
            category: req.category,
            alias: alias.to_owned(),
            data_file_path: stored_path,
            backup_zip_path,
            total_in_category: entries.len(),
        },
        ops,
    ))
}

/// Deletes a Sound, Text, or Video data file (matched case-insensitively by alias or filename)
/// from the in-memory `.SwxCF` and returns the `.vdz` [`DataFileOp::Remove`] entry.
pub fn delete_data_file_in_cfb(
    cfb: &mut Cfb,
    target_index: usize,
    category: DataFileCategory,
    alias_or_filename: &str,
) -> VijeoResult<(DataFileMutationOutcome, Vec<DataFileOp>)> {
    if !category.is_file_list() {
        return Err(VijeoError::invalid(
            "category",
            format!("category {:?} does not store individual data file entries", category),
        ));
    }
    let needle = alias_or_filename.trim();
    if needle.is_empty() {
        return Err(VijeoError::invalid("alias_or_filename", "identifier must not be empty"));
    }

    let target_storage = target_storage_name(cfb, target_index)?;
    let component_path = target_main_component(cfb, target_index)?;
    let data_stream = format!(
        "{component_path}/DataFileList/{}/Data",
        category.stream_storage_name()
    );
    let bytes = swx::stream(cfb, &data_stream).ok_or_else(|| {
        VijeoError::invalid("category", format!("no data files stream found at {data_stream}"))
    })?;
    let (version, mut entries) = parse_data_file_category_stream(&bytes)
        .map_err(|e| VijeoError::Internal(format!("failed to parse {data_stream}: {e}")))?;

    let pos = entries
        .iter()
        .position(|e| {
            e.alias.eq_ignore_ascii_case(needle)
                || extract_basename(&e.data_file_path)
                    .is_some_and(|b| b.eq_ignore_ascii_case(needle))
        })
        .ok_or_else(|| {
            VijeoError::invalid(
                "alias_or_filename",
                format!("data file '{needle}' not found in {:?}", category),
            )
        })?;

    let removed = entries.remove(pos);
    let serialized = serialize_data_file_category_stream(version, &entries);
    swx::write_stream(cfb, &data_stream, &serialized)?;

    let backup_dir = vdz::target_data_backup_dir(&target_storage);
    let backup_zip_path =
        expected_backup_zip_path(backup_dir.as_deref(), category, &removed.alias, &removed.data_file_path);
    let mut ops = Vec::new();
    if let Some(ref zp) = backup_zip_path {
        ops.push(DataFileOp::Remove { zip_path: zp.clone() });
    }

    Ok((
        DataFileMutationOutcome {
            category,
            alias: removed.alias,
            data_file_path: removed.data_file_path,
            backup_zip_path,
            total_in_category: entries.len(),
        },
        ops,
    ))
}

/// Edits `DataFilesProperties` (`download_to`) and/or `BROWSER` / `FEP` folder paths in the in-memory `.SwxCF`.
pub fn edit_data_files_properties(
    cfb: &mut Cfb,
    target_index: usize,
    edits: &DataFilesPropertiesEdits,
) -> VijeoResult<DataFilesProperties> {
    let component_path = target_main_component(cfb, target_index)?;
    let dfl_root = format!("{component_path}/DataFileList");
    ensure_data_file_list_scaffold(cfb, &dfl_root)?;

    let props_stream = format!("{dfl_root}/DataFilesProperties");
    let mut props = swx::stream(cfb, &props_stream)
        .and_then(|b| parse_data_files_properties(&b).ok())
        .unwrap_or_default();

    if let Some(dl) = edits.download_to {
        props.download_to_raw = dl.to_raw();
        props.download_to = Some(dl);
        swx::write_stream(cfb, &props_stream, &serialize_data_files_properties(&props))?;
    }

    for (cat, new_path) in [
        (DataFileCategory::Browser, edits.browser_folder_path.as_deref()),
        (DataFileCategory::Fep, edits.fep_folder_path.as_deref()),
    ] {
        if let Some(folder_path) = new_path {
            let folder_storage = format!("{dfl_root}/{}", cat.stream_storage_name());
            ensure_storage(cfb, &folder_storage)?;
            let stream_path = format!("{folder_storage}/Properties");
            let mut cfg = swx::stream(cfb, &stream_path)
                .and_then(|b| parse_data_files_folder_properties(cat, &b).ok())
                .unwrap_or(DataFilesFolderConfig {
                    category: cat,
                    version: FOLDER_PROPERTIES_VERSION,
                    option: 0,
                    folder_path: String::new(),
                    folder_date_stamp: 0,
                });
            cfg.folder_path = folder_path.to_owned();
            swx::write_stream(cfb, &stream_path, &serialize_data_files_folder_properties(&cfg))?;
        }
    }

    Ok(props)
}

fn write_vdz_maybe_in_place(src: &Path, dest: &Path, swx_bytes: &[u8], ops: &[DataFileOp]) -> VijeoResult<()> {
    let same = src == dest
        || (src.exists()
            && dest.exists()
            && std::fs::canonicalize(src).ok() == std::fs::canonicalize(dest).ok());
    if same {
        let tmp = dest.with_extension("vdz.tmp");
        let res = vdz::replace_swx_and_data_files(src, &tmp, swx_bytes, ops);
        if let Err(e) = res {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        std::fs::rename(&tmp, dest).map_err(|e| VijeoError::io(dest, e))?;
        Ok(())
    } else {
        vdz::replace_swx_and_data_files(src, dest, swx_bytes, ops)
    }
}

/// Adds a Sound, Text, or Video data file to `vdz_src` and writes the updated archive to `vdz_dest`
/// (which may equal `vdz_src` for safe atomic in-place update), keeping `.SwxCF` and `DataFilesBackup/T_<N>/` in sync.
pub fn add_data_file(
    vdz_src: &Path,
    vdz_dest: &Path,
    target_index: usize,
    req: &AddDataFileRequest,
) -> VijeoResult<DataFileMutationOutcome> {
    let mut cfb = swx::open_vdz(vdz_src)?;
    let (outcome, ops) = add_data_file_in_cfb(&mut cfb, target_index, req)?;
    let swx_bytes = swx::into_bytes(cfb)?;
    write_vdz_maybe_in_place(vdz_src, vdz_dest, &swx_bytes, &ops)?;
    Ok(outcome)
}

/// Deletes a Sound, Text, or Video data file from `vdz_src` and writes the updated archive to `vdz_dest`
/// (which may equal `vdz_src`), removing both the `.SwxCF` registry entry and its `DataFilesBackup/T_<N>/` file.
pub fn delete_data_file(
    vdz_src: &Path,
    vdz_dest: &Path,
    target_index: usize,
    category: DataFileCategory,
    alias_or_filename: &str,
) -> VijeoResult<DataFileMutationOutcome> {
    let mut cfb = swx::open_vdz(vdz_src)?;
    let (outcome, ops) = delete_data_file_in_cfb(&mut cfb, target_index, category, alias_or_filename)?;
    let swx_bytes = swx::into_bytes(cfb)?;
    write_vdz_maybe_in_place(vdz_src, vdz_dest, &swx_bytes, &ops)?;
    Ok(outcome)
}
