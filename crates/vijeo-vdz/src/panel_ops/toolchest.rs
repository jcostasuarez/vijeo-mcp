//! Offline Vijeo-Designer 6.3 Toolchest browser, inspector, and `.SwxCF` insertion engine.
//!
//! Vijeo-Designer 6.3 stores Toolchest libraries as `TCParts.tcp` OLE/CFB compound files arranged
//! in category folders under `Vijeo-Frame\Toolchest` (built-in) and
//! `C:\Users\Public\Documents\Vijeo-Designer 6.3\ToolChest` (user). Each `TCParts.tcp` archive
//! contains:
//! - `ImagesAndNames`: part display names, descriptions, default dimensions, thumbnails, and
//!   (in v4 archives) the `PartNNN` stream ID table.
//! - `Part<N>`: an 8-byte prefix followed by a nested CFB compound file with
//!   `/ObjectData/ObjectData` (or `/ObjectData/WindowObject` for full-panel templates) and
//!   optional `/DetachedTagSet`.
//!
//! This module provides:
//! - [`default_toolchest_dirs`]: discovers built-in and user Vijeo-Designer 6.3 Toolchest roots.
//! - [`list_toolchest_parts`]: browses and filters parts across all roots without launching Vijeo.
//! - [`resolve_toolchest_part_path`]: resolves a `Category\PartNNN` or `Category\Name` query into
//!   an addressable `<TCParts.tcp>#<PartNNN>` path.
//! - [`inspect_toolchest_part`]: decodes widget trees, `SmartObject` definitions and properties,
//!   dimensions, embedded texts, embedded BMP/EMF bitmaps, and bindable parameters offline.
//! - [`insert_toolchest_part_offline`]: converts modern v3 Toolchest parts (SmartObjects, Groups,
//!   Images, Switches, Lamps, shapes, etc.) and legacy v2 `Image Library` EMF/BMP parts into valid
//!   on-disk `PanelObjects` nodes inside `.SwxCF`, registering `CSOItem` definitions in
//!   `SOManager/SOManagerData`, allocating `LangManagerData` strings/fonts, remapping `ObjectID`s,
//!   applying position/size/name/bindings, and updating `StatusFlags`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use vijeo_core::{VijeoError, VijeoResult};

use crate::langdb::LangTable;
use crate::objects::{guid_bytes, guid_str, Clip, Node, PanelObjects, EMPTY_EXTENSION, LEGACY, PANEL};
use crate::screens;
use crate::tagdb::TagDb;
use crate::widgets::alarm_summary::AlarmSummary;
use crate::widgets::bargraph::BarGraph;
use crate::widgets::bin::{Reader, Writer};
use crate::widgets::display::{self, DataDisplay};
use crate::widgets::hmi::{ImageInfo, LabelStorage, LanguageDataList};
use crate::widgets::image::{Image, ImagePayload, EMF_TAG, GUID_IMAGE, GUID_IMAGE_OLD};
use crate::widgets::lamp::{self, Lamp};
use crate::widgets::meter::Meter;
use crate::widgets::shapes::{self, Color};
use crate::widgets::smartobj::{self, Limits, PropInput, PropValue, SoItem, Tail};
use crate::widgets::switch::{self, Switch};

use super::clip::free_name;
use super::disk::{scale_node, set_properties_offline, set_text_offline};
use super::links::{resolve_expr_oid, resolve_node_links, resolve_var_link};
use super::status::{
    collect_panel_var_ids, comp_dir_of, load_tagdb, panel_walk, ObjectIds, StatusFlags,
};
use super::{Cfb, OfflinePanelInsertResult};

const TCPARTS_FILE: &str = "TCParts.tcp";
const CFB_MAGIC: [u8; 4] = [0xD0, 0xCF, 0x11, 0xE0];
const SO_MANAGER_VERSION: u32 = 9;
const GROUP_VERSION_DISK: u32 = 9;

// ---------------------------------------------------------------------------------------------------------------
// Public data structures
// ---------------------------------------------------------------------------------------------------------------

/// High-level classification of a Toolchest part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolchestPartKind {
    /// SmartObject group (`SmartObjectAnim` + embedded `CSOItem` definition).
    SmartObject,
    /// Modern v3 graphical object or plain group (Switch, Lamp, Group, shapes, etc.).
    Object,
    /// Standalone image (`GUID_IMAGE` v13–v15 or legacy v2 `GUID_IMAGE_OLD` EMF/BMP).
    Image,
    /// Full-panel template (`ObjectData/WindowObject`), not insertable as a widget.
    Panel,
    /// Legacy v2 non-image object (not insertable offline).
    Legacy,
    /// Unrecognized or corrupted part payload.
    Unknown,
}

impl ToolchestPartKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ToolchestPartKind::SmartObject => "smart_object",
            ToolchestPartKind::Object => "object",
            ToolchestPartKind::Image => "image",
            ToolchestPartKind::Panel => "panel",
            ToolchestPartKind::Legacy => "legacy",
            ToolchestPartKind::Unknown => "unknown",
        }
    }
}

/// Summary entry returned by [`list_toolchest_parts`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolchestPartEntry {
    /// Stable identifier (`<Category>\<StreamName>`, e.g., `DateTime\Part350`).
    pub id: String,
    /// Human-readable display name from `ImagesAndNames` (or stream name if absent).
    pub name: String,
    /// Part description from `ImagesAndNames` (may be empty).
    pub description: String,
    /// Relative category/library folder path (e.g., `DateTime`, `Graph\BarGraph\Vertical`).
    pub category: String,
    /// Stream name inside `TCParts.tcp` (e.g., `Part350`), or file stem for standalone files.
    pub stream_name: String,
    /// Path to the containing `.tcp` archive (or standalone part file) on disk.
    pub archive_path: PathBuf,
    /// Addressable path (`<archive_path>#<stream_name>`) accepted directly by
    /// [`inspect_toolchest_part`] and [`insert_toolchest_part_offline`].
    pub part_path: PathBuf,
    /// Classification of the part payload.
    pub kind: ToolchestPartKind,
    /// Default width in pixels (from `ImagesAndNames` or decoded bounds), if available.
    pub width: Option<i32>,
    /// Default height in pixels (from `ImagesAndNames` or decoded bounds), if available.
    pub height: Option<i32>,
    /// Raw byte size of the part stream.
    pub size: u64,
}

/// One node in a Toolchest part's widget tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolchestWidgetNode {
    pub name: String,
    pub kind: String,
    pub guid: String,
    pub class_version: Option<u32>,
    /// Inclusive bounding rectangle `[left, top, right, bottom]`.
    pub rect: [i32; 4],
    pub width: i32,
    pub height: i32,
    pub texts: Vec<String>,
    pub has_embedded_image: bool,
    pub children: Vec<ToolchestWidgetNode>,
}

/// Bindable parameter (SmartObject placeholder/property or standard widget property).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolchestBindableParam {
    /// Parameter identifier used as a key in [`ToolchestInsertOptions::bindings`].
    pub id: String,
    /// Human-readable label (English or first available language).
    pub label: Option<String>,
    /// Property type (`variable`, `combo`, `color`, `int`, `bool`, `text`, `font`, `alarm_group`, ...).
    pub param_type: String,
    /// Default value serialized as string.
    pub default_value: String,
    /// Whether this parameter is a variable binding that is active (not disabled by default combo mode).
    pub required: bool,
    /// Whether this parameter is currently disabled by a default combo option.
    pub disabled_by_default: bool,
    /// Valid combo options formatted as `"<value> '<label>'"` when applicable.
    pub combo_options: Vec<String>,
    /// Numeric range or max-length constraint description, if defined.
    pub limits: Option<String>,
}

/// Detailed SmartObject metadata extracted from `SmartObjectAnim` + `CSOItem` + instance properties.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolchestSmartObjectInfo {
    pub item_id: String,
    pub description: String,
    pub item_version: String,
    pub base_class: String,
    pub min_width: u32,
    pub min_height: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub properties: Vec<ToolchestBindableParam>,
}

/// Embedded bitmap/metafile metadata discovered inside a Toolchest part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolchestBitmapInfo {
    /// Object name or slot that owns this image.
    pub owner: String,
    /// Image format (`"BMP"` or `"EMF"`).
    pub format: String,
    /// Raw payload length in bytes.
    pub byte_len: usize,
    /// Original import path stored inside the widget, if any.
    pub original_path: String,
    /// Width in pixels, if known.
    pub width: Option<i32>,
    /// Height in pixels, if known.
    pub height: Option<i32>,
}

/// Detailed offline inspection of a Toolchest part returned by [`inspect_toolchest_part`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolchestPartInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub stream_name: String,
    pub archive_path: PathBuf,
    pub part_path: PathBuf,
    pub kind: ToolchestPartKind,
    pub size: u64,
    pub width: i32,
    pub height: i32,
    pub anchor: (i32, i32),
    /// Whether [`insert_toolchest_part_offline`] can insert this part directly into `.SwxCF`.
    pub insertable_offline: bool,
    /// Diagnostic notes explaining offline insertion behavior or limitations.
    pub offline_notes: Vec<String>,
    /// Decoded top-level widget tree.
    pub objects: Vec<ToolchestWidgetNode>,
    /// SmartObject definition and instance properties (when top-level or nested SmartObject exists).
    pub smart_object: Option<ToolchestSmartObjectInfo>,
    /// All bindable parameters/properties accepted via [`ToolchestInsertOptions::bindings`].
    pub bindable_params: Vec<ToolchestBindableParam>,
    /// Deduplicated human-readable text strings inside the part.
    pub texts: Vec<String>,
    /// Embedded BMP/EMF images found inside the part.
    pub bitmaps: Vec<ToolchestBitmapInfo>,
}

/// Options for [`insert_toolchest_part_offline`].
#[derive(Debug, Clone)]
pub struct ToolchestInsertOptions<'a> {
    /// Addressable part path (e.g., `...\DateTime\TCParts.tcp#Part350`, `...\DateTime\Part350`,
    /// or standalone part file).
    pub part_path: &'a Path,
    /// Target X coordinate (top-left of inserted part).
    pub x: i32,
    /// Target Y coordinate (top-left of inserted part).
    pub y: i32,
    /// Optional target width in pixels (scales the inserted part when set).
    pub width: Option<i32>,
    /// Optional target height in pixels (scales the inserted part when set).
    pub height: Option<i32>,
    /// Optional explicit name for the top-level inserted object (auto-deduplicated when `None`).
    pub name: Option<&'a str>,
    /// Optional SmartObject property or widget property/variable bindings (`key -> value`).
    pub bindings: &'a BTreeMap<String, String>,
    /// When `true`, validates and computes changes without mutating `.SwxCF`.
    pub dry_run: bool,
}

// ---------------------------------------------------------------------------------------------------------------
// Discovery: default Toolchest roots
// ---------------------------------------------------------------------------------------------------------------

/// Locates standard Vijeo-Designer 6.3 Toolchest directories on the local machine
/// (built-in installation libraries and public/user ToolChest directories, if present).
///
/// Respects the optional `VIJEO_TOOLCHEST_DIR` environment variable as an additional high-priority root.
pub fn default_toolchest_dirs() -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(env_dir) = std::env::var("VIJEO_TOOLCHEST_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            candidates.push(PathBuf::from(trimmed));
        }
    }
    if let Ok(frame_env) = std::env::var("VIJEO_FRAME_DIR") {
        let trimmed = frame_env.trim();
        if !trimmed.is_empty() {
            candidates.push(PathBuf::from(trimmed).join("Toolchest"));
        }
    }
    for base in [
        r"C:\Program Files (x86)\Schneider Electric\Vijeo-Designer 6.3\Vijeo-Frame\Toolchest",
        r"C:\Program Files\Schneider Electric\Vijeo-Designer 6.3\Vijeo-Frame\Toolchest",
        r"C:\Users\Public\Documents\Vijeo-Designer 6.3\ToolChest",
    ] {
        candidates.push(PathBuf::from(base));
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let trimmed = profile.trim();
        if !trimmed.is_empty() {
            candidates.push(
                PathBuf::from(trimmed)
                    .join("Documents")
                    .join("Vijeo-Designer 6.3")
                    .join("ToolChest"),
            );
        }
    }

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for dir in candidates {
        if !dir.is_dir() {
            continue;
        }
        let key = dir.to_string_lossy().to_ascii_lowercase();
        if seen.insert(key) {
            out.push(dir);
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// `ImagesAndNames` stream parser (v3 and v4)
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ImageNameRecord {
    name: String,
    description: String,
    width: i32,
    height: i32,
    tag: String,
}

#[derive(Debug, Clone)]
struct ImagesAndNamesIndex {
    /// Map from `Part<N>` stream name (lowercase) -> metadata record.
    by_stream: BTreeMap<String, ImageNameRecord>,
}

fn read_mfc_cstring(b: &[u8], p: &mut usize) -> Option<String> {
    if b.get(*p..*p + 3) != Some(&[0xFF, 0xFE, 0xFF]) {
        return None;
    }
    let b3 = *b.get(*p + 3)?;
    let (hdr, count) = if b3 < 0xFF {
        (4usize, b3 as usize)
    } else {
        let lo = *b.get(*p + 4)?;
        let hi = *b.get(*p + 5)?;
        let n16 = u16::from_le_bytes([lo, hi]) as usize;
        if n16 == 0xFFFF {
            return None;
        }
        (6usize, n16)
    };
    let start = *p + hdr;
    let end = start.checked_add(count.checked_mul(2)?)?;
    let slice = b.get(start..end)?;
    let units: Vec<u16> = slice
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    *p = end;
    Some(String::from_utf16_lossy(&units))
}

fn parse_images_and_names(raw: &[u8], sorted_parts: &[String]) -> Option<ImagesAndNamesIndex> {
    if raw.len() < 12 {
        return None;
    }
    let _version = u32::from_le_bytes(raw[0..4].try_into().ok()?);
    let _next_id = u32::from_le_bytes(raw[4..8].try_into().ok()?);
    let count = u32::from_le_bytes(raw[8..12].try_into().ok()?) as usize;
    if count > 65_536 {
        return None;
    }
    let mut p = 12usize;
    let mut records = Vec::with_capacity(count);
    for _ in 0..count {
        let name = read_mfc_cstring(raw, &mut p)?;
        let description = read_mfc_cstring(raw, &mut p)?;
        if p + 10 > raw.len() {
            return None;
        }
        let width = u32::from_le_bytes(raw[p..p + 4].try_into().ok()?) as i32;
        let height = u32::from_le_bytes(raw[p + 4..p + 8].try_into().ok()?) as i32;
        let _unk = u16::from_le_bytes(raw[p + 8..p + 10].try_into().ok()?);
        p += 10;
        let tag = read_mfc_cstring(raw, &mut p).unwrap_or_default();
        records.push(ImageNameRecord { name, description, width, height, tag });
    }

    // In v4 archives, two BMP thumbnail lists are followed by an MFC count + u32 part ID array.
    let mut part_ids: Option<Vec<u32>> = None;
    let mut q = p;
    let mut skipped_bmps = true;
    for _ in 0..2 {
        if q + 4 > raw.len() {
            skipped_bmps = false;
            break;
        }
        let n_bmps = u32::from_le_bytes(raw[q..q + 4].try_into().ok()?) as usize;
        q += 4;
        for _ in 0..n_bmps {
            if q + 6 > raw.len() || &raw[q..q + 2] != b"BM" {
                skipped_bmps = false;
                break;
            }
            let bmp_len = u32::from_le_bytes(raw[q + 2..q + 6].try_into().ok()?) as usize;
            if bmp_len < 14 || q + bmp_len > raw.len() {
                skipped_bmps = false;
                break;
            }
            q += bmp_len;
        }
        if !skipped_bmps {
            break;
        }
    }
    if skipped_bmps && q + 2 <= raw.len() {
        let c16 = u16::from_le_bytes(raw[q..q + 2].try_into().ok()?) as usize;
        q += 2;
        let n_ids = if c16 == 0xFFFF {
            if q + 4 > raw.len() {
                0
            } else {
                let c32 = u32::from_le_bytes(raw[q..q + 4].try_into().ok()?) as usize;
                q += 4;
                c32
            }
        } else {
            c16
        };
        if n_ids > 0 && q + n_ids * 4 == raw.len() {
            let mut ids = Vec::with_capacity(n_ids);
            for i in 0..n_ids {
                let off = q + i * 4;
                ids.push(u32::from_le_bytes(raw[off..off + 4].try_into().ok()?));
            }
            part_ids = Some(ids);
        }
    }

    let mut by_stream = BTreeMap::new();
    if let Some(ids) = part_ids {
        for (rec, id) in records.into_iter().zip(ids) {
            by_stream.insert(format!("part{id}"), rec);
        }
    } else {
        for (rec, stream) in records.into_iter().zip(sorted_parts.iter()) {
            by_stream.insert(stream.to_ascii_lowercase(), rec);
        }
    }
    Some(ImagesAndNamesIndex { by_stream })
}

// ---------------------------------------------------------------------------------------------------------------
// Legacy v2 `GUID_IMAGE_OLD` parser and upgrade to modern v15 `GUID_IMAGE`
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct LegacyV2Image {
    name: String,
    anchor: (i32, i32),
    rect: [i32; 4],
    original_path: String,
    trans_flags: u8,
    mode_flags: u8,
    color_depth: u16,
    transparent_color: Color,
    is_emf: bool,
    payload: Vec<u8>,
}

/// Parses a legacy v2 `GUID_IMAGE_OLD` (`{B926ADF7-AF05-11D2-8CDB-00A0C9A0FF8F}`) `ObjectData`
/// stream as used by all 3,621 `Image Library` parts in Vijeo-Designer 6.3.
fn parse_legacy_v2_image_object_data(od: &[u8]) -> Result<LegacyV2Image, String> {
    if od.len() < 80 {
        return Err("legacy image ObjectData is too short".into());
    }
    let ax = i32::from_le_bytes(od[0..4].try_into().unwrap());
    let ay = i32::from_le_bytes(od[4..8].try_into().unwrap());
    let guid = guid_str(&od[8..24]);
    if guid != GUID_IMAGE_OLD {
        return Err(format!("legacy v2 object {guid} is not a supported Image Library object"));
    }
    if od[24] != 2 {
        return Err(format!("expected header version 2, got {}", od[24]));
    }
    let l = f64::from_le_bytes(od[29..37].try_into().unwrap()).round() as i32;
    let t = f64::from_le_bytes(od[37..45].try_into().unwrap()).round() as i32;
    let r = f64::from_le_bytes(od[45..53].try_into().unwrap()).round() as i32;
    let b = f64::from_le_bytes(od[53..61].try_into().unwrap()).round() as i32;

    let nlen = u32::from_le_bytes(od[61..65].try_into().unwrap()) as usize;
    if nlen < 2 || !nlen.is_multiple_of(2) || 65 + nlen + 16 > od.len() {
        return Err("invalid legacy v2 object name length".into());
    }
    let name_units: Vec<u16> = od[65..65 + nlen - 2]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    let name = String::from_utf16_lossy(&name_units);
    let mut p = 65 + nlen;
    let flags = *od.get(p).ok_or("truncated legacy v2 flags")?;
    p += 1;

    if flags & 1 != 0 {
        // Rare v2 header extension (5 icons in Image Library\Icons and Bitmaps): locate the
        // class version (`8|9|10`) immediately preceding the BSTR original path.
        let mut found = None;
        let scan_end = od.len().min(p + 128);
        for cand in p..scan_end.saturating_sub(12) {
            let cver = u32::from_le_bytes(od[cand..cand + 4].try_into().unwrap());
            let plen = u32::from_le_bytes(od[cand + 4..cand + 8].try_into().unwrap()) as usize;
            if matches!(cver, 8..=10)
                && (4..=512).contains(&plen)
                && plen.is_multiple_of(2)
                && cand + 8 + plen <= od.len()
                && od[cand + 8 + plen - 2..cand + 8 + plen] == [0, 0]
            {
                found = Some(cand);
                break;
            }
        }
        p = found.ok_or("could not locate class data after legacy v2 extension")?;
    } else {
        p += 11;
    }

    if p + 8 > od.len() {
        return Err("truncated legacy v2 image class header".into());
    }
    let cver = u32::from_le_bytes(od[p..p + 4].try_into().unwrap());
    p += 4;
    if !matches!(cver, 8..=10) {
        return Err(format!("unsupported legacy v2 image class version {cver}"));
    }
    let plen = u32::from_le_bytes(od[p..p + 4].try_into().unwrap()) as usize;
    p += 4;
    if p + plen > od.len() || (plen > 0 && !plen.is_multiple_of(2)) {
        return Err("invalid legacy v2 image original path".into());
    }
    let original_path = if plen >= 2 {
        let units: Vec<u16> = od[p..p + plen - 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::new()
    };
    p += plen;
    if cver < 10 {
        p += 4;
    }
    if p + 4 + 4 + 2 + 32 + 4 + 12 > od.len() {
        return Err("truncated legacy v2 image body".into());
    }
    let trans_flags = od[p];
    let mode_flags = od[p + 1];
    let format_flags = od[p + 2];
    let _extra_flags = od[p + 3];
    p += 4;
    let _reserved = u32::from_le_bytes(od[p..p + 4].try_into().unwrap());
    p += 4;
    let color_depth = u16::from_le_bytes(od[p..p + 2].try_into().unwrap());
    p += 2;
    // Skip legacy padding/bounds block (32 bytes).
    p += 32;
    let transparent_color = Color(u32::from_le_bytes(od[p..p + 4].try_into().unwrap()));
    p += 4;
    // Skip legacy u32(1), u32(0), save_flags.
    p += 12;

    let is_emf = format_flags & 0x08 != 0;
    let payload = if is_emf {
        if p + 8 > od.len() {
            return Err("truncated legacy v2 EMF header".into());
        }
        let tag = u32::from_le_bytes(od[p..p + 4].try_into().unwrap());
        if tag != EMF_TAG {
            return Err(format!("unexpected legacy EMF tag {tag:#x}"));
        }
        let n = u32::from_le_bytes(od[p + 4..p + 8].try_into().unwrap()) as usize;
        p += 8;
        if p + n > od.len() || n < 44 || &od[p + 40..p + 44] != b" EMF" {
            return Err("invalid legacy EMF payload".into());
        }
        od[p..p + n].to_vec()
    } else {
        if p + 4 > od.len() {
            return Err("truncated legacy v2 BMP header".into());
        }
        let n = u32::from_le_bytes(od[p..p + 4].try_into().unwrap()) as usize;
        p += 4;
        if p + n > od.len() || n < 54 || &od[p..p + 2] != b"BM" {
            return Err("invalid legacy BMP payload".into());
        }
        od[p..p + n].to_vec()
    };

    let w = (r - l).max(1);
    let h = (b - t).max(1);
    let rect = [l, t, l + w - 1, t + h - 1];
    Ok(LegacyV2Image {
        name,
        anchor: (ax, ay),
        rect,
        original_path,
        trans_flags,
        mode_flags,
        color_depth,
        transparent_color,
        is_emf,
        payload,
    })
}

impl LegacyV2Image {
    /// Upgrades a legacy v2 `Image Library` object into a modern Vijeo 6.3 v15 `Image` (`GUID_IMAGE`)
    /// node with embedded BMP/EMF payload (`save_flags = 9`).
    fn to_modern_v15_node(&self, fallback_name: &str) -> Result<Node, String> {
        let name = sanitize_object_name(if self.name.trim().is_empty() { fallback_name } else { &self.name });
        let w = (self.rect[2] - self.rect[0] + 1).max(1);
        let h = (self.rect[3] - self.rect[1] + 1).max(1);
        let img = Image {
            version: 15,
            original_path: if self.original_path.is_empty() {
                if self.is_emf { "Clipboard Enhanced Metafile".into() } else { format!("{name}.bmp") }
            } else {
                self.original_path.clone()
            },
            trans_flags: self.trans_flags & 0x01,
            mode_flags: if self.mode_flags & 0x01 != 0 { 0x19 } else { 0x18 },
            format_flags: if self.is_emf { 0x8C } else { 0x84 },
            extra_flags: if self.is_emf { 0x8C } else { 0x0C },
            reserved: 0,
            color_depth: if self.color_depth == 0 { 8 } else { self.color_depth },
            transparent_color: self.transparent_color,
            save_flags: 9,
            payload: if self.is_emf {
                ImagePayload::Emf { tag: EMF_TAG, data: self.payload.clone() }
            } else {
                ImagePayload::Bmp(self.payload.clone())
            },
            tail_flags: if self.is_emf { 0x0000_01C0 } else { 0x0000_0050 },
            tail_byte: 0,
            emf_transparent_color: if self.is_emf { Color(0x0000_0008) } else { Color(0) },
        };
        let guid = guid_bytes(GUID_IMAGE)?;
        Node::new_leaf(guid, &name, [self.rect[0], self.rect[1], w, h], &EMPTY_EXTENSION, &img.write())
    }
}

fn sanitize_object_name(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    if out.is_empty() || !out.as_bytes()[0].is_ascii_alphabetic() {
        out = format!("Part_{out}");
    }
    if out.len() > 40 {
        out.truncate(40);
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// Part path resolution & loading
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct LoadedPart {
    id: String,
    name: String,
    description: String,
    category: String,
    stream_name: String,
    archive_path: PathBuf,
    part_path: PathBuf,
    size: u64,
    payload: LoadedPartPayload,
}

#[derive(Debug, Clone)]
enum LoadedPartPayload {
    Clip(Clip),
    LegacyImage {
        legacy: LegacyV2Image,
        upgraded: Node,
    },
    Panel,
    LegacyUnsupported {
        guid: String,
    },
    Unknown(String),
}

fn format_part_path(archive_path: &Path, stream_name: &str) -> PathBuf {
    if stream_name.is_empty() {
        archive_path.to_path_buf()
    } else {
        PathBuf::from(format!("{}#{stream_name}", archive_path.display()))
    }
}

/// Splits an addressable part path into `(archive_or_file_path, optional_stream_or_part_selector)`.
///
/// Supported forms:
/// - `C:\...\DateTime\TCParts.tcp#Part350`
/// - `C:\...\DateTime\TCParts.tcp::Part350`
/// - `C:\...\DateTime\TCParts.tcp#Date_Display_01`
/// - `C:\...\DateTime\Part350` (when `C:\...\DateTime\TCParts.tcp` exists)
/// - `C:\...\custom_part.bin` (standalone part file)
fn split_part_path(part_path: &Path) -> (PathBuf, Option<String>) {
    let raw = part_path.to_string_lossy();
    if let Some((left, right)) = raw.rsplit_once('#') {
        if !left.is_empty() && !right.is_empty() {
            return (PathBuf::from(left), Some(right.to_owned()));
        }
    }
    if let Some((left, right)) = raw.rsplit_once("::") {
        if !left.is_empty() && !right.is_empty() {
            return (PathBuf::from(left), Some(right.to_owned()));
        }
    }
    if !part_path.exists() {
        if let (Some(parent), Some(leaf)) = (part_path.parent(), part_path.file_name().and_then(|s| s.to_str())) {
            let sibling_tcp = parent.join(TCPARTS_FILE);
            if sibling_tcp.is_file() {
                return (sibling_tcp, Some(leaf.to_owned()));
            }
        }
    }
    (part_path.to_path_buf(), None)
}

fn category_from_archive_path(archive_path: &Path) -> String {
    let parent = archive_path.parent().unwrap_or(archive_path);
    let s = parent.to_string_lossy().replace('/', "\\");
    let lower = s.to_ascii_lowercase();
    for marker in ["\\toolchest\\", "\\toolchest"] {
        if let Some(idx) = lower.rfind(marker) {
            let after = &s[idx + marker.len()..];
            let trimmed = after.trim_start_matches('\\');
            return trimmed.to_owned();
        }
    }
    parent
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_owned()
}

fn open_cfb_from_file(path: &Path) -> VijeoResult<Cfb> {
    let bytes = std::fs::read(path).map_err(|e| VijeoError::io(path, e))?;
    cfb::CompoundFile::open(Cursor::new(bytes))
        .map_err(|e| VijeoError::invalid("part_path", format!("{} is not a valid compound file: {e}", path.display())))
}

fn list_part_streams(c: &Cfb) -> Vec<(String, u64)> {
    let mut parts: Vec<(String, u64)> = c
        .walk()
        .filter(|e| e.is_stream())
        .filter_map(|e| {
            let name = e.name().to_owned();
            if name.starts_with("Part") && name.len() > 4 && name[4..].chars().all(|ch| ch.is_ascii_digit()) {
                Some((name, e.len()))
            } else {
                None
            }
        })
        .collect();
    parts.sort_by_key(|(n, _)| n[4..].parse::<u32>().unwrap_or(0));
    parts
}

fn read_stream_bytes<R: Read + std::io::Seek>(c: &mut cfb::CompoundFile<R>, path: &str) -> Option<Vec<u8>> {
    let mut s = c.open_stream(path).ok()?;
    let mut out = Vec::new();
    s.read_to_end(&mut out).ok()?;
    Some(out)
}

/// Fast classification of a raw `PartNNN` stream without full round-trip verification.
fn classify_part_bytes(raw: &[u8]) -> ToolchestPartKind {
    let payload = if raw.get(8..12) == Some(&CFB_MAGIC) { &raw[8..] } else { raw };
    if payload.starts_with(&CFB_MAGIC) {
        let Ok(mut sub) = cfb::CompoundFile::open(Cursor::new(payload)) else {
            return ToolchestPartKind::Unknown;
        };
        if sub.is_stream("/ObjectData/WindowObject") {
            return ToolchestPartKind::Panel;
        }
        let Some(od) = read_stream_bytes(&mut sub, "/ObjectData/ObjectData") else {
            return ToolchestPartKind::Unknown;
        };
        return classify_object_data(&od);
    }
    classify_object_data(payload)
}

fn classify_object_data(od: &[u8]) -> ToolchestPartKind {
    if od.len() < 25 {
        return ToolchestPartKind::Unknown;
    }
    let guid = guid_str(&od[8..24]);
    let hdr_ver = od[24];
    if hdr_ver == 2 {
        return if guid == GUID_IMAGE_OLD {
            ToolchestPartKind::Image
        } else {
            ToolchestPartKind::Legacy
        };
    }
    if hdr_ver != 3 {
        return ToolchestPartKind::Unknown;
    }
    if guid == GUID_IMAGE {
        return ToolchestPartKind::Image;
    }
    if let Ok(clip) = Clip::parse_fast(od, Vec::new()) {
        if clip.objects.iter().any(node_contains_smart_object) {
            return ToolchestPartKind::SmartObject;
        }
        if clip.objects.len() == 1 && clip.objects[0].kind() == "Image" {
            return ToolchestPartKind::Image;
        }
        return ToolchestPartKind::Object;
    }
    ToolchestPartKind::Unknown
}

fn node_contains_smart_object(n: &Node) -> bool {
    if n.kind() == "SmartObject" || smartobj::item_id(n).is_some() {
        return true;
    }
    n.children().iter().any(|(_, c)| node_contains_smart_object(c))
}

fn decode_part_payload(raw: &[u8], fallback_name: &str, verify: bool) -> LoadedPartPayload {
    let clip_res = if verify { Clip::from_bytes(raw) } else { Clip::from_bytes_fast(raw) };
    match clip_res {
        Ok(clip) => LoadedPartPayload::Clip(clip),
        Err(ref e) if e == PANEL => LoadedPartPayload::Panel,
        Err(ref e) if e == LEGACY => {
            let slice = if raw.get(8..12) == Some(&CFB_MAGIC) { &raw[8..] } else { raw };
            let od = if slice.starts_with(&CFB_MAGIC) {
                cfb::CompoundFile::open(Cursor::new(slice))
                    .ok()
                    .and_then(|mut c| read_stream_bytes(&mut c, "/ObjectData/ObjectData"))
            } else {
                Some(slice.to_vec())
            };
            if let Some(od_bytes) = od {
                if od_bytes.len() >= 25 && guid_str(&od_bytes[8..24]) == GUID_IMAGE_OLD {
                    if let Ok(legacy) = parse_legacy_v2_image_object_data(&od_bytes) {
                        if let Ok(upgraded) = legacy.to_modern_v15_node(fallback_name) {
                            return LoadedPartPayload::LegacyImage { legacy, upgraded };
                        }
                    }
                }
                let guid = if od_bytes.len() >= 24 {
                    guid_str(&od_bytes[8..24])
                } else {
                    String::new()
                };
                return LoadedPartPayload::LegacyUnsupported { guid };
            }
            LoadedPartPayload::LegacyUnsupported { guid: String::new() }
        }
        Err(e) => LoadedPartPayload::Unknown(e),
    }
}

fn load_part(part_path: &Path, verify: bool) -> VijeoResult<LoadedPart> {
    let (archive_path, selector) = split_part_path(part_path);
    if !archive_path.is_file() {
        return Err(VijeoError::io(
            &archive_path,
            format!("Toolchest file not found (input '{}')", part_path.display()),
        ));
    }
    let category = category_from_archive_path(&archive_path);

    let is_tcp = archive_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("tcp"));

    if is_tcp || selector.is_some() {
        let mut c = open_cfb_from_file(&archive_path)?;
        let part_streams = list_part_streams(&c);
        let sorted_names: Vec<String> = part_streams.iter().map(|(n, _)| n.clone()).collect();
        let idx = read_stream_bytes(&mut c, "/ImagesAndNames")
            .and_then(|raw| parse_images_and_names(&raw, &sorted_names));

        let chosen_stream = match selector.as_deref() {
            Some(sel) => {
                if let Some((exact, _)) = part_streams.iter().find(|(n, _)| n.eq_ignore_ascii_case(sel)) {
                    exact.clone()
                } else if let Some(ref im) = idx {
                    // Match by display name in ImagesAndNames.
                    let matches: Vec<String> = part_streams
                        .iter()
                        .filter(|(n, _)| {
                            im.by_stream
                                .get(&n.to_ascii_lowercase())
                                .is_some_and(|r| r.name.eq_ignore_ascii_case(sel))
                        })
                        .map(|(n, _)| n.clone())
                        .collect();
                    match matches.len() {
                        1 => matches.into_iter().next().unwrap(),
                        0 => {
                            return Err(VijeoError::invalid(
                                "part_path",
                                format!("no part '{sel}' found in {}", archive_path.display()),
                            ));
                        }
                        n => {
                            return Err(VijeoError::invalid(
                                "part_path",
                                format!(
                                    "{n} parts named '{sel}' in {}: specify stream name ({})",
                                    archive_path.display(),
                                    matches.join(", ")
                                ),
                            ));
                        }
                    }
                } else {
                    return Err(VijeoError::invalid(
                        "part_path",
                        format!("part stream '{sel}' not found in {}", archive_path.display()),
                    ));
                }
            }
            None => match part_streams.len() {
                1 => part_streams[0].0.clone(),
                0 => {
                    return Err(VijeoError::invalid(
                        "part_path",
                        format!("{} contains no PartNNN streams", archive_path.display()),
                    ));
                }
                n => {
                    return Err(VijeoError::invalid(
                        "part_path",
                        format!(
                            "{} contains {n} parts; specify one with '#PartNNN' (e.g. {}#{})",
                            archive_path.display(),
                            archive_path.display(),
                            part_streams[0].0
                        ),
                    ));
                }
            },
        };

        let raw = read_stream_bytes(&mut c, &format!("/{chosen_stream}")).ok_or_else(|| {
            VijeoError::invalid(
                "part_path",
                format!("failed to read stream '/{chosen_stream}' from {}", archive_path.display()),
            )
        })?;
        let size = raw.len() as u64;
        let meta = idx
            .as_ref()
            .and_then(|im| im.by_stream.get(&chosen_stream.to_ascii_lowercase()));
        let display_name = meta
            .map(|m| m.name.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| chosen_stream.clone());
        let description = meta.map(|m| m.description.clone()).unwrap_or_default();
        let payload = decode_part_payload(&raw, &display_name, verify);
        let id = if category.is_empty() {
            chosen_stream.clone()
        } else {
            format!("{category}\\{chosen_stream}")
        };
        let canonical_path = format_part_path(&archive_path, &chosen_stream);
        return Ok(LoadedPart {
            id,
            name: display_name,
            description,
            category,
            stream_name: chosen_stream,
            archive_path,
            part_path: canonical_path,
            size,
            payload,
        });
    }

    // Standalone part file (raw clipboard CFB, 8-byte-prefixed CFB, or raw ObjectData).
    let raw = std::fs::read(&archive_path).map_err(|e| VijeoError::io(&archive_path, e))?;
    let size = raw.len() as u64;
    let stem = archive_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Part")
        .to_owned();
    let payload = decode_part_payload(&raw, &stem, verify);
    let id = if category.is_empty() {
        stem.clone()
    } else {
        format!("{category}\\{stem}")
    };
    Ok(LoadedPart {
        id,
        name: stem.clone(),
        description: String::new(),
        category,
        stream_name: stem,
        archive_path: archive_path.clone(),
        part_path: archive_path,
        size,
        payload,
    })
}

// ---------------------------------------------------------------------------------------------------------------
// Public browsing & resolution API
// ---------------------------------------------------------------------------------------------------------------

/// Browses and searches available Toolchest parts offline across `roots`.
///
/// Each element in `roots` may be either a Toolchest root directory (e.g., from
/// [`default_toolchest_dirs`]) or a direct path to a `TCParts.tcp` archive.
/// Filtering on `category` and `filter` is case-insensitive substring matching (`/` and `\` are
/// normalized in category paths).
pub fn list_toolchest_parts(
    roots: &[PathBuf],
    filter: Option<&str>,
    category: Option<&str>,
) -> VijeoResult<Vec<ToolchestPartEntry>> {
    let cat_filter = category
        .map(|s| s.trim().replace('/', "\\").to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let text_filter = filter
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    // Discover all TCParts.tcp files (and standalone .bin/.tlc/.so part files) under roots.
    let mut archives: Vec<(String, PathBuf)> = Vec::new();
    let mut seen_files: BTreeSet<String> = BTreeSet::new();

    for root in roots {
        if !root.exists() {
            continue;
        }
        if root.is_file() {
            let key = root.to_string_lossy().to_ascii_lowercase();
            if seen_files.insert(key) {
                archives.push((category_from_archive_path(root), root.clone()));
            }
            continue;
        }
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.is_file() {
                    let is_tcp = p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(TCPARTS_FILE))
                        || p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("tcp"));
                    if !is_tcp {
                        continue;
                    }
                    let key = p.to_string_lossy().to_ascii_lowercase();
                    if !seen_files.insert(key) {
                        continue;
                    }
                    let rel_cat = dir
                        .strip_prefix(root)
                        .unwrap_or(&dir)
                        .to_string_lossy()
                        .replace('/', "\\");
                    archives.push((rel_cat, p));
                }
            }
        }
    }

    archives.sort_by(|a, b| {
        a.0.to_ascii_lowercase()
            .cmp(&b.0.to_ascii_lowercase())
            .then_with(|| a.1.cmp(&b.1))
    });

    let mut out = Vec::new();
    for (cat, tcp_path) in archives {
        if let Some(ref cf) = cat_filter {
            if !cat.to_ascii_lowercase().contains(cf) {
                continue;
            }
        }
        let Ok(bytes) = std::fs::read(&tcp_path) else { continue };
        let Ok(mut c) = cfb::CompoundFile::open(Cursor::new(bytes)) else { continue };
        let part_streams = list_part_streams(&c);
        if part_streams.is_empty() {
            continue;
        }
        let sorted_names: Vec<String> = part_streams.iter().map(|(n, _)| n.clone()).collect();
        let idx = read_stream_bytes(&mut c, "/ImagesAndNames")
            .and_then(|raw| parse_images_and_names(&raw, &sorted_names));

        for (stream_name, size) in part_streams {
            let meta = idx
                .as_ref()
                .and_then(|im| im.by_stream.get(&stream_name.to_ascii_lowercase()));
            let name = meta
                .map(|m| m.name.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| stream_name.clone());
            let description = meta.map(|m| m.description.clone()).unwrap_or_default();
            let width = meta.map(|m| m.width).filter(|&w| w > 0);
            let height = meta.map(|m| m.height).filter(|&h| h > 0);
            let id = if cat.is_empty() {
                stream_name.clone()
            } else {
                format!("{cat}\\{stream_name}")
            };

            // Fast pre-filter before classifying stream contents when `filter` does not reference a kind.
            let raw = read_stream_bytes(&mut c, &format!("/{stream_name}"));
            let kind = match meta.map(|m| m.tag.as_str()) {
                Some("TC_Panel_Data") => ToolchestPartKind::Panel,
                _ => raw
                    .as_deref()
                    .map(classify_part_bytes)
                    .unwrap_or(ToolchestPartKind::Unknown),
            };

            if let Some(ref tf) = text_filter {
                let hay = format!("{id} {name} {description} {cat} {}", kind.as_str()).to_ascii_lowercase();
                if !hay.contains(tf) {
                    continue;
                }
            }

            out.push(ToolchestPartEntry {
                id,
                name,
                description,
                category: cat.clone(),
                stream_name: stream_name.clone(),
                archive_path: tcp_path.clone(),
                part_path: format_part_path(&tcp_path, &stream_name),
                kind,
                width,
                height,
                size,
            });
        }
    }

    Ok(out)
}

/// Resolves a Toolchest part query (an addressable `part_path`, a `Category\PartNNN` ID, or a
/// `Category\DisplayName` identifier) into a canonical addressable [`PathBuf`] for
/// [`inspect_toolchest_part`] and [`insert_toolchest_part_offline`].
pub fn resolve_toolchest_part_path(roots: &[PathBuf], query: &str) -> VijeoResult<PathBuf> {
    let q = query.trim();
    if q.is_empty() {
        return Err(VijeoError::invalid("part", "Toolchest part query cannot be empty"));
    }
    // Direct addressable path (`...\TCParts.tcp#Part350` or existing file).
    let as_path = Path::new(q);
    let (base, sel) = split_part_path(as_path);
    if base.is_file() && (sel.is_some() || !base.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("tcp"))) {
        return Ok(as_path.to_path_buf());
    }

    let norm = q.replace('/', "\\");
    if let Some((cat, leaf)) = norm.rsplit_once('\\') {
        let parts = list_toolchest_parts(roots, None, Some(cat))?;
        // 1. Exact category + stream name or ID.
        if let Some(hit) = parts
            .iter()
            .find(|p| p.category.eq_ignore_ascii_case(cat) && p.stream_name.eq_ignore_ascii_case(leaf))
        {
            return Ok(hit.part_path.clone());
        }
        // 2. Exact category + display name.
        let by_name: Vec<&ToolchestPartEntry> = parts
            .iter()
            .filter(|p| p.category.eq_ignore_ascii_case(cat) && p.name.eq_ignore_ascii_case(leaf))
            .collect();
        match by_name.len() {
            1 => return Ok(by_name[0].part_path.clone()),
            n if n > 1 => {
                let ids: Vec<&str> = by_name.iter().map(|e| e.id.as_str()).collect();
                return Err(VijeoError::invalid(
                    "part",
                    format!("found {n} parts named '{leaf}' in '{cat}': specify exact ID ({})", ids.join(", ")),
                ));
            }
            _ => {}
        }
    }

    // Fallback: unique name/ID match across all roots.
    let matches = list_toolchest_parts(roots, Some(q), None)?;
    let exact: Vec<&ToolchestPartEntry> = matches
        .iter()
        .filter(|e| e.id.eq_ignore_ascii_case(&norm) || e.name.eq_ignore_ascii_case(q))
        .collect();
    match exact.len() {
        1 => Ok(exact[0].part_path.clone()),
        n if n > 1 => {
            let ids: Vec<&str> = exact.iter().take(10).map(|e| e.id.as_str()).collect();
            Err(VijeoError::invalid(
                "part",
                format!("ambiguous Toolchest part '{q}' ({n} matches): {}", ids.join(", ")),
            ))
        }
        _ => Err(VijeoError::invalid(
            "part",
            format!("no Toolchest part matching '{q}' found in configured roots"),
        )),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Offline inspector
// ---------------------------------------------------------------------------------------------------------------

/// Decodes a Toolchest part offline (widget tree, `SmartObject` definition & properties,
/// dimensions, embedded text strings, embedded BMP/EMF images, and bindable parameters) without
/// launching Vijeo-Frame.
pub fn inspect_toolchest_part(part_path: &Path) -> VijeoResult<ToolchestPartInfo> {
    let loaded = load_part(part_path, false)?;
    let mut offline_notes = Vec::new();
    let mut texts = Vec::new();
    let mut bitmaps = Vec::new();
    let mut smart_object = None;
    let mut bindable_params = Vec::new();

    match loaded.payload {
        LoadedPartPayload::Clip(clip) => {
            let rects: Vec<[i32; 4]> = clip.objects.iter().map(|n| n.rect()).collect();
            let (l, t) = (
                rects.iter().map(|r| r[0]).min().unwrap_or(0),
                rects.iter().map(|r| r[1]).min().unwrap_or(0),
            );
            let (r, b) = (
                rects.iter().map(|r| r[2]).max().unwrap_or(0),
                rects.iter().map(|r| r[3]).max().unwrap_or(0),
            );
            let width = if rects.is_empty() { 0 } else { (r - l + 1).max(1) };
            let height = if rects.is_empty() { 0 } else { (b - t + 1).max(1) };

            let mut objects = Vec::with_capacity(clip.objects.len());
            let mut has_embedded_switch_lamp_img = false;
            let mut has_older_switch_or_dd = false;

            for node in &clip.objects {
                let wn = inspect_widget_node(
                    node,
                    &mut texts,
                    &mut bitmaps,
                    &mut smart_object,
                    &mut has_embedded_switch_lamp_img,
                    &mut has_older_switch_or_dd,
                );
                objects.push(wn);
            }

            if let Some(ref so) = smart_object {
                bindable_params = so.properties.clone();
            } else if clip.objects.len() == 1 {
                bindable_params = standard_widget_bindable_params(&clip.objects[0]);
            }

            let kind = if smart_object.is_some() {
                ToolchestPartKind::SmartObject
            } else if clip.objects.len() == 1 && clip.objects[0].kind() == "Image" {
                ToolchestPartKind::Image
            } else {
                ToolchestPartKind::Object
            };

            if has_embedded_switch_lamp_img {
                offline_notes.push(
                    "contains Switch/Lamp embedded bitmap payload (preserved inline for Vijeo import on open)".into(),
                );
            }
            if has_older_switch_or_dd {
                offline_notes.push(
                    "contains legacy class version Switch v5 or DataDisplay v6/v7 (preserved inline for Vijeo upgrade on open)".into(),
                );
            }

            Ok(ToolchestPartInfo {
                id: loaded.id,
                name: loaded.name,
                description: loaded.description,
                category: loaded.category,
                stream_name: loaded.stream_name,
                archive_path: loaded.archive_path,
                part_path: loaded.part_path,
                kind,
                size: loaded.size,
                width,
                height,
                anchor: clip.anchor,
                insertable_offline: true,
                offline_notes,
                objects,
                smart_object,
                bindable_params,
                texts,
                bitmaps,
            })
        }
        LoadedPartPayload::LegacyImage { legacy, upgraded } => {
            let rect = upgraded.rect();
            let width = (rect[2] - rect[0] + 1).max(1);
            let height = (rect[3] - rect[1] + 1).max(1);
            let fmt = if legacy.is_emf { "EMF" } else { "BMP" }.to_owned();
            bitmaps.push(ToolchestBitmapInfo {
                owner: upgraded.name(),
                format: fmt,
                byte_len: legacy.payload.len(),
                original_path: legacy.original_path.clone(),
                width: Some(width),
                height: Some(height),
            });
            let wn = ToolchestWidgetNode {
                name: upgraded.name(),
                kind: "Image".into(),
                guid: GUID_IMAGE.into(),
                class_version: Some(15),
                rect,
                width,
                height,
                texts: Vec::new(),
                has_embedded_image: true,
                children: Vec::new(),
            };
            offline_notes.push(
                "legacy v2 Image Library object automatically upgraded to v15 Image (GUID_IMAGE) on offline insertion".into(),
            );
            Ok(ToolchestPartInfo {
                id: loaded.id,
                name: loaded.name,
                description: loaded.description,
                category: loaded.category,
                stream_name: loaded.stream_name,
                archive_path: loaded.archive_path,
                part_path: loaded.part_path,
                kind: ToolchestPartKind::Image,
                size: loaded.size,
                width,
                height,
                anchor: legacy.anchor,
                insertable_offline: true,
                offline_notes,
                objects: vec![wn],
                smart_object: None,
                bindable_params: Vec::new(),
                texts,
                bitmaps,
            })
        }
        LoadedPartPayload::Panel => Ok(ToolchestPartInfo {
            id: loaded.id,
            name: loaded.name,
            description: loaded.description,
            category: loaded.category,
            stream_name: loaded.stream_name,
            archive_path: loaded.archive_path,
            part_path: loaded.part_path,
            kind: ToolchestPartKind::Panel,
            size: loaded.size,
            width: 0,
            height: 0,
            anchor: (0, 0),
            insertable_offline: false,
            offline_notes: vec!["this Toolchest part is an entire panel template (WindowObject), not a panel widget".into()],
            objects: Vec::new(),
            smart_object: None,
            bindable_params: Vec::new(),
            texts: Vec::new(),
            bitmaps: Vec::new(),
        }),
        LoadedPartPayload::LegacyUnsupported { guid } => Ok(ToolchestPartInfo {
            id: loaded.id,
            name: loaded.name,
            description: loaded.description,
            category: loaded.category,
            stream_name: loaded.stream_name,
            archive_path: loaded.archive_path,
            part_path: loaded.part_path,
            kind: ToolchestPartKind::Legacy,
            size: loaded.size,
            width: 0,
            height: 0,
            anchor: (0, 0),
            insertable_offline: false,
            offline_notes: vec![format!(
                "legacy v2 object header ({guid}) is not insertable offline; paste via live Vijeo-Designer"
            )],
            objects: Vec::new(),
            smart_object: None,
            bindable_params: Vec::new(),
            texts: Vec::new(),
            bitmaps: Vec::new(),
        }),
        LoadedPartPayload::Unknown(err) => Err(VijeoError::invalid(
            "part_path",
            format!("failed to decode Toolchest part '{}': {err}", loaded.id),
        )),
    }
}

fn push_unique(vec: &mut Vec<String>, s: String) {
    let trimmed = s.trim();
    if !trimmed.is_empty() && !vec.iter().any(|x| x == trimmed) {
        vec.push(trimmed.to_owned());
    }
}

fn format_limits(limits: &Limits) -> Option<String> {
    match limits {
        Limits::None => None,
        Limits::Int(a, b) if a < b => Some(format!("[{a}, {b}]")),
        Limits::Float(a, b) if a < b => Some(format!("[{a}, {b}]")),
        Limits::Double(a, b) if a < b => Some(format!("[{a}, {b}]")),
        Limits::MaxLen(n) if *n > 0 => Some(format!("max_len={n}")),
        _ => None,
    }
}

fn disabled_placeholders(item: &SoItem, props: &[smartobj::Prop]) -> BTreeSet<u32> {
    let mut disabled = BTreeSet::new();
    for _ in 0..2 {
        let mut next = BTreeSet::new();
        for p in props {
            let Some(ph) = item.placeholder(&p.id) else { continue };
            if ph.combo.is_empty() || disabled.contains(&(ph.f8 + 1)) {
                continue;
            }
            if let PropValue::Text(s) = &p.value {
                if let Ok(v) = s.trim().parse::<u32>() {
                    if let Some(opt) = ph.combo.iter().find(|c| c.value == v) {
                        next.extend(opt.extra.iter().copied());
                    }
                }
            }
        }
        if next == disabled {
            break;
        }
        disabled = next;
    }
    disabled
}

fn inspect_smart_object(node: &Node, tail: &Tail, all_texts: &mut Vec<String>) -> ToolchestSmartObjectInfo {
    let item_id = smartobj::item_id(node).unwrap_or_default();
    let item = tail.item.as_ref();
    let disabled = item.map(|def| disabled_placeholders(def, &tail.props)).unwrap_or_default();

    let mut properties = Vec::new();
    for p in &tail.props {
        if matches!(p.value, PropValue::Empty) {
            continue;
        }
        let ph = item.and_then(|def| def.placeholder(&p.id));
        let combo = ph.map(|d| smartobj::combo_options(&d.combo)).unwrap_or_default();
        let param_type = if !combo.is_empty() {
            "combo".to_owned()
        } else {
            smartobj::type_name(p.ptype).to_owned()
        };
        let default_value = match &p.value {
            PropValue::Tag { .. } => p.variable().unwrap_or_default(),
            PropValue::Color(c) => smartobj::rgb(*c),
            PropValue::Text(s) => s.clone(),
            PropValue::Texts { texts, .. } => {
                let s = texts
                    .as_ref()
                    .and_then(|l| l.items.first())
                    .map(|d| {
                        if p.ptype == 0xc {
                            d.text.clone()
                        } else {
                            d.font.as_ref().unwrap_or(&d.base_font).tt_face.clone()
                        }
                    })
                    .unwrap_or_default();
                if p.ptype == 0xc && !s.is_empty() {
                    push_unique(all_texts, s.clone());
                }
                s
            }
            PropValue::AlarmGroup { name, id } => {
                name.clone().flatten().unwrap_or_else(|| if *id == 0 { String::new() } else { id.to_string() })
            }
            PropValue::Empty => String::new(),
        };
        let is_disabled = ph.is_some_and(|d| disabled.contains(&(d.f8 + 1)));
        let required = matches!(p.value, PropValue::Tag { .. }) && !is_disabled;
        properties.push(ToolchestBindableParam {
            id: p.id.clone(),
            label: ph.and_then(|d| d.label()).map(str::to_owned),
            param_type,
            default_value,
            required,
            disabled_by_default: is_disabled,
            combo_options: combo,
            limits: ph.and_then(|d| format_limits(&d.limits)),
        });
    }

    ToolchestSmartObjectInfo {
        item_id,
        description: item.map(|d| d.description.clone()).unwrap_or_default(),
        item_version: item.map(|d| d.item_version.clone()).unwrap_or_default(),
        base_class: item.map(|d| d.base_class.clone()).unwrap_or_default(),
        min_width: item.map(|d| d.min_width).unwrap_or(0),
        min_height: item.map(|d| d.min_height).unwrap_or(0),
        max_width: item.map(|d| d.max_width).unwrap_or(0),
        max_height: item.map(|d| d.max_height).unwrap_or(0),
        properties,
    }
}

fn standard_widget_bindable_params(node: &Node) -> Vec<ToolchestBindableParam> {
    let mut out = Vec::new();
    let add = |out: &mut Vec<ToolchestBindableParam>, id: &str, ptype: &str, default_value: String, required: bool| {
        out.push(ToolchestBindableParam {
            id: id.to_owned(),
            label: None,
            param_type: ptype.to_owned(),
            default_value,
            required,
            disabled_by_default: false,
            combo_options: Vec::new(),
            limits: None,
        });
    };
    match node.kind().as_str() {
        "Text" => {
            add(&mut out, "text", "text", extract_text_node_string(node).unwrap_or_default(), false);
            add(&mut out, "font", "font", String::new(), false);
        }
        "Switch" => {
            add(&mut out, "variable", "variable", String::new(), false);
            add(&mut out, "label", "text", String::new(), false);
            add(&mut out, "visibility", "variable", String::new(), false);
        }
        "Lamp" => {
            let expr_var = |e: &crate::widgets::expr::Expr| -> Option<String> {
                let tag = e.compiled.strip_prefix("TagDB.").unwrap_or(&e.compiled);
                (!tag.is_empty()).then(|| tag.to_owned())
            };
            let default_var = Lamp::parse(node.class_data())
                .ok()
                .and_then(|l| match l.source {
                    lamp::LampSource::Bits(v) => v.first().and_then(expr_var),
                    lamp::LampSource::Word { expr, .. } => expr_var(&expr),
                })
                .unwrap_or_default();
            add(&mut out, "variable", "variable", default_var, false);
            add(&mut out, "visibility", "variable", String::new(), false);
        }
        "DataDisplay" => {
            add(&mut out, "variable", "variable", String::new(), false);
            add(&mut out, "visibility", "variable", String::new(), false);
        }
        "BarGraph" | "Meter" => {
            add(&mut out, "variable", "variable", String::new(), false);
            add(&mut out, "min", "number", String::new(), false);
            add(&mut out, "max", "number", String::new(), false);
        }
        "Image" => {
            add(&mut out, "visibility", "variable", String::new(), false);
        }
        _ => {}
    }
    out
}

/// Extracts text from a `Text` node of version 9, 10, or 11 (inline `CLanguageDataList`).
fn extract_text_node_string(node: &Node) -> Option<String> {
    let cd = node.class_data();
    if let Ok(t) = shapes::Text::parse(cd) {
        return t.text().map(str::to_owned);
    }
    let ver = cd.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))?;
    if matches!(ver, 9 | 10) && cd.len() >= 58 {
        let sf = u32::from_le_bytes(cd[50..54].try_into().unwrap());
        if sf & 1 != 0 {
            let mut r = Reader::new(&cd[54..]);
            if let Ok(list) = LanguageDataList::parse(&mut r) {
                return list
                    .items
                    .first()
                    .map(|d| if d.text_null { String::new() } else { d.text.clone() });
            }
        }
    }
    None
}

/// Inspects an `Image` node across versions 13, 14, and 15 to extract bitmap/EMF metadata.
fn inspect_image_node_bitmap(node: &Node) -> Option<ToolchestBitmapInfo> {
    let cd = node.class_data();
    let rect = node.rect();
    let (w, h) = ((rect[2] - rect[0] + 1).max(1), (rect[3] - rect[1] + 1).max(1));
    if let Ok(img) = Image::parse(cd) {
        let len = img.payload.byte_len();
        if len > 0 {
            return Some(ToolchestBitmapInfo {
                owner: node.name(),
                format: img.payload.format_name().to_owned(),
                byte_len: len,
                original_path: img.original_path,
                width: Some(w),
                height: Some(h),
            });
        }
        return None;
    }
    // Image v13 / v14 (seen in Schneider Electric Image Library).
    let ver = cd.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))?;
    if !matches!(ver, 13 | 14) {
        return None;
    }
    let mut r = Reader::new(cd);
    let _ = r.u32().ok()?;
    let original_path = r.bstr().ok()?;
    let _trans = r.u8().ok()?;
    let _mode = r.u8().ok()?;
    let format_flags = r.u8().ok()?;
    let _extra = r.u8().ok()?;
    let _reserved = r.u32().ok()?;
    let _color_depth = r.u16().ok()?;
    let _transparent = r.u32().ok()?;
    if ver == 14 {
        let _extra_v14 = r.u32().ok()?;
    }
    let save_flags = r.u32().ok()?;
    if save_flags & 1 == 0 {
        return None;
    }
    let is_emf = format_flags & 0x08 != 0;
    let byte_len = if is_emf {
        let _tag = r.u32().ok()?;
        r.u32().ok()? as usize
    } else {
        r.u32().ok()? as usize
    };
    Some(ToolchestBitmapInfo {
        owner: node.name(),
        format: if is_emf { "EMF".into() } else { "BMP".into() },
        byte_len,
        original_path,
        width: Some(w),
        height: Some(h),
    })
}

fn collect_embedded_image_infos(owner: &str, images: &[ImageInfo], out: &mut Vec<ToolchestBitmapInfo>) -> bool {
    let mut found = false;
    for (idx, info) in images.iter().enumerate() {
        if let ImageInfo::Embedded { name, data: Some(bytes) } = info {
            if !bytes.is_empty() {
                let fmt = if bytes.starts_with(b"BM") {
                    "BMP"
                } else if bytes.len() >= 44 && &bytes[40..44] == b" EMF" {
                    "EMF"
                } else {
                    "RAW"
                };
                out.push(ToolchestBitmapInfo {
                    owner: format!("{owner}[{idx}]"),
                    format: fmt.to_owned(),
                    byte_len: bytes.len(),
                    original_path: name.clone(),
                    width: None,
                    height: None,
                });
                found = true;
            }
        }
    }
    found
}

fn collect_label_storage_texts(labels: &LabelStorage, node_texts: &mut Vec<String>, all_texts: &mut Vec<String>) {
    for lb in &labels.labels {
        if let Some(ref list) = lb.texts {
            for item in &list.items {
                if !item.text_null && !item.text.trim().is_empty() {
                    push_unique(node_texts, item.text.clone());
                    push_unique(all_texts, item.text.clone());
                }
            }
        }
    }
}

fn inspect_widget_node(
    node: &Node,
    all_texts: &mut Vec<String>,
    all_bitmaps: &mut Vec<ToolchestBitmapInfo>,
    smart_object: &mut Option<ToolchestSmartObjectInfo>,
    has_embedded_switch_lamp_img: &mut bool,
    has_older_switch_or_dd: &mut bool,
) -> ToolchestWidgetNode {
    let kind = node.kind();
    let guid = node.guid();
    let rect = node.rect();
    let width = (rect[2] - rect[0] + 1).max(1);
    let height = (rect[3] - rect[1] + 1).max(1);
    let class_version = node
        .class_data()
        .get(..4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let mut node_texts = Vec::new();
    let mut has_embedded_image = false;

    match kind.as_str() {
        "Text" => {
            if let Some(txt) = extract_text_node_string(node) {
                push_unique(&mut node_texts, txt.clone());
                push_unique(all_texts, txt);
            }
        }
        "Image" => {
            if let Some(bm) = inspect_image_node_bitmap(node) {
                has_embedded_image = true;
                all_bitmaps.push(bm);
            }
        }
        "Switch" => {
            if let Ok(sw) = Switch::parse(node.class_data()) {
                collect_label_storage_texts(&sw.labels, &mut node_texts, all_texts);
                let mut imgs = sw.images.images.clone();
                imgs.push(sw.overlay_on.clone());
                imgs.push(sw.overlay_off.clone());
                if collect_embedded_image_infos(&node.name(), &imgs, all_bitmaps) {
                    has_embedded_image = true;
                    *has_embedded_switch_lamp_img = true;
                }
            } else {
                *has_older_switch_or_dd = true;
                if node.class_data().windows(2).any(|w| w == b"BM") {
                    has_embedded_image = true;
                    *has_embedded_switch_lamp_img = true;
                }
            }
        }
        "Lamp" => {
            if let Ok(l) = Lamp::parse(node.class_data()) {
                collect_label_storage_texts(&l.labels, &mut node_texts, all_texts);
                if collect_embedded_image_infos(&node.name(), &l.images.images, all_bitmaps) {
                    has_embedded_image = true;
                    *has_embedded_switch_lamp_img = true;
                }
            }
        }
        "DataDisplay" => {
            if let Ok(d) = DataDisplay::parse(node.class_data()) {
                collect_label_storage_texts(&d.labels, &mut node_texts, all_texts);
            } else {
                *has_older_switch_or_dd = true;
            }
        }
        "BarGraph" => {
            if let Ok(bg) = BarGraph::parse(node.class_data()) {
                collect_label_storage_texts(&bg.labels, &mut node_texts, all_texts);
            }
        }
        "Meter" => {
            if let Ok(m) = Meter::parse(node.class_data()) {
                collect_label_storage_texts(&m.labels, &mut node_texts, all_texts);
            }
        }
        "AlarmSummary" => {
            if let Ok(a) = AlarmSummary::parse(node.class_data()) {
                for lb in a.columns.iter().filter_map(|c| c.title.as_ref()) {
                    if let Some(ref list) = lb.texts {
                        for item in &list.items {
                            if !item.text_null && !item.text.trim().is_empty() {
                                push_unique(&mut node_texts, item.text.clone());
                                push_unique(all_texts, item.text.clone());
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }

    if let Some(Ok(tail)) = smartobj::read_any(node) {
        let info = inspect_smart_object(node, &tail, all_texts);
        if smart_object.is_none() {
            *smart_object = Some(info);
        }
    }

    let children = node
        .children()
        .iter()
        .map(|(_, c)| {
            inspect_widget_node(
                c,
                all_texts,
                all_bitmaps,
                smart_object,
                has_embedded_switch_lamp_img,
                has_older_switch_or_dd,
            )
        })
        .collect();

    ToolchestWidgetNode {
        name: node.name(),
        kind,
        guid,
        class_version,
        rect,
        width,
        height,
        texts: node_texts,
        has_embedded_image,
        children,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// `SOManager/SOManagerData` read/write (verified against `CSOManager::Save` & `CSOManager::Load` in HMIManagers.dll)
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct SoManagerData {
    version: u32,
    flag: u8,
    /// Ordered `(SOItemID, CSOItem)` definitions preserving original stream order.
    entries: Vec<(String, SoItem)>,
    /// Vijeo's `CSOManager::Save` calls `IStream::SetSize(pos + 1)`, leaving a trailing zero byte.
    trailing_byte: Option<u8>,
}

impl SoManagerData {
    fn empty() -> Self {
        Self {
            version: SO_MANAGER_VERSION,
            flag: 1,
            entries: Vec::new(),
            trailing_byte: Some(0),
        }
    }

    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(bytes);
        let version = r.u32()?;
        if version < 6 {
            return Err(format!("SOManagerData: unsupported version {version} (expected >= 6)"));
        }
        let flag = if version >= 9 { r.u8()? } else { 0 };
        let count = r.u32()? as usize;
        if count > 4096 {
            return Err(format!("SOManagerData: implausible item count {count}"));
        }
        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            let id = r.bstr().map_err(|e| format!("SOManagerData[{i}] id: {e}"))?;
            let item = SoItem::parse(&mut r).map_err(|e| format!("SOManagerData[{i}] '{id}': {e}"))?;
            entries.push((id, item));
        }
        let trailing_byte = match r.left() {
            0 => None,
            1 => Some(r.u8()?),
            n => return Err(format!("SOManagerData: {n} unexpected trailing bytes at {:#x}", r.p)),
        };
        Ok(Self { version, flag, entries, trailing_byte })
    }

    fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        let version = self.version.max(SO_MANAGER_VERSION);
        w.u32(version);
        w.u8(self.flag);
        w.u32(self.entries.len() as u32);
        for (id, item) in &self.entries {
            w.bstr(id);
            item.write(&mut w);
        }
        w.u8(self.trailing_byte.unwrap_or(0));
        w.o
    }

    fn upsert(&mut self, id: String, item: SoItem) -> bool {
        if self.entries.iter().any(|(k, _)| k.eq_ignore_ascii_case(&id)) {
            return false;
        }
        self.entries.push((id, item));
        true
    }

    fn as_map(&self) -> BTreeMap<String, SoItem> {
        self.entries.iter().cloned().collect()
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Offline conversion helpers (Toolchest clipboard node -> on-disk `.SwxCF` node)
// ---------------------------------------------------------------------------------------------------------------

#[derive(Default)]
struct ConvertStats {
    lang_allocated: usize,
    so_registered: Vec<String>,
    inline_images_preserved: usize,
    inline_legacy_widgets: usize,
}

fn alloc_lang_data_list(list: &LanguageDataList, lang: &mut LangTable) -> Result<u32, String> {
    let item = list.items.first();
    let txt = item
        .map(|d| if d.text_null { "" } else { d.text.as_str() })
        .unwrap_or("");
    let font_bytes = item.and_then(|d| d.font.as_ref()).map(|f| {
        let mut w = Writer::new();
        f.write(&mut w);
        w.o
    });
    lang.add_with_font(txt, font_bytes.as_deref())
}

fn convert_label_storage_to_disk(labels: &mut LabelStorage, lang: &mut LangTable, stats: &mut ConvertStats) -> Result<(), String> {
    for l in &mut labels.labels {
        if let Some(list) = l.texts.take() {
            l.string_id = alloc_lang_data_list(&list, lang)?;
            stats.lang_allocated += 1;
        }
    }
    if let Some(r) = &mut labels.numeric_font {
        r.copy = None;
    }
    if let Some(r) = &mut labels.text_library {
        r.copy = None;
    }
    if let Some(r) = &mut labels.font_library {
        r.copy = None;
    }
    Ok(())
}

fn image_info_has_payload(img: &ImageInfo) -> bool {
    matches!(img, ImageInfo::Embedded { name, data } if !name.is_empty() || data.as_ref().is_some_and(|b| !b.is_empty()))
}

fn empty_managed_image() -> ImageInfo {
    ImageInfo::Managed { tag: 1, id: String::new(), value: 0 }
}

/// Converts a `Text` node (v9, v10, or v11) from clipboard/Toolchest format (`save_flags = 9`)
/// to on-disk `.SwxCF` format (`save_flags = 0`, string allocated in `LangTable`).
fn convert_text_node_to_disk(node: &mut Node, lang: &mut LangTable, stats: &mut ConvertStats) -> Result<(), String> {
    let cd = node.class_data();
    if let Ok(mut t) = shapes::Text::parse(cd) {
        if t.save_flags & 1 != 0 {
            let txt = t.text().unwrap_or("").to_owned();
            let font_bytes = t
                .languages
                .as_ref()
                .and_then(|l| l.entries.first())
                .map(|e| e.font.as_ref().unwrap_or(&e.language_font).to_bytes());
            t.string_id = lang.add_with_font(&txt, font_bytes.as_deref())?;
            t.save_flags = 0;
            t.languages = None;
            node.set_class_data(&t.write())?;
            stats.lang_allocated += 1;
        }
        return Ok(());
    }

    // Text v9 and v10 (439 instances across built-in Vijeo Toolchest SmartObjects):
    // bytes 0..46: version (9|10) + fixed header; 46..50: string_id; 50..54: save_flags;
    // when save_flags & 1 != 0: 54..: CLanguageDataList v3, followed by fixed tail.
    let ver = cd.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0);
    if matches!(ver, 9 | 10) && cd.len() >= 54 {
        let save_flags = u32::from_le_bytes(cd[50..54].try_into().unwrap());
        if save_flags & 1 != 0 {
            let mut r = Reader::new(&cd[54..]);
            let list = LanguageDataList::parse(&mut r)
                .map_err(|e| format!("Text v{ver} '{}': failed to parse inline CLanguageDataList: {e}", node.name()))?;
            let new_id = alloc_lang_data_list(&list, lang)?;
            let tail_start = 54 + r.p;
            let mut updated = Vec::with_capacity(54 + (cd.len() - tail_start));
            updated.extend_from_slice(&cd[..46]);
            updated.extend_from_slice(&new_id.to_le_bytes());
            updated.extend_from_slice(&0u32.to_le_bytes()); // save_flags = 0
            updated.extend_from_slice(&cd[tail_start..]);
            node.set_class_data(&updated)?;
            stats.lang_allocated += 1;
        }
    }
    Ok(())
}

/// Upgrades a `Node::Group` header version (`v4`/`v7`/`v8` -> `v9`) in place.
fn set_group_header_version(node: &mut Node, new_version: u32) -> Result<(), String> {
    let Node::Group { head, .. } = node else {
        return Err("expected a group node".into());
    };
    if head.len() < 4 {
        return Err("group head is too short for version".into());
    }
    let off = head.len() - 4;
    head[off..].copy_from_slice(&new_version.to_le_bytes());
    Ok(())
}

/// Recursively converts a Toolchest node tree into on-disk `.SwxCF` format:
/// - SmartObjects: registers `CSOItem` in `so_mgr`, upgrades group to v9 (`so_flags = 0`, `item = None`),
///   converts `Prop::flags` to `0`, allocates `PropValue::Texts` in `lang`, and normalizes `AlarmGroup`.
/// - Plain groups: upgrades group to v9 (`so_flags = 0`, `flags2 = 0`) and converts children.
/// - Text (v9/v10/v11), Switch v6, Lamp v2, DataDisplay v8, BarGraph, Meter, AlarmSummary: moves
///   inline texts/fonts into `lang` and sets `save_flags = 0` (preserving Switch/Lamp inline payloads
///   when they embed non-empty bitmaps).
/// - Images (v13/v14/v15): kept embedded (`save_flags & 1 != 0`), matching `insert_image_offline`.
fn convert_toolchest_node_to_disk(
    node: &mut Node,
    db: &TagDb,
    lang: &mut LangTable,
    so_mgr: &mut SoManagerData,
    alarm_groups: &[(u32, String)],
    parts: &mut super::native_parts::NativeParts,
    stats: &mut ConvertStats,
) -> Result<(), String> {
    // Handle groups (both SmartObjects and plain groups) first.
    if node.is_group() {
        let item_key = smartobj::item_id(node);
        let is_so = node.kind() == "SmartObject" || item_key.is_some();
        let group_ver = node
            .class_data()
            .get(..4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .ok_or("group has no version")?;

        if is_so {
            let so_id = item_key
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("SmartObject '{}' is missing SOItemID in SmartObjectAnim", node.name()))?;
            let Node::Group { tail, .. } = node else { unreachable!() };
            let mut parsed = Tail::parse(group_ver, tail)?;
            if let Some(def) = parsed.item.take() {
                if so_mgr.upsert(so_id.clone(), def) {
                    stats.so_registered.push(so_id);
                }
            }
            for p in &mut parsed.props {
                p.flags = 0;
                match &mut p.value {
                    PropValue::Texts { string_id, texts } => {
                        if let Some(list) = texts.take() {
                            *string_id = alloc_lang_data_list(&list, lang)?;
                            stats.lang_allocated += 1;
                        }
                    }
                    PropValue::AlarmGroup { id, name } => {
                        let inline_name = name.take().flatten();
                        if let Some(n) = inline_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            if let Ok((resolved_id, _)) = smartobj::resolve_alarm_group_id(alarm_groups, n) {
                                *id = resolved_id;
                            } else if let Some((first_id, _)) = alarm_groups.first() {
                                *id = *first_id;
                            } else {
                                *id = 0;
                            }
                        } else if *id == 0 {
                            if let Some((first_id, _)) = alarm_groups.first() {
                                *id = *first_id;
                            }
                        }
                    }
                    _ => {}
                }
            }
            parsed.version = GROUP_VERSION_DISK;
            parsed.v1 = None;
            parsed.so_flags = 0;
            parsed.item = None;
            parsed.flags2 = Some(0);
            parsed.x = Some(0);
            parsed.map.clear();
            *tail = parsed.write();
            set_group_header_version(node, GROUP_VERSION_DISK)?;
        } else if group_ver != GROUP_VERSION_DISK {
            let Node::Group { tail, .. } = node else { unreachable!() };
            if let Ok(mut parsed) = Tail::parse(group_ver, tail) {
                parsed.version = GROUP_VERSION_DISK;
                parsed.v1 = None;
                parsed.so_flags = 0;
                parsed.item = None;
                parsed.flags2 = Some(0);
                parsed.x = Some(0);
                parsed.map.clear();
                *tail = parsed.write();
                set_group_header_version(node, GROUP_VERSION_DISK)?;
            }
        }

        if let Node::Group { children, .. } = node {
            for (_, child) in children {
                convert_toolchest_node_to_disk(child, db, lang, so_mgr, alarm_groups, parts, stats)?;
            }
        }
        return Ok(());
    }

    match node.kind().as_str() {
        "Text" => convert_text_node_to_disk(node, lang, stats)?,
        "Switch" => {
            if let Ok(mut s) = Switch::parse(node.class_data()) {
                let has_emb = s.images.images.iter().any(image_info_has_payload)
                    || image_info_has_payload(&s.overlay_on)
                    || image_info_has_payload(&s.overlay_off);
                if has_emb {
                    stats.inline_images_preserved += 1;
                } else if s.save_flags & 1 != 0 {
                    convert_label_storage_to_disk(&mut s.labels, lang, stats)?;
                    for img in &mut s.images.images {
                        *img = empty_managed_image();
                    }
                    s.overlay_on = empty_managed_image();
                    s.overlay_off = empty_managed_image();
                    s.style = match s.style {
                        switch::Style::Part(p) => switch::Style::Name(parts.register(1, &p)?),
                        switch::Style::Name(n) => switch::Style::Name(n),
                    };
                    s.save_flags = 0;
                    node.set_class_data(&s.to_bytes())?;
                }
            } else {
                stats.inline_legacy_widgets += 1;
            }
        }
        "Lamp" => {
            if let Ok(mut l) = Lamp::parse(node.class_data()) {
                let has_emb = l.images.images.iter().any(image_info_has_payload);
                if has_emb {
                    stats.inline_images_preserved += 1;
                } else if l.save_flags & 1 != 0 {
                    convert_label_storage_to_disk(&mut l.labels, lang, stats)?;
                    for img in &mut l.images.images {
                        *img = empty_managed_image();
                    }
                    l.style = match l.style {
                        lamp::Style::Native(p) => lamp::Style::Name(parts.register(2, &p)?),
                        lamp::Style::Name(n) => lamp::Style::Name(n),
                    };
                    l.save_flags = 0;
                    node.set_class_data(&l.to_bytes())?;
                }
            } else {
                stats.inline_legacy_widgets += 1;
            }
        }
        "DataDisplay" => {
            if let Ok(mut d) = DataDisplay::parse(node.class_data()) {
                if d.save_flags & 1 != 0 {
                    convert_label_storage_to_disk(&mut d.labels, lang, stats)?;
                    if let Some(num) = &mut d.numeric {
                        if let Some(ut) = num.unit_texts.take() {
                            num.unit_id = alloc_lang_data_list(&ut, lang)?;
                            stats.lang_allocated += 1;
                        }
                    }
                    if let Some(inp) = &mut d.input {
                        if inp.extra.is_none() {
                            inp.extra = Some((0xFFFF, 0));
                        }
                    }
                    d.style = match d.style {
                        display::Style::Native(p) => display::Style::Name(parts.register(4, &p)?),
                        display::Style::Name(n) => display::Style::Name(n),
                    };
                    d.save_flags = 0;
                    node.set_class_data(&d.to_bytes())?;
                }
            } else {
                stats.inline_legacy_widgets += 1;
            }
        }
        "BarGraph" => {
            if let Ok(mut bg) = BarGraph::parse(node.class_data()) {
                if bg.save_flags & 1 != 0 {
                    convert_label_storage_to_disk(&mut bg.labels, lang, stats)?;
                    bg.style_name = parts.gauge(&bg.style_name, 0x40)?;
                    bg.save_flags = 0;
                    node.set_class_data(&bg.write())?;
                }
            }
        }
        "Meter" => {
            if let Ok(mut m) = Meter::parse(node.class_data()) {
                if m.save_flags & 1 != 0 {
                    convert_label_storage_to_disk(&mut m.labels, lang, stats)?;
                    m.style_name = parts.gauge(&m.style_name, 0x20)?;
                    m.save_flags = 0;
                    node.set_class_data(&m.write())?;
                }
            }
        }
        "AlarmSummary" => {
            if let Ok(mut a) = AlarmSummary::parse(node.class_data()) {
                let groups = db.alarm_groups();
                if a.alarm_group_name.is_empty() {
                    if let Some((_, gname)) = groups.first() {
                        a.alarm_group_name = gname.clone();
                    }
                }
                for lb in a.labels_mut() {
                    if let Some(list) = lb.texts.take() {
                        lb.string_id = alloc_lang_data_list(&list, lang)?;
                        stats.lang_allocated += 1;
                    }
                    lb.save_flags = 0;
                }
                a.clip_alarm_group = None;
                node.set_class_data(&a.write())?;
            }
        }
        "Image" => {
            stats.inline_images_preserved += 1;
        }
        _ => {}
    }

    Ok(())
}

/// Applies `bindings` to a converted on-disk SmartObject node, supporting `Tag`, `Color`, `Combo`,
/// scalar values, `AlarmGroup`, AND `Texts` (`LangManagerData` updates).
fn apply_smart_object_bindings(
    node: &mut Node,
    bindings: &BTreeMap<String, String>,
    db: &TagDb,
    lang: &mut LangTable,
    so_items: &BTreeMap<String, SoItem>,
    alarm_groups: &[(u32, String)],
) -> Result<(Vec<String>, bool), String> {
    let item_key = smartobj::item_id(node);
    let group_ver = node
        .class_data()
        .get(..4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or("group has no version")?;
    let Node::Group { tail, .. } = node else {
        return Err("expected a SmartObject group".into());
    };
    let mut t = Tail::parse(group_ver, tail)?;
    let had_embedded = t.item.is_some();
    if !had_embedded {
        if let Some(def) = item_key.as_deref().and_then(|k| so_items.get(k)) {
            t.item = Some(def.clone());
        }
    }

    let mut lang_dirty = false;
    let mut done = Vec::new();
    let mut inputs = Vec::new();
    let mut text_updates: Vec<(String, u32, String)> = Vec::new();

    for (key, value) in bindings {
        let ids: Vec<&str> = t.props.iter().map(|p| p.id.as_str()).collect();
        let p = t
            .props
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case(key))
            .ok_or_else(|| {
                format!(
                    "SmartObject '{}' does not have property '{key}' (available: {})",
                    node.name(),
                    ids.join(", ")
                )
            })?;
        match &p.value {
            PropValue::Tag { .. } => {
                let v = value.trim();
                let canonical = if !v.is_empty() {
                    resolve_var_link(db, v)?.1
                } else {
                    String::new()
                };
                inputs.push((p.id.clone(), PropInput::Variable(canonical)));
            }
            PropValue::Color(_) => {
                inputs.push((p.id.clone(), PropInput::Color(value.clone())));
            }
            PropValue::AlarmGroup { .. } => {
                let (id, canonical) = smartobj::resolve_alarm_group_id(alarm_groups, value)?;
                inputs.push((p.id.clone(), PropInput::AlarmGroup { id, name: canonical }));
            }
            PropValue::Texts { string_id, .. } if p.ptype == 0xc => {
                text_updates.push((p.id.clone(), *string_id, value.clone()));
            }
            _ => {
                inputs.push((p.id.clone(), PropInput::Combo(value.clone())));
            }
        }
    }

    if !inputs.is_empty() {
        done.extend(smartobj::set_props(&mut t, &inputs)?);
    }
    for (prop_id, sid, new_text) in text_updates {
        if lang.has(sid) {
            for li in 0..lang.languages as usize {
                lang.set_for_language(li, sid, &new_text)?;
            }
            lang_dirty = true;
            done.push(format!("{prop_id} = \"{new_text}\""));
        } else {
            return Err(format!("SmartObject text property '{prop_id}' has unallocated string_id {sid}"));
        }
    }
    for p in &mut t.props {
        if let PropValue::Tag { expr, .. } = &mut p.value {
            resolve_expr_oid(expr, db)?;
        }
    }
    if !had_embedded {
        t.item = None;
    }
    smartobj::write(node, &t)?;
    Ok((done, lang_dirty))
}

/// Checks if any active (non-disabled) variable property on a SmartObject remains unbound.
fn collect_unbound_so_warnings(node: &Node, so_items: &BTreeMap<String, SoItem>, warnings: &mut Vec<String>) {
    if let Node::Group { tail, children, .. } = node {
        let item_key = smartobj::item_id(node);
        if node.kind() == "SmartObject" || item_key.is_some() {
            if let Some(v) = node.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap())) {
                if let Ok(parsed) = Tail::parse(v, tail) {
                    let def = parsed
                        .item
                        .as_ref()
                        .or_else(|| item_key.as_deref().and_then(|k| so_items.get(k)));
                    let disabled = def.map(|d| disabled_placeholders(d, &parsed.props)).unwrap_or_default();
                    for p in &parsed.props {
                        if !matches!(p.value, PropValue::Tag { .. }) {
                            continue;
                        }
                        let inactive = def
                            .and_then(|d| d.placeholder(&p.id))
                            .is_some_and(|ph| disabled.contains(&(ph.f8 + 1)));
                        if !inactive && p.variable().is_none() {
                            warnings.push(format!(
                                "SmartObject '{}' variable property '{}' is unbound (Vijeo build error 4336 unless bound)",
                                node.name(),
                                p.id
                            ));
                        }
                    }
                }
            }
        }
        for (_, c) in children {
            collect_unbound_so_warnings(c, so_items, warnings);
        }
    }
}

fn deduplicate_tree_names(node: &mut Node, taken: &mut Vec<String>) -> Result<bool, String> {
    let mut renamed = false;
    let cur = node.name();
    if taken.iter().any(|t| t.eq_ignore_ascii_case(&cur)) {
        let next = free_name(&cur, taken);
        node.rename(&next)?;
        renamed = true;
    } else {
        taken.push(cur);
    }
    if let Node::Group { children, .. } = node {
        for (_, c) in children {
            deduplicate_tree_names(c, taken)?;
        }
    }
    Ok(renamed)
}

/// Builds Vijeo's unresolved placeholder chain (`:2.0` / `:2.0.0`) so a Toolchest variable not
/// present in the destination `TagDatabase` never retains a stale Toolchest OID.
fn build_unresolved_placeholder(names: &[&str], last_is_member: bool) -> String {
    let n = names.len();
    if last_is_member && n >= 2 {
        let mut parts: Vec<String> = Vec::with_capacity(n);
        for (i, &seg) in names[..n - 1].iter().enumerate() {
            let kind = if i + 1 == n - 1 { "T" } else { "F" };
            parts.push(format!("{{{kind},2:2.0,{seg}}}"));
        }
        parts.push(format!("{{T,3:2.0.0,{}}}", names[n - 1]));
        return parts.join(".");
    }
    names
        .iter()
        .enumerate()
        .map(|(i, &seg)| {
            let kind = if i + 1 == n { "T" } else { "F" };
            format!("{{{kind},2:2.0,{seg}}}")
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// Parses the member index `<m>` from a `{T,3:<tgt>.<oid>.<m>,<name>}` token body, if present.
fn parse_member_index(token: &str) -> Option<u32> {
    let rest = token.strip_prefix("T,3:")?;
    let (id_part, _) = rest.split_once(',')?;
    let mut segs = id_part.split('.');
    let _tgt = segs.next()?;
    let _oid = segs.next()?;
    let idx = segs.next()?.parse::<u32>().ok()?;
    (idx != 0).then_some(idx)
}

/// Rewrites all `{F|T,<kind>:<tgt>.<oid>[.<member>],<name>}` variable link chains inside `raw`
/// against the destination target's `TagDb`.
///
/// Works uniformly across ALL widget versions (including `Switch` v5 such as `Recipe\Part265`,
/// `DataDisplay` v6/v7, `Lamp` v2, `SmartObject`, animations, and legacy templates with non-1
/// target prefixes like `:662.677`):
/// - Variables found in `db` (including built-in struct members such as `_RecipeControlDefault.Status`
///   and `_RecipeControlDefault.Operation`) receive their real destination OIDs (`:1.<oid>`).
/// - Missing variables are converted to unresolved `:2.0` / `:2.0.0` placeholders and recorded in
///   `missing`, preventing stale Toolchest OIDs from aliasing unrelated variables or causing invalid
///   `StatusFlags` dependencies.
fn rewrite_toolchest_links_lenient(raw: &str, db: &TagDb, missing: &mut BTreeSet<String>) -> String {
    if raw.is_empty() || (!raw.contains("{F,") && !raw.contains("{T,")) {
        return raw.to_owned();
    }
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{'
            && i + 5 < bytes.len()
            && (bytes[i + 1] == b'F' || bytes[i + 1] == b'T')
            && bytes[i + 2] == b','
        {
            let chain_start = i;
            let mut names: Vec<&str> = Vec::new();
            let mut last_member_idx: Option<u32> = None;
            let mut last_is_member = false;
            let mut has_numeric_ref = false;
            let mut pos = i;
            let mut ok = true;
            loop {
                if pos >= bytes.len() || bytes[pos] != b'{' {
                    ok = false;
                    break;
                }
                let Some(rel_end) = raw[pos..].find('}') else {
                    ok = false;
                    break;
                };
                let token = &raw[pos + 1..pos + rel_end];
                let Some((head, seg_name)) = token.rsplit_once(',') else {
                    ok = false;
                    break;
                };
                if let Some((_, id_part)) = head.split_once(':') {
                    if id_part.contains('.') && id_part.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                        has_numeric_ref = true;
                    }
                }
                last_is_member = token.starts_with("T,3:");
                last_member_idx = parse_member_index(token);
                names.push(seg_name);
                pos += rel_end + 1;
                if pos < bytes.len() && bytes[pos] == b'.' && pos + 1 < bytes.len() && bytes[pos + 1] == b'{' {
                    pos += 1;
                } else {
                    break;
                }
            }
            if ok && has_numeric_ref && !names.is_empty() {
                let full_path = names.join(".");
                if let Ok((_, _, resolved)) = resolve_var_link(db, &full_path) {
                    out.push_str(&resolved);
                } else if last_is_member && names.len() >= 2 {
                    // Fallback for built-in system structs (e.g., `_RecipeControlDefault.Status` /
                    // `_RecipeControlDefault.Operation`) when the struct instance exists in `TagDb`
                    // even if its built-in type is not duplicated in the user `DataTypes` table.
                    let parent_path = names[..names.len() - 1].join(".");
                    if let (Ok((oid, _, parent_link)), Some(m_idx)) = (resolve_var_link(db, &parent_path), last_member_idx) {
                        let member_name = names[names.len() - 1];
                        out.push_str(&format!("{parent_link}.{{T,3:1.{oid}.{m_idx},{member_name}}}"));
                    } else {
                        missing.insert(full_path);
                        out.push_str(&build_unresolved_placeholder(&names, true));
                    }
                } else {
                    missing.insert(full_path);
                    out.push_str(&build_unresolved_placeholder(&names, false));
                }
                i = pos;
                continue;
            }
            out.push('{');
            i = chain_start + 1;
            continue;
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Rewrites all embedded Toolchest variable OID links across `node` and all descendants (including
/// legacy `Switch` v5, `DataDisplay` v6/v7, animations, and group children) against `db`.
fn resolve_toolchest_node_links_lenient(
    node: &mut Node,
    db: &TagDb,
    missing: &mut BTreeSet<String>,
) -> Result<(), String> {
    let missing_cell = std::cell::RefCell::new(BTreeSet::<String>::new());
    node.edit_all_strings(&|s| {
        if !s.contains("{F,") && !s.contains("{T,") {
            return None;
        }
        let mut local_missing = missing_cell.borrow_mut();
        let rewritten = rewrite_toolchest_links_lenient(s, db, &mut local_missing);
        (rewritten != s).then_some(rewritten)
    })?;
    missing.extend(missing_cell.into_inner());
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Public offline insertion API
// ---------------------------------------------------------------------------------------------------------------

/// Inserts a Toolchest part directly into a panel (base, popup, or master) of an open `.SwxCF`
/// without launching Vijeo-Frame.
///
/// Handles:
/// - All modern v3 Toolchest parts (SmartObjects, Groups, Images, Switches, Lamps, shapes).
/// - All legacy v2 `Image Library` EMF/BMP parts (automatically upgraded to modern v15 `Image` nodes).
/// - SmartObject `CSOItem` registration in `<comp>/SOManager/SOManagerData` and group upgrade to v9
///   (`so_flags = 0`).
/// - Allocation of embedded texts/fonts in `LangManagerData` (`Text` v9/v10/v11, `Switch`, `Lamp`,
///   `DataDisplay`, `BarGraph`, `Meter`, `AlarmSummary`, and SmartObject `Texts`/`Fonts` properties).
/// - Positioning at `(opts.x, opts.y)`, optional resizing/scaling to `(opts.width, opts.height)`,
///   explicit or deduplicated naming, variable/property `bindings`, unique `ObjectID` assignment,
///   `StatusFlags` variable dependency updates, and strict binary round-trip verification prior to write.
pub fn insert_toolchest_part_offline(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    opts: &ToolchestInsertOptions<'_>,
) -> VijeoResult<OfflinePanelInsertResult> {
    let loaded = load_part(opts.part_path, true)?;
    let mut nodes: Vec<Node> = match loaded.payload {
        LoadedPartPayload::Clip(clip) => {
            if clip.objects.is_empty() {
                return Err(VijeoError::invalid(
                    "part_path",
                    format!("Toolchest part '{}' contains no graphical objects", loaded.id),
                ));
            }
            clip.objects
        }
        LoadedPartPayload::LegacyImage { upgraded, .. } => vec![upgraded],
        LoadedPartPayload::Panel => {
            return Err(VijeoError::Refused(format!(
                "Toolchest part '{}' is a full-panel template (WindowObject) and cannot be inserted as a widget",
                loaded.id
            )));
        }
        LoadedPartPayload::LegacyUnsupported { guid } => {
            return Err(VijeoError::Refused(format!(
                "Toolchest part '{}' uses legacy v2 header ({guid}) and cannot be inserted offline",
                loaded.id
            )));
        }
        LoadedPartPayload::Unknown(e) => {
            return Err(VijeoError::invalid(
                "part_path",
                format!("cannot parse Toolchest part '{}': {e}", loaded.id),
            ));
        }
    };

    if let Some(w) = opts.width {
        if w < 1 {
            return Err(VijeoError::invalid("width", format!("width must be >= 1 (got {w})")));
        }
    }
    if let Some(h) = opts.height {
        if h < 1 {
            return Err(VijeoError::invalid("height", format!("height must be >= 1 (got {h})")));
        }
    }

    let all_screens = screens::list_screens(cfb, target_index, false);
    let mut screen = screens::find_screen(&all_screens, group, panel)
        .map_err(|e| VijeoError::invalid("panel", e))?
        .clone();
    let comp_dir = comp_dir_of(&screen.dir);
    let mut parts = super::native_parts::NativeParts::load(cfb, &comp_dir).map_err(VijeoError::Refused)?;
    let go_path = format!("{}/GraphicalObject", screen.dir);
    let sf_path = format!("{}/StatusFlags", screen.dir);
    let so_storage_path = format!("{comp_dir}/SOManager");
    let so_data_path = format!("{so_storage_path}/SOManagerData");

    let mut po = match crate::swx::stream(cfb, &go_path) {
        Some(raw) if !raw.is_empty() => PanelObjects::parse(&raw).map_err(VijeoError::Internal)?,
        _ => PanelObjects { version: 2, objects: Vec::new(), footer: vec![0, 0, 0, 0, 0] },
    };
    let mut sf = match crate::swx::stream(cfb, &sf_path) {
        Some(raw) => StatusFlags::parse(&raw).map_err(VijeoError::Internal)?,
        None => StatusFlags::empty(),
    };
    let (lang_path, lang_res) = crate::langdb::load(cfb, target_index)
        .ok_or_else(|| VijeoError::Internal("target is missing LangManager/LangManagerData".into()))?;
    let mut lang = lang_res.map_err(VijeoError::Internal)?;
    let db = load_tagdb(cfb, target_index).map_err(VijeoError::Internal)?;
    let alarm_groups = smartobj::alarm_group_name_ids_with_cfb(cfb, &comp_dir, &db);
    let mut so_mgr = match crate::swx::stream(cfb, &so_data_path) {
        Some(raw) if !raw.is_empty() => SoManagerData::parse(&raw).map_err(VijeoError::Internal)?,
        _ => SoManagerData::empty(),
    };

    let mut taken: Vec<String> = panel_walk(&po)
        .into_iter()
        .map(|(_, p)| p.rsplit('/').next().unwrap_or(&p).to_owned())
        .collect();
    let mut object_ids = ObjectIds::read(cfb, &screen.dir, &po).map_err(VijeoError::Refused)?;

    // Compute overall bounding box across all top-level nodes in the part.
    let min_x = nodes.iter().map(|n| n.rect()[0]).min().unwrap_or(0);
    let min_y = nodes.iter().map(|n| n.rect()[1]).min().unwrap_or(0);
    let max_x = nodes.iter().map(|n| n.rect()[2]).max().unwrap_or(min_x);
    let max_y = nodes.iter().map(|n| n.rect()[3]).max().unwrap_or(min_y);
    let cur_w = (max_x - min_x + 1).max(1);
    let cur_h = (max_y - min_y + 1).max(1);
    let target_w = opts.width.unwrap_or(cur_w);
    let target_h = opts.height.unwrap_or(cur_h);
    let need_scale = target_w != cur_w || target_h != cur_h;
    let sx = target_w as f64 / cur_w as f64;
    let sy = target_h as f64 / cur_h as f64;

    let mut changes = Vec::new();
    let mut warnings = Vec::new();
    let mut notes = Vec::new();
    let mut missing_vars = BTreeSet::new();
    let mut stats = ConvertStats::default();
    let mut lang_dirty = false;

    lang.begin_batch().map_err(VijeoError::Internal)?;
    let insert_res: Result<(), String> = (|| {
        let single = nodes.len() == 1;
        for (idx, mut node) in nodes.drain(..).enumerate() {
            // 1. Apply requested name or deduplicate recursively.
            if let Some(req_name) = opts.name.map(str::trim).filter(|s| !s.is_empty()) {
                if single {
                    if taken.iter().any(|t| t.eq_ignore_ascii_case(req_name)) {
                        return Err(format!(
                            "an object named '{req_name}' already exists in panel '{}'",
                            screen.path()
                        ));
                    }
                    node.rename(req_name)?;
                    taken.push(req_name.to_owned());
                    if let Node::Group { children, .. } = &mut node {
                        for (_, c) in children {
                            deduplicate_tree_names(c, &mut taken)?;
                        }
                    }
                } else {
                    let base = format!("{req_name}_{}", idx + 1);
                    let chosen = if taken.iter().any(|t| t.eq_ignore_ascii_case(&base)) {
                        free_name(&base, &mut taken)
                    } else {
                        taken.push(base.clone());
                        base
                    };
                    node.rename(&chosen)?;
                    if let Node::Group { children, .. } = &mut node {
                        for (_, c) in children {
                            deduplicate_tree_names(c, &mut taken)?;
                        }
                    }
                }
            } else {
                deduplicate_tree_names(&mut node, &mut taken)?;
            }

            // 2. Position at (opts.x, opts.y).
            let dx = opts.x - min_x;
            let dy = opts.y - min_y;
            if dx != 0 || dy != 0 {
                node.shift(dx, dy)?;
            }

            // 3. Convert clipboard/Toolchest format to on-disk `.SwxCF` format.
            convert_toolchest_node_to_disk(&mut node, &db, &mut lang, &mut so_mgr, &alarm_groups, &mut parts, &mut stats)?;
            if stats.lang_allocated > 0 {
                lang_dirty = true;
            }

            // 4. Optional scaling to (target_w, target_h) relative to (opts.x, opts.y).
            if need_scale {
                let (_, _, scale_lang_dirty) =
                    scale_node(&mut node, Some(&mut lang), sx, sy, opts.x, opts.y, false)?;
                lang_dirty |= scale_lang_dirty;
                if let Some(so_id) = smartobj::item_id(&node) {
                    if let Some((_, def)) = so_mgr.entries.iter().find(|(k, _)| k.eq_ignore_ascii_case(&so_id)) {
                        let r = node.rect();
                        let nw = (r[2] - r[0] + 1) as u32;
                        let nh = (r[3] - r[1] + 1) as u32;
                        if (def.min_width > 0 && nw < def.min_width)
                            || (def.min_height > 0 && nh < def.min_height)
                            || (def.max_width > 0 && nw > def.max_width)
                            || (def.max_height > 0 && nh > def.max_height)
                        {
                            warnings.push(format!(
                                "SmartObject '{}' resized to {nw}x{nh}, outside declared bounds [{}..{}]x[{}..{}]",
                                node.name(),
                                def.min_width,
                                def.max_width,
                                def.min_height,
                                def.max_height
                            ));
                        }
                    }
                }
            }

            // 5. Apply optional property/variable bindings.
            let so_map = so_mgr.as_map();
            if !opts.bindings.is_empty() {
                if node.is_group() && (node.kind() == "SmartObject" || smartobj::item_id(&node).is_some()) {
                    let (done, b_dirty) =
                        apply_smart_object_bindings(&mut node, opts.bindings, &db, &mut lang, &so_map, &alarm_groups)?;
                    lang_dirty |= b_dirty;
                    for line in done {
                        changes.push(format!("  bind {line}"));
                    }
                } else if single || idx == 0 {
                    // Standard widget bindings: handle `text` on Text nodes directly, and delegate
                    // other properties to `set_properties_offline`.
                    let mut rest = BTreeMap::new();
                    for (k, v) in opts.bindings {
                        if node.kind() == "Text" && (k.eq_ignore_ascii_case("text") || k.eq_ignore_ascii_case("label")) {
                            let old = super::disk::own_string_ids(&node)
                                .first()
                                .and_then(|&id| lang.text(id))
                                .unwrap_or("")
                                .to_owned();
                            let (_, t_dirty) = set_text_offline(&mut node, &mut lang, &old, v)?;
                            lang_dirty |= t_dirty;
                            changes.push(format!("  bind text = \"{v}\""));
                        } else {
                            rest.insert(k.clone(), v.clone());
                        }
                    }
                    if !rest.is_empty() {
                        let (done, p_dirty) =
                            set_properties_offline(&mut node, &rest, &mut lang, &db, &so_map, &alarm_groups)?;
                        lang_dirty |= p_dirty;
                        for line in done {
                            changes.push(format!("  bind {line}"));
                        }
                    }
                }
            }

            // 6. Rewrite all variable OID links across every widget version (including Switch v5,
            // DataDisplay v6/v7, animations, and group children) against destination TagDb.
            let _ = resolve_node_links(&mut node, &db);
            resolve_toolchest_node_links_lenient(&mut node, &db, &mut missing_vars)?;

            // 7. Warn on any remaining unbound required SmartObject variable properties.
            collect_unbound_so_warnings(&node, &so_map, &mut warnings);

            // 8. Assign fresh unique ObjectIDs and append to panel.
            object_ids.assign(&mut node)?;
            let rect = node.rect();
            let (fw, fh) = (rect[2] - rect[0] + 1, rect[3] - rect[1] + 1);
            changes.insert(
                0,
                format!(
                    "inserted Toolchest part '{}' ({}) as '{}' at ({}, {}) ({}x{})",
                    loaded.id,
                    node.kind(),
                    node.name(),
                    rect[0],
                    rect[1],
                    fw,
                    fh
                ),
            );
            po.objects.push(([0u8; 16], node));
        }
        Ok(())
    })();

    if let Err(e) = insert_res {
        lang.abort_batch();
        return Err(VijeoError::invalid("bindings", e));
    }
    lang.commit_batch().map_err(VijeoError::Internal)?;

    for var in missing_vars {
        warnings.push(format!(
            "variable '{var}' referenced by Toolchest part '{}' does not exist in target TagDatabase (left as unresolved placeholder)",
            loaded.id
        ));
    }

    if !stats.so_registered.is_empty() {
        notes.push(format!(
            "registered {} SmartObject definition(s) in SOManager/SOManagerData: {}",
            stats.so_registered.len(),
            stats.so_registered.join(", ")
        ));
    }
    if stats.lang_allocated > 0 {
        notes.push(format!(
            "allocated {} LangManagerData string/font entry(ies)",
            stats.lang_allocated
        ));
    }
    if stats.inline_images_preserved > 0 {
        notes.push(format!(
            "preserved {} embedded BMP/EMF image payload(s) inline for Vijeo BitmapManager import on open",
            stats.inline_images_preserved
        ));
    }
    if stats.inline_legacy_widgets > 0 {
        notes.push(format!(
            "preserved {} legacy widget version payload(s) (Switch v5 / DataDisplay v6-v7) inline for Vijeo upgrade on open",
            stats.inline_legacy_widgets
        ));
    }

    // Strict binary round-trip verification BEFORE mutating the CFB.
    let new_go = po.stream();
    PanelObjects::parse(&new_go).map_err(|e| {
        VijeoError::Internal(format!(
            "internal verification failed after inserting Toolchest part into GraphicalObject: {e}"
        ))
    })?;
    let var_ids = collect_panel_var_ids(&po);
    sf.update_var_deps(&var_ids);
    let new_sf = sf.encode();
    StatusFlags::parse(&new_sf).map_err(|e| {
        VijeoError::Internal(format!("internal verification failed after updating StatusFlags: {e}"))
    })?;
    if lang_dirty {
        LangTable::parse(lang.b.clone()).map_err(|e| {
            VijeoError::Internal(format!("internal verification failed after updating LangManagerData: {e}"))
        })?;
    }
    let so_dirty = !stats.so_registered.is_empty();
    let new_so = if so_dirty {
        let bytes = so_mgr.write();
        SoManagerData::parse(&bytes).map_err(|e| {
            VijeoError::Internal(format!("internal verification failed after updating SOManagerData: {e}"))
        })?;
        Some(bytes)
    } else {
        None
    };

    let objects = screens::parse_panel_objects_with_alarm_groups(&new_go, Some(&lang), &alarm_groups)
        .map_err(VijeoError::Internal)?;
    screen.objects = objects.len();

    if !opts.dry_run {
        parts.commit(cfb, &comp_dir).map_err(VijeoError::Internal)?;
        object_ids.commit(cfb).map_err(VijeoError::Internal)?;
        crate::swx::write_stream(cfb, &go_path, &new_go)?;
        crate::swx::write_stream(cfb, &sf_path, &new_sf)?;
        if lang_dirty {
            crate::swx::write_stream(cfb, &lang_path, &lang.b)?;
        }
        if let Some(ref so_bytes) = new_so {
            if !cfb.is_storage(&so_storage_path) {
                cfb.create_storage_all(&so_storage_path)
                    .map_err(|e| VijeoError::Internal(format!("failed to create storage {so_storage_path}: {e}")))?;
            }
            crate::swx::write_stream(cfb, &so_data_path, so_bytes)?;
        }
    }

    Ok(OfflinePanelInsertResult {
        screen,
        applied: !opts.dry_run,
        changes,
        objects,
        warnings,
        notes,
    })
}

// ---------------------------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn built_in_toolchest_dir() -> PathBuf {
        PathBuf::from(r"C:\Program Files (x86)\Schneider Electric\Vijeo-Designer 6.3\Vijeo-Frame\Toolchest")
    }

    fn corpus_path(rel: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(r"..\..\docs\reference\vd-6.3\corpus")
            .join(rel)
    }

    fn write_mfc_cstr(out: &mut Vec<u8>, s: &str) {
        let units: Vec<u16> = s.encode_utf16().collect();
        out.extend_from_slice(&[0xFF, 0xFE, 0xFF]);
        assert!(units.len() < 0xFF);
        out.push(units.len() as u8);
        for u in units {
            out.extend_from_slice(&u.to_le_bytes());
        }
    }

    #[test]
    fn synthetic_tcp_list_and_inspect() {
        let dir = std::env::temp_dir().join(format!("vijeo-vdz-toolchest-synth-{}", std::process::id()));
        let cat_dir = dir.join("Custom").join("Basic");
        std::fs::create_dir_all(&cat_dir).unwrap();
        let tcp_path = cat_dir.join(TCPARTS_FILE);

        // Build a valid Text v11 widget Clip and wrap it in a synthetic TCParts.tcp with ImagesAndNames.
        let txt = shapes::Text::default_text("Motor Run");
        let node = Node::new_leaf(
            guid_bytes(shapes::GUID_TEXT).unwrap(),
            "LblMotor",
            [10, 20, 120, 30],
            &EMPTY_EXTENSION,
            &txt.write(),
        )
        .unwrap();
        let clip = Clip {
            anchor: (10, 20),
            objects: vec![node],
            tags: crate::objects::EMPTY_TAGS.to_vec(),
        };
        let mut part_bytes = vec![2, 0, 0, 0, 0, 0, 1, 0];
        part_bytes.extend_from_slice(&clip.to_cfb().unwrap());

        // Minimal v4 ImagesAndNames with 1 entry, 0 thumbnails, 1 part ID (7).
        let mut im = Vec::new();
        im.extend_from_slice(&4u32.to_le_bytes());
        im.extend_from_slice(&8u32.to_le_bytes());
        im.extend_from_slice(&1u32.to_le_bytes());
        write_mfc_cstr(&mut im, "MotorLabel");
        write_mfc_cstr(&mut im, "Motor status text");
        im.extend_from_slice(&120u32.to_le_bytes());
        im.extend_from_slice(&30u32.to_le_bytes());
        im.extend_from_slice(&1u16.to_le_bytes());
        write_mfc_cstr(&mut im, "TC_Object_Data");
        im.extend_from_slice(&0u32.to_le_bytes()); // bmp list 1
        im.extend_from_slice(&0u32.to_le_bytes()); // bmp list 2
        im.extend_from_slice(&1u16.to_le_bytes()); // 1 part id
        im.extend_from_slice(&7u32.to_le_bytes()); // Part7

        {
            let mut c = cfb::CompoundFile::create_with_version(cfb::Version::V3, Cursor::new(Vec::new())).unwrap();
            c.create_stream("/ImagesAndNames").unwrap().write_all(&im).unwrap();
            c.create_stream("/Part7").unwrap().write_all(&part_bytes).unwrap();
            c.flush().unwrap();
            std::fs::write(&tcp_path, c.into_inner().into_inner()).unwrap();
        }

        let roots = [dir.clone()];
        let listed = list_toolchest_parts(&roots, Some("Motor"), Some("Basic")).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, r"Custom\Basic\Part7");
        assert_eq!(listed[0].name, "MotorLabel");
        assert_eq!(listed[0].description, "Motor status text");
        assert_eq!(listed[0].kind, ToolchestPartKind::Object);
        assert_eq!(listed[0].width, Some(120));
        assert_eq!(listed[0].height, Some(30));

        let resolved = resolve_toolchest_part_path(&roots, r"Custom\Basic\MotorLabel").unwrap();
        assert_eq!(resolved, listed[0].part_path);

        let info = inspect_toolchest_part(&listed[0].part_path).unwrap();
        assert!(info.insertable_offline);
        assert_eq!(info.objects.len(), 1);
        assert_eq!(info.objects[0].kind, "Text");
        assert_eq!(info.width, 120);
        assert_eq!(info.height, 30);
        assert!(info.texts.iter().any(|t| t == "Motor Run"), "{:?}", info.texts);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn real_somanager_data_roundtrip_byte_exact() {
        let vdz = corpus_path("McpCarpetas.vdz");
        if !vdz.exists() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&vdz).unwrap();
        let raw = crate::swx::stream(&mut cfb, "/Targets/Target 1/Component 1/SOManager/SOManagerData").unwrap();
        let parsed = SoManagerData::parse(&raw).unwrap();
        assert_eq!(parsed.version, 9);
        assert_eq!(parsed.flag, 1);
        assert_eq!(parsed.entries.len(), 4);
        assert_eq!(parsed.write(), raw, "SOManagerData must round-trip byte-for-byte");
    }

    #[test]
    fn real_toolchest_browse_and_inspect() {
        let tc_dir = built_in_toolchest_dir();
        if !tc_dir.exists() {
            return;
        }
        let dirs = default_toolchest_dirs();
        assert!(!dirs.is_empty());

        let roots = [tc_dir];

        // 1. DateTime SmartObjects
        let dt_parts = list_toolchest_parts(&roots, None, Some("DateTime")).unwrap();
        assert_eq!(dt_parts.len(), 8);
        let date_disp = dt_parts.iter().find(|p| p.name == "Date_Display_01").unwrap();
        assert_eq!(date_disp.kind, ToolchestPartKind::SmartObject);
        let info = inspect_toolchest_part(&date_disp.part_path).unwrap();
        assert!(info.insertable_offline);
        let so = info.smart_object.as_ref().expect("expected SmartObject metadata");
        assert_eq!(so.item_id, "DATEDISP220804184201");
        assert!(info.bindable_params.iter().any(|p| p.id == "DayVariable"));
        assert!(info.texts.iter().any(|t| t == "mm/dd/yyyy"), "{:?}", info.texts);

        // 2. Legacy v2 Image Library EMF part
        let arrows = list_toolchest_parts(&roots, Some("Arrowhead"), Some(r"Image Library\Arrows")).unwrap();
        assert!(!arrows.is_empty());
        let arrowhead = arrows.iter().find(|p| p.name == "Arrowhead").unwrap();
        assert_eq!(arrowhead.kind, ToolchestPartKind::Image);
        let arrow_info = inspect_toolchest_part(&arrowhead.part_path).unwrap();
        assert!(arrow_info.insertable_offline);
        assert_eq!(arrow_info.bitmaps.len(), 1);
        assert_eq!(arrow_info.bitmaps[0].format, "EMF");
        assert!(arrow_info.bitmaps[0].byte_len > 100);

        // 3. Modern Schneider Electric Image Library v13/v15 part
        let se_imgs = list_toolchest_parts(&roots, None, Some(r"Schneider Electric Image Library\AirportSigns")).unwrap();
        assert!(!se_imgs.is_empty());
        let se_info = inspect_toolchest_part(&se_imgs[0].part_path).unwrap();
        assert!(se_info.insertable_offline);
        assert_eq!(se_info.kind, ToolchestPartKind::Image);
        assert!(!se_info.bitmaps.is_empty());

        // 4. Full-panel template (Templates\XBTGK) is cleanly flagged non-insertable
        let tpl = list_toolchest_parts(&roots, None, Some(r"Templates\XBTGK")).unwrap();
        assert!(tpl.iter().any(|p| p.kind == ToolchestPartKind::Panel));
        let panel_part = tpl.iter().find(|p| p.kind == ToolchestPartKind::Panel).unwrap();
        let panel_info = inspect_toolchest_part(&panel_part.part_path).unwrap();
        assert!(!panel_info.insertable_offline);

        // 5. Graph\BarGraph\Vertical and Graph\PieGraph (edge case: 5 Part streams vs 4 ImagesAndNames records)
        let bars = list_toolchest_parts(&roots, None, Some(r"Graph\BarGraph\Vertical")).unwrap();
        assert_eq!(bars.len(), 14);
        assert!(bars.iter().all(|b| b.kind == ToolchestPartKind::SmartObject));
        let bar_info = inspect_toolchest_part(&bars[0].part_path).unwrap();
        assert!(bar_info.insertable_offline);
        assert!(bar_info.smart_object.is_some());
        assert!(!bar_info.bindable_params.is_empty());

        let pies = list_toolchest_parts(&roots, None, Some(r"Graph\PieGraph")).unwrap();
        assert_eq!(pies.len(), 5);
        for pie in &pies {
            let pi = inspect_toolchest_part(&pie.part_path).unwrap();
            assert!(pi.insertable_offline);
        }

        // 6. Security category (mixed SmartObjects, Switches, Lamps, Groups)
        let sec = list_toolchest_parts(&roots, None, Some("Security")).unwrap();
        assert!(sec.len() >= 11, "expected at least 11 Security parts, got {}", sec.len());
        for s in &sec {
            let si = inspect_toolchest_part(&s.part_path).unwrap();
            assert!(si.insertable_offline, "expected Security part '{}' to be insertable", s.id);
        }
    }

    #[test]
    fn real_toolchest_offline_insert_smart_object_and_images_into_corpus_vdz() {
        let tc_dir = built_in_toolchest_dir();
        let vdz = corpus_path("McpAlarmas.vdz");
        if !tc_dir.exists() || !vdz.exists() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&vdz).unwrap();
        let baseline_errors = crate::validator::collect_cfb(&mut cfb, None, None)
            .unwrap()
            .diagnostics
            .into_iter()
            .filter(|d| matches!(d.severity, crate::validator::catalog::Severity::Error))
            .count();

        let screens = screens::list_screens(&mut cfb, 0, false);
        let panel_name = screens[0].name.clone();
        let db = load_tagdb(&mut cfb, 0).unwrap();
        let first_var = db.vars.first().map(|v| v.name.clone()).unwrap_or_default();

        let roots = [tc_dir];

        // 1. Insert Date_Display_01 SmartObject into a target that has NO SOManager storage yet!
        let dt_path = resolve_toolchest_part_path(&roots, r"DateTime\Date_Display_01").unwrap();
        let mut bindings = BTreeMap::new();
        bindings.insert("VariableType".into(), "0".into()); // String mode -> uses DateVariable
        bindings.insert("TextColor".into(), "FF0000".into());
        if !first_var.is_empty() {
            bindings.insert("DateVariable".into(), first_var.clone());
        }
        let res_so = insert_toolchest_part_offline(
            &mut cfb,
            0,
            None,
            &panel_name,
            &ToolchestInsertOptions {
                part_path: &dt_path,
                x: 40,
                y: 50,
                width: Some(150),
                height: Some(30),
                name: Some("MyClockDate"),
                bindings: &bindings,
                dry_run: false,
            },
        )
        .unwrap();
        assert!(res_so.applied);
        assert!(res_so.objects.iter().any(|o| o.name == "MyClockDate"));
        assert!(
            res_so.notes.iter().any(|n| n.contains("DATEDISP220804184201")),
            "expected SOManagerData registration note: {:?}",
            res_so.notes
        );

        // Verify SOManagerData was created cleanly and contains DATEDISP220804184201.
        let so_raw = crate::swx::stream(&mut cfb, "/Targets/Target 1/Component 1/SOManager/SOManagerData").unwrap();
        let so_mgr = SoManagerData::parse(&so_raw).unwrap();
        assert_eq!(so_mgr.entries.len(), 1);
        assert_eq!(so_mgr.entries[0].0, "DATEDISP220804184201");

        // Verify the inserted SmartObject node on disk is v9 with so_flags=0 and its child Text v9 is on-disk in LangTable.
        let go_raw = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", res_so.screen.dir)).unwrap();
        let po = PanelObjects::parse(&go_raw).unwrap();
        let (_, so_node) = po.objects.iter().find(|(_, n)| n.name() == "MyClockDate").unwrap();
        assert_eq!(so_node.rect(), [40, 50, 189, 79]);
        let gver = u32::from_le_bytes(so_node.class_data()[0..4].try_into().unwrap());
        assert_eq!(gver, 9);
        let tail = smartobj::read_any(so_node).unwrap().unwrap();
        assert_eq!(tail.so_flags, 0);
        assert!(tail.item.is_none());
        assert!(tail.props.iter().all(|p| p.flags == 0));

        // 2. Insert a legacy v2 Image Library EMF part (Image Library\Arrows\Part0).
        let arrow_path = resolve_toolchest_part_path(&roots, r"Image Library\Arrows\Part0").unwrap();
        let empty = BTreeMap::new();
        let res_arrow = insert_toolchest_part_offline(
            &mut cfb,
            0,
            None,
            &panel_name,
            &ToolchestInsertOptions {
                part_path: &arrow_path,
                x: 220,
                y: 60,
                width: Some(80),
                height: Some(60),
                name: Some("ArrowIcon"),
                bindings: &empty,
                dry_run: false,
            },
        )
        .unwrap();
        assert!(res_arrow.applied);
        assert!(res_arrow.objects.iter().any(|o| o.name == "ArrowIcon" && o.kind == "Image"));

        // 3. Insert a modern Schneider Electric Image Library part in dry_run mode.
        let se_imgs = list_toolchest_parts(&roots, None, Some(r"Schneider Electric Image Library\Motors")).unwrap();
        assert!(!se_imgs.is_empty());
        let before_count = res_arrow.objects.len();
        let res_dry = insert_toolchest_part_offline(
            &mut cfb,
            0,
            None,
            &panel_name,
            &ToolchestInsertOptions {
                part_path: &se_imgs[0].part_path,
                x: 320,
                y: 60,
                width: None,
                height: None,
                name: Some("MotorIconDry"),
                bindings: &empty,
                dry_run: true,
            },
        )
        .unwrap();
        assert!(!res_dry.applied);
        assert_eq!(res_dry.objects.len(), before_count + 1);

        // Confirm dry_run did not mutate GraphicalObject.
        let go_after = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", res_arrow.screen.dir)).unwrap();
        let po_after = PanelObjects::parse(&go_after).unwrap();
        assert_eq!(po_after.objects.len(), before_count);

        // 4. Error-path guards: duplicate name, invalid width, full-panel template refusal.
        assert!(insert_toolchest_part_offline(
            &mut cfb,
            0,
            None,
            &panel_name,
            &ToolchestInsertOptions {
                part_path: &arrow_path,
                x: 10,
                y: 10,
                width: None,
                height: None,
                name: Some("ArrowIcon"),
                bindings: &empty,
                dry_run: false,
            },
        )
        .is_err());

        assert!(insert_toolchest_part_offline(
            &mut cfb,
            0,
            None,
            &panel_name,
            &ToolchestInsertOptions {
                part_path: &arrow_path,
                x: 10,
                y: 10,
                width: Some(0),
                height: None,
                name: None,
                bindings: &empty,
                dry_run: false,
            },
        )
        .is_err());

        let tpl = list_toolchest_parts(&roots, None, Some(r"Templates\XBTGK")).unwrap();
        let panel_part = tpl.iter().find(|p| p.kind == ToolchestPartKind::Panel).unwrap();
        assert!(insert_toolchest_part_offline(
            &mut cfb,
            0,
            None,
            &panel_name,
            &ToolchestInsertOptions {
                part_path: &panel_part.part_path,
                x: 0,
                y: 0,
                width: None,
                height: None,
                name: None,
                bindings: &empty,
                dry_run: false,
            },
        )
        .is_err());

        // 5. Full offline static validation must introduce 0 new errors!
        let after_errors: Vec<_> = crate::validator::collect_cfb(&mut cfb, None, None)
            .unwrap()
            .diagnostics
            .into_iter()
            .filter(|d| matches!(d.severity, crate::validator::catalog::Severity::Error))
            .collect();
        assert_eq!(
            after_errors.len(),
            baseline_errors,
            "unexpected new validation errors after Toolchest insertion: {after_errors:?}"
        );
    }

    #[test]
    fn real_toolchest_offline_insert_into_existing_somanager_corpus() {
        let tc_dir = built_in_toolchest_dir();
        let vdz = corpus_path("McpCarpetas.vdz");
        if !tc_dir.exists() || !vdz.exists() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&vdz).unwrap();
        let baseline_errors = crate::validator::collect_cfb(&mut cfb, None, None)
            .unwrap()
            .diagnostics
            .into_iter()
            .filter(|d| matches!(d.severity, crate::validator::catalog::Severity::Error))
            .count();

        let screens = screens::list_screens(&mut cfb, 0, false);
        let panel_name = screens[0].name.clone();
        let db = load_tagdb(&mut cfb, 0).unwrap();
        // Find an integer variable for BarGraphV_0001_01 (`Variable` property).
        let int_var = db
            .vars
            .iter()
            .find(|v| !v.name.is_empty())
            .map(|v| v.name.clone())
            .unwrap();

        // Insert a brand-new SmartObject (BarGraphV_0001_01) into McpCarpetas which already has 4 SOManagerData items.
        let bar_path = resolve_toolchest_part_path(&[tc_dir], r"Graph\BarGraph\Vertical\BarGraphV_0001_01").unwrap();
        let mut bindings = BTreeMap::new();
        bindings.insert("Value".into(), int_var.clone());
        let res = insert_toolchest_part_offline(
            &mut cfb,
            0,
            None,
            &panel_name,
            &ToolchestInsertOptions {
                part_path: &bar_path,
                x: 20,
                y: 30,
                width: None,
                height: None,
                name: Some("LevelBar"),
                bindings: &bindings,
                dry_run: false,
            },
        )
        .unwrap();
        assert!(res.applied);
        assert!(res.warnings.is_empty(), "expected 0 warnings when Variable is bound: {:?}", res.warnings);

        // Existing 4 SOManagerData entries preserved + 1 newly registered = 5!
        let so_raw = crate::swx::stream(&mut cfb, "/Targets/Target 1/Component 1/SOManager/SOManagerData").unwrap();
        let so_mgr = SoManagerData::parse(&so_raw).unwrap();
        assert_eq!(so_mgr.entries.len(), 5);

        // StatusFlags must include the bound variable's OID.
        let sf_raw = crate::swx::stream(&mut cfb, &format!("{}/StatusFlags", res.screen.dir)).unwrap();
        let sf = StatusFlags::parse(&sf_raw).unwrap();
        let (var_oid, _, _) = resolve_var_link(&db, &int_var).unwrap();
        assert!(
            sf.deps.iter().any(|d| d == &format!("(1){var_oid}")),
            "expected StatusFlags to record (1){var_oid}, got {:?}",
            sf.deps
        );

        // Full offline static validation must introduce 0 new errors!
        let after_errors: Vec<_> = crate::validator::collect_cfb(&mut cfb, None, None)
            .unwrap()
            .diagnostics
            .into_iter()
            .filter(|d| matches!(d.severity, crate::validator::catalog::Severity::Error))
            .collect();
        assert_eq!(
            after_errors.len(),
            baseline_errors,
            "unexpected new validation errors: {after_errors:?}"
        );
    }

    #[test]
    fn real_toolchest_offline_insert_recipe_switch_v5_resolves_oids_and_status_flags() {
        let tc_dir = built_in_toolchest_dir();
        let cosas = corpus_path(r"cosas\cosas.SwxCF");
        let alarmas = corpus_path("McpAlarmas.vdz");
        if !tc_dir.exists() || !cosas.exists() {
            return;
        }
        let roots = [tc_dir];
        let send_path = resolve_toolchest_part_path(&roots, r"Recipe\Part265").unwrap();
        let empty = BTreeMap::new();

        // 1. Insert Recipe\Part265 (Switch v5) into cosas.SwxCF which has `_RecipeControlDefault`.
        let mut cfb = crate::swx::open_swx(&cosas).unwrap();
        let baseline_errors = crate::validator::collect_cfb(&mut cfb, None, None)
            .unwrap()
            .diagnostics
            .into_iter()
            .filter(|d| matches!(d.severity, crate::validator::catalog::Severity::Error))
            .count();
        let screens = screens::list_screens(&mut cfb, 0, false);
        let panel_name = screens[0].name.clone();
        let db = load_tagdb(&mut cfb, 0).unwrap();
        let (rc_oid, _, _) = resolve_var_link(&db, "_RecipeControlDefault").unwrap();
        assert_ne!(rc_oid, 22, "cosas.SwxCF should have a distinct OID from Toolchest's stale 22");

        let res = insert_toolchest_part_offline(
            &mut cfb,
            0,
            None,
            &panel_name,
            &ToolchestInsertOptions {
                part_path: &send_path,
                x: 40,
                y: 40,
                width: None,
                height: None,
                name: Some("TC_RecSend"),
                bindings: &empty,
                dry_run: false,
            },
        )
        .unwrap();
        assert!(res.applied);
        assert!(
            res.warnings.is_empty(),
            "expected 0 missing-var warnings on cosas.SwxCF, got: {:?}",
            res.warnings
        );

        let go_raw = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", res.screen.dir)).unwrap();
        let po = PanelObjects::parse(&go_raw).unwrap();
        let (_, sw_node) = po.objects.iter().find(|(_, n)| n.name() == "TC_RecSend").unwrap();
        let own_strings = crate::objects::strings_in(&sw_node.own_bytes(), 0);
        let joined = own_strings.join("\n");
        assert!(
            !joined.contains(":1.22,"),
            "stale Toolchest OID :1.22 must not remain in Switch v5: {joined}"
        );
        assert!(
            joined.contains(&format!("{{T,2:1.{rc_oid},_RecipeControlDefault}}.{{T,3:1.{rc_oid}.7,Status}}")),
            "expected resolved Status OID :1.{rc_oid}.7 in Interlock: {joined}"
        );
        assert!(
            joined.contains(&format!("{{T,2:1.{rc_oid},_RecipeControlDefault}}.{{T,3:1.{rc_oid}.5,Operation}}")),
            "expected resolved Operation OID :1.{rc_oid}.5 in When Touch: {joined}"
        );

        let sf_raw = crate::swx::stream(&mut cfb, &format!("{}/StatusFlags", res.screen.dir)).unwrap();
        let sf = StatusFlags::parse(&sf_raw).unwrap();
        assert!(
            sf.deps.iter().any(|d| d == &format!("(1){rc_oid}")),
            "expected StatusFlags to include (1){rc_oid}, got {:?}",
            sf.deps
        );
        assert!(
            !sf.deps.iter().any(|d| d == "(1)22"),
            "StatusFlags must not contain stale Toolchest OID (1)22: {:?}",
            sf.deps
        );

        let after_errors: Vec<_> = crate::validator::collect_cfb(&mut cfb, None, None)
            .unwrap()
            .diagnostics
            .into_iter()
            .filter(|d| matches!(d.severity, crate::validator::catalog::Severity::Error))
            .collect();
        assert_eq!(
            after_errors.len(),
            baseline_errors,
            "unexpected new validation errors after inserting Recipe\\Part265 into cosas.SwxCF: {after_errors:?}"
        );

        // 2. Insert Recipe\Part265 into McpAlarmas.vdz (no `_RecipeControlDefault`) -> must convert
        // stale :1.22 to unresolved :2.0 / :2.0.0 placeholders and emit warnings.
        if alarmas.exists() {
            let mut cfb2 = crate::swx::open_vdz(&alarmas).unwrap();
            let screens2 = screens::list_screens(&mut cfb2, 0, false);
            let panel2 = screens2[0].name.clone();
            let res2 = insert_toolchest_part_offline(
                &mut cfb2,
                0,
                None,
                &panel2,
                &ToolchestInsertOptions {
                    part_path: &send_path,
                    x: 40,
                    y: 40,
                    width: None,
                    height: None,
                    name: Some("TC_RecSendNoRC"),
                    bindings: &empty,
                    dry_run: false,
                },
            )
            .unwrap();
            assert!(
                !res2.warnings.is_empty(),
                "expected missing _RecipeControlDefault warning on McpAlarmas.vdz"
            );
            let go2 = crate::swx::stream(&mut cfb2, &format!("{}/GraphicalObject", res2.screen.dir)).unwrap();
            let po2 = PanelObjects::parse(&go2).unwrap();
            let (_, sw2) = po2.objects.iter().find(|(_, n)| n.name() == "TC_RecSendNoRC").unwrap();
            let joined2 = crate::objects::strings_in(&sw2.own_bytes(), 0).join("\n");
            assert!(!joined2.contains(":1.22"), "stale :1.22 must be cleared: {joined2}");
            assert!(joined2.contains("{T,2:2.0,_RecipeControlDefault}"), "expected :2.0 placeholder: {joined2}");
            let sf2_raw = crate::swx::stream(&mut cfb2, &format!("{}/StatusFlags", res2.screen.dir)).unwrap();
            let sf2 = StatusFlags::parse(&sf2_raw).unwrap();
            assert!(!sf2.deps.iter().any(|d| d == "(1)22"));
        }
    }
}
