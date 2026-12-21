//! Offline binary decoder, serializer, and CRUD engine for Vijeo-Designer 6.3
//! Resource Libraries (`TextLibrary`, `ColorLibrary`, `ImageLibrary`, `FontLibrary`)
//! and `BitmapManager`.
//!
//! # Verified Binary Layouts (`HMIManagers.dll` + real Vijeo 6.3 corpus)
//!
//! ## 1. `<target>/Component M/ResourceManagerStorage/ResourceManagerStream`
//! Verified against `CResourceManager::Save` (`0x6314c470`), `CColorLibrary::Save`
//! (`0x6313e4a0`), `CTextLibrary::Save` (`0x6313e7a0`), `CImageLibrary::Save`
//! (`0x6313eb60`), `CFontLibrary::Save` (`0x6313b220`), and `CImageWidget::Save`
//! (`0x6313f5b0`) in `HMIManagers.dll`:
//!
//! ```text
//! u32 version (1 or 2)
//! u32 color_count  | color_count  × CColorLibrary
//! u32 text_count   | text_count   × CTextLibrary
//! u32 image_count  | image_count  × CImageLibrary
//! u32 font_count   | font_count   × CFontLibrary
//! [version >= 2: BSTR default_font_name (e.g. "DefaultFont", "FuentePredeterminada")]
//! u8 trailing_slack (1 byte from IStream::SetSize(cur_pos + 1))
//! ```
//!
//! - **`CColorLibrary`**: `u32 version (4 or 5) | BSTR name | u32 object_support | rows | states`
//! - **`CTextLibrary`**: `u32 version (4 or 5) | BSTR name | u32 object_support | u8 dynamic_type (2) | rows | states | [ver == 4: u32 blob_count | blob_count × (u32 len, bytes)]`
//! - **`CImageLibrary`**: `u32 version (4 or 5) | BSTR name | u32 object_support | u8 dynamic_type (2) | u32 use_transparent | u32 transparent_color | rows | states`
//! - **`CFontLibrary`**: `u32 version (1..=5) | BSTR name | u8 has_texts | (CLanguageDataList | u32 lang_id)`
//! - **`Row`**: `u32 row_id | u32 cell_count | cell_count × (u32 col_id, Widget)`
//! - **`CImageWidget` (`col 0x600`)**:
//!   - `flag == 0`: `BSTR file_path`, and if non-empty `u32 len | bytes[len]`
//!   - `flag != 0` (`1` on disk): `BSTR bitmap_key | u32 bitmap_id | u32 derived_count | derived_count × u32`
//!
//! ## 2. `<target>/Component M/BitmapManager/BitmapManagerData`
//! Verified against `CBitmapManager::Save` (`0x63086530`):
//!
//! ```text
//! u32 version (6)
//! u32 originals_count | originals_count × (
//!     BSTR key, BSTR original_path, u32 primary_id, BSTR id_list,
//!     u32 ref_count, u32 image_type (1=BMP, 4=EMF),
//!     header (40B BITMAPINFOHEADER if 1, or ENHMETAHEADER of nSize bytes if 4)
//! )
//! u32 next_id
//! u32 free_count | free_count × u32 free_ids (recycled deleted bitmap IDs)
//! u32 derived_count | derived_count × (u32 id, BSTR filename, u32 ref_count)
//! u8 trailing_slack (1 byte from IStream::SetSize(cur_pos + 1))
//! ```
//!
//! Each original bitmap's raw image data lives in `<component>/BitmapManager/<key>`.
//!
//! ## 3. `NameServer` Linkage
//! Verified against `HMIManagers.dll` and all 14 corpus targets: `CResourceManager`
//! does **not** register `TextLibrary`, `ColorLibrary`, `ImageLibrary`, or `FontLibrary`
//! names in `/Services/NameServer`. Libraries are keyed solely by their BSTR `name`
//! inside `ResourceManagerStream`. Designer checks collisions across the four library types.

mod editor;
pub use editor::check_resource_translations;
use editor::{check_text_input, Kind};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::PathBuf;

use cfb::CompoundFile;
use serde::{Deserialize, Serialize};
use vijeo_core::{VijeoError, VijeoResult};

use crate::langdb::{self, LangTable};
use crate::swx;
use crate::widgets::bin::{Reader, Writer};
use crate::widgets::hmi::{FontLibrary, LabelText, LanguageDataList};
use crate::widgets::image::decode_image_bytes_to_bmp;

use super::{find_target_stream, target_base, Cfb};

// ============================================================================
// Constants (verified from HMIManagers.dll static tables 0x633A2CE8..0x633A36C0)
// ============================================================================

/// Object-support bitmask (`v28`) for Selector widgets.
pub const OBJECT_SUPPORT_SELECTOR: u32 = 0x01;
/// Object-support bitmask (`v28`) for Meter widgets.
pub const OBJECT_SUPPORT_METER: u32 = 0x02;
/// Object-support bitmask (`v28`) for BarGraph widgets.
pub const OBJECT_SUPPORT_BAR_GRAPH: u32 = 0x04;
/// Object-support bitmask (`v28`) for List (`MessageDisplay` / `ImageDisplay`) widgets.
pub const OBJECT_SUPPORT_LIST: u32 = 0x08;
/// Object-support bitmask (`v28`) for Switch widgets.
pub const OBJECT_SUPPORT_SWITCH: u32 = 0x10;
/// Object-support bitmask (`v28`) for Lamp widgets.
pub const OBJECT_SUPPORT_LAMP: u32 = 0x20;
/// Object-support bitmask (`v28`) for DataDisplay widgets.
pub const OBJECT_SUPPORT_DATA_DISPLAY: u32 = 0x40;
/// Object-support bitmask (`v28`) for ColorAnimation.
pub const OBJECT_SUPPORT_COLOR_ANIMATION: u32 = 0x80;

/// Row ID (`eRM_ROW`) for Invalid / Default state.
pub const ROW_INVALID: u32 = 0;
/// Row ID (`eRM_ROW`) for Normal state (Meter / BarGraph / DataDisplay).
pub const ROW_NORMAL: u32 = 1;
/// Row ID (`eRM_ROW`) for indexed State rows (`states` list).
pub const ROW_STATE: u32 = 8;
/// Row ID (`eRM_ROW`) for OnUp state (Switch / Lamp).
pub const ROW_ON_UP: u32 = 9;
/// Row ID (`eRM_ROW`) for OffUp state (Switch / Lamp).
pub const ROW_OFF_UP: u32 = 10;
/// Row ID (`eRM_ROW`) for OnDown state (Switch).
pub const ROW_ON_DOWN: u32 = 11;
/// Row ID (`eRM_ROW`) for OffDown state (Switch).
pub const ROW_OFF_DOWN: u32 = 12;

/// Column ID (`eRM_COLUMN`): Text foreground color (`COLORREF`).
pub const COL_TEXT_COLOR: u32 = 0x100;
/// Column ID (`eRM_COLUMN`): 3D shadow/bevel color (`COLORREF`).
pub const COL_COLOR_3D: u32 = 0x101;
/// Column ID (`eRM_COLUMN`): Indicator color (`COLORREF`).
pub const COL_INDICATOR_COLOR: u32 = 0x102;
/// Column ID (`eRM_COLUMN`): Indicator background color (`COLORREF`).
pub const COL_IND_BACK_COLOR: u32 = 0x103;
/// Column ID (`eRM_COLUMN`): Frame/border color (`COLORREF`).
pub const COL_FRAME_COLOR: u32 = 0x104;
/// Column ID (`eRM_COLUMN`): Plate/background color for `MessageDisplay` (`COLORREF`).
pub const COL_PLATE_COLOR: u32 = 0x105;
/// Column ID (`eRM_COLUMN`): Scale color (`COLORREF`).
pub const COL_SCALE_COLOR: u32 = 0x106;
/// Column ID (`eRM_COLUMN`): Threshold color (`COLORREF`).
pub const COL_THRESHOLD_COLOR: u32 = 0x107;
/// Column ID (`eRM_COLUMN`): Foreground/fill color for Switch/Lamp/ColorAnimation (`COLORREF`).
pub const COL_FORE_COLOR: u32 = 0x108;
/// Column ID (`eRM_COLUMN`): Pattern background color for Switch/Lamp/ColorAnimation (`COLORREF`).
pub const COL_BACK_COLOR: u32 = 0x109;
/// Column ID (`eRM_COLUMN`): Blink mode (`u8`: 0=None, 1=Slow, 2=Fast).
pub const COL_BLINK: u32 = 0x200;
/// Column ID (`eRM_COLUMN`): Dynamic state index value (`BSTR`, e.g. `"0"`, `"1"`, `"512"`).
pub const COL_DYNAMIC: u32 = 0x300;
/// Column ID (`eRM_COLUMN`): Label (`CLabelWidget`: `LangManagerData` string ID or inline texts).
pub const COL_LABEL: u32 = 0x400;
/// Column ID (`eRM_COLUMN`): Font resource ID (`CFontIDWidget`).
pub const COL_FONT_ID: u32 = 0x500;
/// Column ID (`eRM_COLUMN`): Image reference (`CImageWidget`).
pub const COL_IMAGE: u32 = 0x600;
/// Column ID (`eRM_COLUMN`): Fill pattern (`u8`: 1=Solid).
pub const COL_PATTERN: u32 = 0x700;

/// Default transparent color initialized by `CImageLibrary::CImageLibrary` (`0x007B08FF`).
pub const DEFAULT_TRANSPARENT_COLOR: u32 = 0x007B_08FF;
/// Default frame color used by Vijeo `ColorLibrary` rows (`0x00707070`).
pub const DEFAULT_FRAME_COLOR: u32 = 0x0070_7070;
/// Dynamic type `Integer` (`eRMW_DYNAMIC_TYPE`) used by `CTextLibrary` and `CImageLibrary`.
pub const DYNAMIC_TYPE_INTEGER: u8 = 2;

const RESOURCE_MANAGER_STREAM_SUFFIX: &str = "/ResourceManagerStorage/ResourceManagerStream";
const BITMAP_MANAGER_DATA_SUFFIX: &str = "/BitmapManager/BitmapManagerData";
const IMAGE_TYPE_BMP: u32 = 1;
const IMAGE_TYPE_EMF: u32 = 4;
/// Synthetic original path stored in `BitmapManagerData` for 1x1 blank placeholder bitmaps
/// (required because Vijeo 6.3 `CImageLibrary::Validate` emits Error 2502 for any empty image cell).
const BLANK_PLACEHOLDER_PATH: &str = "_blank_1x1.bmp";

/// Builds a minimal valid 1x1 24-bit Windows BMP (58 bytes) filled with `color_ref` (`0x00BBGGRR`).
fn make_blank_bmp24(color_ref: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(58);
    // BITMAPFILEHEADER (14 bytes)
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&58u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&1i32.to_le_bytes()); // width = 1
    out.extend_from_slice(&1i32.to_le_bytes()); // height = 1
    out.extend_from_slice(&1u16.to_le_bytes()); // planes = 1
    out.extend_from_slice(&24u16.to_le_bytes()); // 24 bpp
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&4u32.to_le_bytes()); // image size = 4 (1 pixel BGR + 1 pad byte)
    out.extend_from_slice(&3780i32.to_le_bytes()); // 96 DPI X
    out.extend_from_slice(&3780i32.to_le_bytes()); // 96 DPI Y
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    // Single pixel in BGR order + 1-byte 4-byte row padding
    let r = (color_ref & 0xFF) as u8;
    let g = ((color_ref >> 8) & 0xFF) as u8;
    let b = ((color_ref >> 16) & 0xFF) as u8;
    out.extend_from_slice(&[b, g, r, 0]);
    out
}

// ============================================================================
// Raw lossless AST for ResourceManagerStream
// ============================================================================

/// BSTR preserving null (`u32 0`) vs empty (`u32 2 | 0x0000`) distinction for exact round-trip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawBstr {
    pub value: String,
    pub is_null: bool,
}

impl RawBstr {
    pub fn new(value: impl Into<String>) -> Self {
        Self { value: value.into(), is_null: false }
    }

    fn parse(r: &mut Reader) -> Result<Self, String> {
        let is_null = r.b.get(r.p..r.p + 4) == Some(&[0u8; 4][..]);
        let value = r.bstr()?;
        Ok(Self { value, is_null })
    }

    fn write(&self, w: &mut Writer) {
        if self.is_null && self.value.is_empty() {
            w.u32(0);
        } else {
            w.bstr(&self.value);
        }
    }
}

/// On-disk `CImageWidget` cell (`col 0x600`) inside `ResourceManagerStream`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawImageWidget {
    /// `flag == 0`: empty image or inline embedded file bytes.
    File {
        path: RawBstr,
        data: Option<Vec<u8>>,
    },
    /// `flag != 0` (`1` on disk): reference into `BitmapManager`.
    Managed {
        flag: u8,
        bitmap_key: RawBstr,
        bitmap_id: u32,
        derived_ids: Vec<u32>,
    },
}

/// Cell value (`CBaseWidget`) inside a `ResourceManagerStream` row.
#[derive(Debug, Clone, PartialEq)]
pub enum RawRmWidget {
    /// `0x1xx` `CColorWidget`: `COLORREF` (`0x00BBGGRR`).
    Color(u32),
    /// `0x2xx` `CBlinkWidget`: blink mode (`0 = None`).
    Blink(u8),
    /// `0x3xx` `CDynamicWidget`: state value string (e.g. `"0"`, `"1"`, `"512"`).
    Dynamic(RawBstr),
    /// `0x4xx` `CLabelWidget`: `LangManagerData` string ID or inline per-language texts.
    Label(LabelText),
    /// `0x5xx` `CFontIDWidget`: font resource name + optional embedded `CFontLibrary`.
    FontId {
        name: RawBstr,
        library: Option<FontLibrary>,
    },
    /// `0x6xx` `CImageWidget`: `BitmapManager` reference or file/empty image.
    Image(RawImageWidget),
    /// `0x7xx` `CPatternWidget`: fill pattern (`1 = Solid`).
    Pattern(u8),
}

/// Single row (`CResourceManager::SaveRow`) preserving exact column order.
#[derive(Debug, Clone, PartialEq)]
pub struct RawRmRow {
    pub row_id: u32,
    pub cells: Vec<(u32, RawRmWidget)>,
}

impl RawRmRow {
    fn parse(r: &mut Reader) -> Result<Self, String> {
        let row_id = r.u32()?;
        let at = r.p;
        let count = r.u32()?;
        if count > 64 {
            return Err(format!("ResourceManager row {row_id:#x} has implausible column count {count} at {at:#x}"));
        }
        let mut cells = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let col = r.u32()?;
            let widget = parse_rm_widget(col, r)?;
            cells.push((col, widget));
        }
        Ok(Self { row_id, cells })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.row_id);
        w.u32(self.cells.len() as u32);
        for (col, widget) in &self.cells {
            w.u32(*col);
            write_rm_widget(widget, w);
        }
    }

    fn get(&self, col: u32) -> Option<&RawRmWidget> {
        self.cells.iter().find(|(c, _)| *c == col).map(|(_, v)| v)
    }

    fn get_mut(&mut self, col: u32) -> Option<&mut RawRmWidget> {
        self.cells.iter_mut().find(|(c, _)| *c == col).map(|(_, v)| v)
    }

    fn set_or_push(&mut self, col: u32, val: RawRmWidget) {
        if let Some(existing) = self.get_mut(col) {
            *existing = val;
        } else {
            self.cells.push((col, val));
        }
    }

    fn color(&self, col: u32) -> Option<u32> {
        match self.get(col) {
            Some(RawRmWidget::Color(c)) => Some(*c),
            _ => None,
        }
    }
}

/// Raw `CColorLibrary` record inside `ResourceManagerStream`.
#[derive(Debug, Clone, PartialEq)]
pub struct RawColorLibrary {
    pub version: u32,
    pub name: RawBstr,
    pub object_support: u32,
    pub rows: Vec<RawRmRow>,
    pub states: Vec<RawRmRow>,
}

/// Raw `CTextLibrary` record inside `ResourceManagerStream`.
#[derive(Debug, Clone, PartialEq)]
pub struct RawTextLibrary {
    pub version: u32,
    pub name: RawBstr,
    pub object_support: u32,
    pub dynamic_type: u8,
    pub rows: Vec<RawRmRow>,
    pub states: Vec<RawRmRow>,
    /// Legacy embedded-variable snapshot blobs (`u32 count | count × (u32 len, bytes)`),
    /// present on wire only when `version == 4` (removed in Vijeo v5).
    pub legacy_v4_blobs: Vec<Vec<u8>>,
}

/// Best-effort decoded view of a legacy `CTextLibrary` v4 embedded blob.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedLegacyV4TextBlob {
    /// Embedded `CExpression` if the blob begins with a valid `CExpression` record.
    pub expr: Option<crate::widgets::expr::Expr>,
    /// UTF-16 string snippets extracted from any embedded `TagDatabase` scalar record (`4005 EF×4`).
    pub embedded_tag_strings: Vec<String>,
    /// Raw byte length of the blob.
    pub raw_len: usize,
}

impl RawTextLibrary {
    /// Decodes the contents of `legacy_v4_blobs` without altering lossless raw bytes.
    pub fn decode_legacy_v4_blobs(&self) -> Vec<DecodedLegacyV4TextBlob> {
        self.legacy_v4_blobs
            .iter()
            .map(|blob| {
                let mut r = Reader::new(blob);
                let expr = crate::widgets::expr::Expr::parse(&mut r).ok();
                let tail = if expr.is_some() { &blob[r.p..] } else { blob.as_slice() };
                let mut embedded_tag_strings = Vec::new();
                let mut i = 0;
                while i + 8 <= tail.len() {
                    let ty = u32::from_le_bytes([tail[i], tail[i + 1], tail[i + 2], tail[i + 3]]);
                    let chars = u32::from_le_bytes([tail[i + 4], tail[i + 5], tail[i + 6], tail[i + 7]]) as usize;
                    if (ty == 4 || ty == 0x17) && (1..=256).contains(&chars) && i + 8 + chars * 2 <= tail.len() {
                        let units: Vec<u16> = tail[i + 8..i + 8 + chars * 2]
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|c| u16::from_le_bytes(*c))
                            .collect();
                        if let Ok(s) = String::from_utf16(&units) {
                            let s = s.trim_end_matches('\0');
                            if !s.is_empty() && s.chars().all(|c| !c.is_control()) {
                                embedded_tag_strings.push(s.to_owned());
                                i += 8 + chars * 2;
                                continue;
                            }
                        }
                    }
                    i += 4;
                }
                DecodedLegacyV4TextBlob { expr, embedded_tag_strings, raw_len: blob.len() }
            })
            .collect()
    }
}

/// Raw `CImageLibrary` record inside `ResourceManagerStream`.
#[derive(Debug, Clone, PartialEq)]
pub struct RawImageLibrary {
    pub version: u32,
    pub name: RawBstr,
    pub object_support: u32,
    pub dynamic_type: u8,
    pub use_transparent: u32,
    pub transparent_color: u32,
    pub rows: Vec<RawRmRow>,
    pub states: Vec<RawRmRow>,
}

/// Complete lossless representation of `ResourceManagerStream`.
#[derive(Debug, Clone, PartialEq)]
pub struct RawResourceManager {
    pub version: u32,
    pub color_libraries: Vec<RawColorLibrary>,
    pub text_libraries: Vec<RawTextLibrary>,
    pub image_libraries: Vec<RawImageLibrary>,
    pub font_libraries: Vec<FontLibrary>,
    pub default_font: RawBstr,
    /// Trailing slack bytes (1 byte `0x00` from `IStream::SetSize(pos + 1)`).
    pub tail: Vec<u8>,
}

impl RawResourceManager {
    /// Creates a minimal valid Vijeo 6.3 `ResourceManagerStream` with `DefaultFont`.
    pub fn empty_default() -> Self {
        Self {
            version: 2,
            color_libraries: Vec::new(),
            text_libraries: Vec::new(),
            image_libraries: Vec::new(),
            font_libraries: vec![FontLibrary {
                version: 5,
                name: "DefaultFont".to_owned(),
                value: LabelText::StringId(1),
            }],
            default_font: RawBstr::new("DefaultFont"),
            tail: vec![0],
        }
    }
}

fn parse_rm_widget(col: u32, r: &mut Reader) -> Result<RawRmWidget, String> {
    let at = r.p;
    match col & 0xFF00 {
        0x100 => Ok(RawRmWidget::Color(r.u32()?)),
        0x200 => Ok(RawRmWidget::Blink(r.u8()?)),
        0x300 => Ok(RawRmWidget::Dynamic(RawBstr::parse(r)?)),
        0x400 => {
            if r.u8()? == 0 {
                Ok(RawRmWidget::Label(LabelText::StringId(r.u32()?)))
            } else {
                Ok(RawRmWidget::Label(LabelText::Texts(LanguageDataList::parse(r)?)))
            }
        }
        0x500 => {
            let name = RawBstr::parse(r)?;
            let library = if r.u8()? != 0 { Some(FontLibrary::parse(r)?) } else { None };
            Ok(RawRmWidget::FontId { name, library })
        }
        0x600 => {
            let flag = r.u8()?;
            if flag == 0 {
                let path = RawBstr::parse(r)?;
                let data = if path.value.is_empty() {
                    None
                } else {
                    let len = r.u32()? as usize;
                    Some(r.bytes(len)?.to_vec())
                };
                Ok(RawRmWidget::Image(RawImageWidget::File { path, data }))
            } else {
                let bitmap_key = RawBstr::parse(r)?;
                let bitmap_id = r.u32()?;
                let derived_count = r.u32()? as usize;
                if derived_count > 4096 {
                    return Err(format!("CImageWidget derived_count {derived_count} too large at {at:#x}"));
                }
                let mut derived_ids = Vec::with_capacity(derived_count);
                for _ in 0..derived_count {
                    derived_ids.push(r.u32()?);
                }
                Ok(RawRmWidget::Image(RawImageWidget::Managed {
                    flag,
                    bitmap_key,
                    bitmap_id,
                    derived_ids,
                }))
            }
        }
        0x700 => Ok(RawRmWidget::Pattern(r.u8()?)),
        _ => Err(format!("unknown ResourceManager column {col:#x} at {at:#x}")),
    }
}

fn write_rm_widget(widget: &RawRmWidget, w: &mut Writer) {
    match widget {
        RawRmWidget::Color(c) => w.u32(*c),
        RawRmWidget::Blink(b) | RawRmWidget::Pattern(b) => w.u8(*b),
        RawRmWidget::Dynamic(s) => s.write(w),
        RawRmWidget::Label(LabelText::StringId(id)) => {
            w.u8(0);
            w.u32(*id);
        }
        RawRmWidget::Label(LabelText::Texts(list)) => {
            w.u8(1);
            list.write(w);
        }
        RawRmWidget::FontId { name, library } => {
            name.write(w);
            w.u8(u8::from(library.is_some()));
            if let Some(lib) = library {
                lib.write(w);
            }
        }
        RawRmWidget::Image(RawImageWidget::File { path, data }) => {
            w.u8(0);
            path.write(w);
            if !path.value.is_empty() {
                if let Some(bytes) = data {
                    w.u32(bytes.len() as u32);
                    w.bytes(bytes);
                } else {
                    w.u32(0);
                }
            }
        }
        RawRmWidget::Image(RawImageWidget::Managed { flag, bitmap_key, bitmap_id, derived_ids }) => {
            w.u8(*flag);
            bitmap_key.write(w);
            w.u32(*bitmap_id);
            w.u32(derived_ids.len() as u32);
            for &id in derived_ids {
                w.u32(id);
            }
        }
    }
}

fn parse_rm_rows(r: &mut Reader) -> Result<Vec<RawRmRow>, String> {
    let at = r.p;
    let count = r.u32()?;
    if count > 4096 {
        return Err(format!("ResourceManager row count {count} out of bounds at {at:#x}"));
    }
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        out.push(RawRmRow::parse(r)?);
    }
    Ok(out)
}

fn write_rm_rows(rows: &[RawRmRow], w: &mut Writer) {
    w.u32(rows.len() as u32);
    for row in rows {
        row.write(w);
    }
}

/// Parses a raw `ResourceManagerStream` byte slice into a lossless [`RawResourceManager`].
pub fn parse_resource_manager(bytes: &[u8]) -> Result<RawResourceManager, String> {
    let mut r = Reader::new(bytes);
    let version = r.u32()?;
    if version != 1 && version != 2 {
        return Err(format!("ResourceManagerStream: unsupported version {version} (expected 1 or 2)"));
    }

    let color_count = r.u32()? as usize;
    if color_count > 16_384 {
        return Err(format!("ResourceManagerStream: implausible color library count {color_count}"));
    }
    let mut color_libraries = Vec::with_capacity(color_count);
    for _ in 0..color_count {
        let ver = r.u32()?;
        if ver != 4 && ver != 5 {
            return Err(format!("CColorLibrary: unsupported version {ver} at {:#x}", r.p - 4));
        }
        color_libraries.push(RawColorLibrary {
            version: ver,
            name: RawBstr::parse(&mut r)?,
            object_support: r.u32()?,
            rows: parse_rm_rows(&mut r)?,
            states: parse_rm_rows(&mut r)?,
        });
    }

    let text_count = r.u32()? as usize;
    if text_count > 16_384 {
        return Err(format!("ResourceManagerStream: implausible text library count {text_count}"));
    }
    let mut text_libraries = Vec::with_capacity(text_count);
    for _ in 0..text_count {
        let ver = r.u32()?;
        if ver != 4 && ver != 5 {
            return Err(format!("CTextLibrary: unsupported version {ver} at {:#x}", r.p - 4));
        }
        let name = RawBstr::parse(&mut r)?;
        let object_support = r.u32()?;
        let dynamic_type = r.u8()?;
        let rows = parse_rm_rows(&mut r)?;
        let states = parse_rm_rows(&mut r)?;
        let mut legacy_v4_blobs = Vec::new();
        if ver == 4 {
            let blob_count = r.u32()? as usize;
            if blob_count > 4096 {
                return Err(format!(
                    "CTextLibrary v4: implausible legacy_v4_blobs count {blob_count} at {:#x}",
                    r.p - 4
                ));
            }
            legacy_v4_blobs.reserve(blob_count);
            for _ in 0..blob_count {
                let len = r.u32()? as usize;
                legacy_v4_blobs.push(r.bytes(len)?.to_vec());
            }
        }
        text_libraries.push(RawTextLibrary {
            version: ver,
            name,
            object_support,
            dynamic_type,
            rows,
            states,
            legacy_v4_blobs,
        });
    }

    let image_count = r.u32()? as usize;
    if image_count > 16_384 {
        return Err(format!("ResourceManagerStream: implausible image library count {image_count}"));
    }
    let mut image_libraries = Vec::with_capacity(image_count);
    for _ in 0..image_count {
        let ver = r.u32()?;
        if ver != 4 && ver != 5 {
            return Err(format!("CImageLibrary: unsupported version {ver} at {:#x}", r.p - 4));
        }
        image_libraries.push(RawImageLibrary {
            version: ver,
            name: RawBstr::parse(&mut r)?,
            object_support: r.u32()?,
            dynamic_type: r.u8()?,
            use_transparent: r.u32()?,
            transparent_color: r.u32()?,
            rows: parse_rm_rows(&mut r)?,
            states: parse_rm_rows(&mut r)?,
        });
    }

    let font_count = r.u32()? as usize;
    if font_count > 16_384 {
        return Err(format!("ResourceManagerStream: implausible font library count {font_count}"));
    }
    let mut font_libraries = Vec::with_capacity(font_count);
    for _ in 0..font_count {
        font_libraries.push(FontLibrary::parse(&mut r)?);
    }

    let default_font = if version >= 2 {
        RawBstr::parse(&mut r)?
    } else {
        RawBstr { value: String::new(), is_null: true }
    };
    let tail = r.b[r.p..].to_vec();

    Ok(RawResourceManager {
        version,
        color_libraries,
        text_libraries,
        image_libraries,
        font_libraries,
        default_font,
        tail,
    })
}

/// Serializes a [`RawResourceManager`] back to `ResourceManagerStream` bytes losslessly.
pub fn serialize_resource_manager(rm: &RawResourceManager) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(rm.version);

    w.u32(rm.color_libraries.len() as u32);
    for lib in &rm.color_libraries {
        w.u32(lib.version);
        lib.name.write(&mut w);
        w.u32(lib.object_support);
        write_rm_rows(&lib.rows, &mut w);
        write_rm_rows(&lib.states, &mut w);
    }

    w.u32(rm.text_libraries.len() as u32);
    for lib in &rm.text_libraries {
        w.u32(lib.version);
        lib.name.write(&mut w);
        w.u32(lib.object_support);
        w.u8(lib.dynamic_type);
        write_rm_rows(&lib.rows, &mut w);
        write_rm_rows(&lib.states, &mut w);
        if lib.version == 4 {
            w.u32(lib.legacy_v4_blobs.len() as u32);
            for blob in &lib.legacy_v4_blobs {
                w.u32(blob.len() as u32);
                w.bytes(blob);
            }
        }
    }

    w.u32(rm.image_libraries.len() as u32);
    for lib in &rm.image_libraries {
        w.u32(lib.version);
        lib.name.write(&mut w);
        w.u32(lib.object_support);
        w.u8(lib.dynamic_type);
        w.u32(lib.use_transparent);
        w.u32(lib.transparent_color);
        write_rm_rows(&lib.rows, &mut w);
        write_rm_rows(&lib.states, &mut w);
    }

    w.u32(rm.font_libraries.len() as u32);
    for lib in &rm.font_libraries {
        lib.write(&mut w);
    }

    if rm.version >= 2 {
        rm.default_font.write(&mut w);
    }
    w.bytes(&rm.tail);
    w.o
}

// ============================================================================
// Raw lossless AST for BitmapManager/BitmapManagerData
// ============================================================================

/// Original imported bitmap entry in `BitmapManagerData`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawBitmapOriginal {
    pub key: RawBstr,
    pub original_path: RawBstr,
    pub primary_id: u32,
    /// Underscore-delimited list of all referencing IDs (e.g. `"_2_4_5_"`).
    pub id_list: RawBstr,
    pub ref_count: u32,
    /// `1` = BMP (40-byte `BITMAPINFOHEADER`), `4` = EMF (`ENHMETAHEADER`).
    pub image_type: u32,
    pub header: Vec<u8>,
}

impl RawBitmapOriginal {
    fn parsed_ids(&self) -> Vec<u32> {
        self.id_list
            .value
            .split('_')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<u32>().ok())
            .collect()
    }

    fn contains_id(&self, id: u32) -> bool {
        self.primary_id == id || self.parsed_ids().contains(&id)
    }

    fn add_ref_id(&mut self, id: u32) {
        let mut ids = self.parsed_ids();
        if !ids.contains(&id) {
            ids.push(id);
            self.id_list = RawBstr::new(format_id_list(&ids));
            self.ref_count = ids.len() as u32;
        }
    }

    fn remove_ref_id(&mut self, id: u32) {
        let mut ids = self.parsed_ids();
        let before = ids.len();
        ids.retain(|&x| x != id);
        if ids.len() != before {
            self.id_list = RawBstr::new(format_id_list(&ids));
            self.ref_count = ids.len() as u32;
        }
    }

    pub(crate) fn dimensions(&self) -> (Option<u32>, Option<u32>) {
        if self.image_type == IMAGE_TYPE_BMP && self.header.len() >= 12 {
            let w = i32::from_le_bytes(self.header[4..8].try_into().unwrap());
            let h = i32::from_le_bytes(self.header[8..12].try_into().unwrap());
            if w > 0 && h != 0 {
                return (Some(w as u32), Some(h.unsigned_abs()));
            }
        }
        (None, None)
    }
}

fn format_id_list(ids: &[u32]) -> String {
    if ids.is_empty() {
        return String::new();
    }
    let mut s = String::from("_");
    for id in ids {
        s.push_str(&id.to_string());
        s.push('_');
    }
    s
}

/// Derived/resized runtime bitmap entry in `BitmapManagerData`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawBitmapDerived {
    pub id: u32,
    pub filename: RawBstr,
    pub ref_count: u32,
}

/// Complete lossless representation of `BitmapManager/BitmapManagerData`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawBitmapManager {
    pub version: u32,
    pub originals: Vec<RawBitmapOriginal>,
    pub next_id: u32,
    /// Recycled/deleted bitmap IDs (`u32 count | count × u32`).
    pub free_ids: Vec<u32>,
    pub derived: Vec<RawBitmapDerived>,
    /// Trailing slack bytes (1 byte from `IStream::SetSize(pos + 1)`).
    pub tail: Vec<u8>,
}

impl RawBitmapManager {
    pub fn empty_default() -> Self {
        Self {
            version: 6,
            originals: Vec::new(),
            next_id: 1,
            free_ids: Vec::new(),
            derived: Vec::new(),
            tail: vec![0],
        }
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        id
    }

    fn generate_unique_key(&self, existing_streams: &HashSet<String>) -> String {
        let mut seq = self.next_id.max(1);
        loop {
            let candidate = format!("VIJEOMCP{seq:06}");
            let taken_in_table = self.originals.iter().any(|o| o.key.value.eq_ignore_ascii_case(&candidate));
            let taken_in_cfb = existing_streams.iter().any(|s| s.eq_ignore_ascii_case(&candidate));
            if !taken_in_table && !taken_in_cfb {
                return candidate;
            }
            seq = seq.saturating_add(1);
        }
    }
}

/// Parses a raw `BitmapManager/BitmapManagerData` byte slice losslessly.
pub fn parse_bitmap_manager(bytes: &[u8]) -> Result<RawBitmapManager, String> {
    let mut r = Reader::new(bytes);
    let version = r.u32()?;
    if version != 6 {
        return Err(format!("BitmapManagerData: unsupported version {version} (expected 6)"));
    }
    let orig_count = r.u32()? as usize;
    if orig_count > 65_536 {
        return Err(format!("BitmapManagerData: implausible originals count {orig_count}"));
    }
    let mut originals = Vec::with_capacity(orig_count);
    for _ in 0..orig_count {
        let key = RawBstr::parse(&mut r)?;
        let original_path = RawBstr::parse(&mut r)?;
        let primary_id = r.u32()?;
        let id_list = RawBstr::parse(&mut r)?;
        let ref_count = r.u32()?;
        let image_type = r.u32()?;
        let header = match image_type {
            IMAGE_TYPE_BMP => r.bytes(40)?.to_vec(),
            IMAGE_TYPE_EMF => {
                if r.left() < 8 {
                    return Err(format!("BitmapManagerData: truncated ENHMETAHEADER at {:#x}", r.p));
                }
                let n_size = u32::from_le_bytes(r.b[r.p + 4..r.p + 8].try_into().unwrap()) as usize;
                if !(88..=4096).contains(&n_size) {
                    return Err(format!("BitmapManagerData: invalid ENHMETAHEADER nSize {n_size} at {:#x}", r.p));
                }
                r.bytes(n_size)?.to_vec()
            }
            other => {
                return Err(format!("BitmapManagerData: unsupported image_type {other} at {:#x}", r.p - 4));
            }
        };
        originals.push(RawBitmapOriginal {
            key,
            original_path,
            primary_id,
            id_list,
            ref_count,
            image_type,
            header,
        });
    }

    let next_id = r.u32()?;
    let free_count = r.u32()? as usize;
    if free_count > 131_072 {
        return Err(format!("BitmapManagerData: implausible free_ids count {free_count}"));
    }
    let mut free_ids = Vec::with_capacity(free_count);
    for _ in 0..free_count {
        free_ids.push(r.u32()?);
    }
    let derived_count = r.u32()? as usize;
    if derived_count > 131_072 {
        return Err(format!("BitmapManagerData: implausible derived count {derived_count}"));
    }
    let mut derived = Vec::with_capacity(derived_count);
    for _ in 0..derived_count {
        derived.push(RawBitmapDerived {
            id: r.u32()?,
            filename: RawBstr::parse(&mut r)?,
            ref_count: r.u32()?,
        });
    }
    let tail = r.b[r.p..].to_vec();

    Ok(RawBitmapManager {
        version,
        originals,
        next_id,
        free_ids,
        derived,
        tail,
    })
}

/// Serializes a [`RawBitmapManager`] back to `BitmapManagerData` bytes losslessly.
pub fn serialize_bitmap_manager(bm: &RawBitmapManager) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(bm.version);
    w.u32(bm.originals.len() as u32);
    for o in &bm.originals {
        o.key.write(&mut w);
        o.original_path.write(&mut w);
        w.u32(o.primary_id);
        o.id_list.write(&mut w);
        w.u32(o.ref_count);
        w.u32(o.image_type);
        w.bytes(&o.header);
    }
    w.u32(bm.next_id);
    w.u32(bm.free_ids.len() as u32);
    for &id in &bm.free_ids {
        w.u32(id);
    }
    w.u32(bm.derived.len() as u32);
    for d in &bm.derived {
        w.u32(d.id);
        d.filename.write(&mut w);
        w.u32(d.ref_count);
    }
    w.bytes(&bm.tail);
    w.o
}

// ============================================================================
// Public Read / Summary Types
// ============================================================================

/// Summary of all resource libraries (`TextLibrary`, `ColorLibrary`, `ImageLibrary`, `FontLibrary`)
/// and managed bitmaps for a target.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceLibrarySummary {
    pub default_font: String,
    pub text_resources: Vec<TextResourceInfo>,
    pub color_resources: Vec<ColorResourceInfo>,
    pub image_resources: Vec<ImageResourceInfo>,
    pub font_resources: Vec<FontResourceInfo>,
    pub managed_bitmaps: Vec<ManagedBitmapInfo>,
}

/// Decoded `TextResource` (`CTextLibrary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextResourceInfo {
    pub name: String,
    pub object_support: u32,
    pub dynamic_type: u8,
    pub default_row: Option<TextResourceState>,
    pub named_rows: Vec<TextResourceState>,
    pub states: Vec<TextResourceState>,
}

/// Single state or fixed row inside a `TextResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextResourceState {
    pub index: usize,
    pub row_id: u32,
    pub value: Option<String>,
    pub label_id: Option<u32>,
    pub text: Option<String>,
    pub localized_texts: BTreeMap<String, String>,
    pub font: Option<String>,
}

/// Decoded `ColorResource` (`CColorLibrary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorResourceInfo {
    pub name: String,
    pub object_support: u32,
    pub default_row: Option<ColorResourceState>,
    pub named_rows: Vec<ColorResourceState>,
    pub states: Vec<ColorResourceState>,
}

/// Single state or fixed row inside a `ColorResource`.
/// All colors are Win32 `COLORREF` (`0x00BBGGRR`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorResourceState {
    pub index: usize,
    pub row_id: u32,
    /// Effective foreground color (`text_color` if present, otherwise `fore_color`).
    pub foreground_color: Option<u32>,
    /// Effective background color (`plate_color` if present, otherwise `back_color`).
    pub background_color: Option<u32>,
    pub text_color: Option<u32>,
    pub color_3d: Option<u32>,
    pub frame_color: Option<u32>,
    pub plate_color: Option<u32>,
    pub fore_color: Option<u32>,
    pub back_color: Option<u32>,
    pub blink: Option<u8>,
    pub pattern: Option<u8>,
}

/// Decoded `ImageResource` (`CImageLibrary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageResourceInfo {
    pub name: String,
    pub object_support: u32,
    pub dynamic_type: u8,
    pub use_transparent_color: bool,
    pub transparent_color: u32,
    pub default_row: Option<ImageResourceState>,
    pub named_rows: Vec<ImageResourceState>,
    pub states: Vec<ImageResourceState>,
}

/// Single state or fixed row inside an `ImageResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageResourceState {
    pub index: usize,
    pub row_id: u32,
    pub value: Option<String>,
    pub bitmap_key: Option<String>,
    pub bitmap_id: Option<u32>,
    pub derived_bitmap_ids: Vec<u32>,
    pub original_path: Option<String>,
    pub blink: Option<u8>,
}

/// Decoded `FontResource` (`CFontLibrary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontResourceInfo {
    pub name: String,
    pub lang_id: Option<u32>,
}

/// Summary of an original image registered in `BitmapManager`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedBitmapInfo {
    pub key: String,
    pub primary_id: u32,
    pub original_path: String,
    pub image_type: u32,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub ref_count: u32,
}

// ============================================================================
// Public CRUD Input / Edit Types
// ============================================================================

/// Input for a single state entry in a `TextResource`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextStateInput {
    /// Dynamic trigger value (e.g. `"0"`, `"1"`, `"512"`). Defaults to the state's 0-based index when `None`.
    #[serde(default)]
    pub value: Option<String>,
    /// Primary text (also used as fallback for languages omitted from `localized_texts`).
    pub text: String,
    /// Optional per-language overrides keyed by `LangManagerData` language name (e.g. `"Language1"`, `"Español"`).
    #[serde(default)]
    pub localized_texts: BTreeMap<String, String>,
    /// Optional font resource name (defaults to the resource/target default font when `None`).
    #[serde(default)]
    pub font: Option<String>,
}

/// State mutation operation for [`edit_text_resource`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum TextResourceStateOp {
    Add(TextStateInput),
    Set { index: usize, state: TextStateInput },
    SetDefault(TextStateInput),
    Remove { index: usize },
}

/// Edit specification for [`edit_text_resource`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextResourceEdit {
    #[serde(default)]
    pub new_name: Option<String>,
    #[serde(default)]
    pub state_ops: Vec<TextResourceStateOp>,
}

/// Input for a single state entry in a `ColorResource`.
/// Colors are Win32 `COLORREF` (`0x00BBGGRR`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorStateInput {
    /// Foreground / text color (`COL_TEXT_COLOR`, and `COL_FORE_COLOR` when present in the schema).
    pub foreground_color: u32,
    /// Background / plate color (`COL_PLATE_COLOR`, and `COL_BACK_COLOR` when present in the schema).
    pub background_color: u32,
    /// Optional frame/border color (`COL_FRAME_COLOR`; defaults to `0x00707070`).
    #[serde(default)]
    pub frame_color: Option<u32>,
    /// Optional 3D bevel color (`COL_COLOR_3D`; defaults to `0x00000000`).
    #[serde(default)]
    pub color_3d: Option<u32>,
    /// Optional blink speed (`0 = None`, `1 = Slow`, `2 = Fast`; defaults to `0`).
    #[serde(default)]
    pub blink: Option<u8>,
    /// Optional fill pattern (`1 = Solid`; used when `COL_PATTERN` is present in the library schema).
    #[serde(default)]
    pub pattern: Option<u8>,
}

/// State mutation operation for [`edit_color_resource`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ColorResourceStateOp {
    Add(ColorStateInput),
    Set { index: usize, state: ColorStateInput },
    SetDefault(ColorStateInput),
    Remove { index: usize },
}

/// Edit specification for [`edit_color_resource`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorResourceEdit {
    #[serde(default)]
    pub new_name: Option<String>,
    #[serde(default)]
    pub state_ops: Vec<ColorResourceStateOp>,
}

/// Source image for a state inside an `ImageResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImageSource {
    /// No image assigned to this state.
    Empty,
    /// Reference an existing bitmap registered in `BitmapManager` by its numeric ID (`primary_id` or listed ID).
    ExistingBitmapId(u32),
    /// Reference an existing bitmap registered in `BitmapManager` by its stream key.
    ExistingBitmapKey(String),
    /// Import a PNG, JPEG, or BMP file from disk into `BitmapManager`.
    ImportFile(PathBuf),
    /// Import raw PNG, JPEG, or BMP bytes into `BitmapManager` under `label`.
    ImportBytes { label: String, bytes: Vec<u8> },
}

/// Input for a single state entry in an `ImageResource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageStateInput {
    /// Dynamic trigger value (defaults to the state's 0-based index when `None`).
    #[serde(default)]
    pub value: Option<String>,
    /// Image source (empty, existing `BitmapManager` ID/key, or disk/memory import).
    pub image: ImageSource,
    /// Optional blink speed (`0 = None`, `1 = Slow`, `2 = Fast`; defaults to `0`).
    #[serde(default)]
    pub blink: Option<u8>,
}

/// State mutation operation for [`edit_image_resource`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ImageResourceStateOp {
    Add(ImageStateInput),
    Set { index: usize, state: ImageStateInput },
    SetDefault(ImageStateInput),
    Remove { index: usize },
}

/// Edit specification for [`edit_image_resource`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageResourceEdit {
    #[serde(default)]
    pub new_name: Option<String>,
    #[serde(default)]
    pub use_transparent_color: Option<bool>,
    #[serde(default)]
    pub transparent_color: Option<u32>,
    #[serde(default)]
    pub state_ops: Vec<ImageResourceStateOp>,
}

// ============================================================================
// Internal Conversion & CFB Helpers
// ============================================================================

fn validate_resource_name(name: &str) -> VijeoResult<String> {
    let trimmed = name.trim();
    crate::validator::editor::check_identifier(trimmed, false)
        .map_err(|e| VijeoError::invalid("name", format!("resource '{trimmed}': {e}")))?;
    Ok(trimmed.to_owned())
}

fn find_editor_component_dir(cfb: &Cfb, target_index: usize) -> VijeoResult<String> {
    if let Some(rm_path) = find_target_stream(cfb, target_index, RESOURCE_MANAGER_STREAM_SUFFIX)? {
        if let Some(comp) = rm_path.strip_suffix(RESOURCE_MANAGER_STREAM_SUFFIX) {
            return Ok(comp.to_owned());
        }
    }
    if let Some(lm_path) = langdb::stream_path(cfb, target_index) {
        if let Some(comp) = lm_path.strip_suffix("/LangManager/LangManagerData") {
            return Ok(comp.to_owned());
        }
    }
    let base = target_base(cfb, target_index)?;
    let Ok(entries) = cfb.read_storage(&base) else {
        return Err(VijeoError::Internal(format!("target storage '{base}' not found")));
    };
    let mut comps: Vec<(u32, String)> = entries
        .filter(|e| e.is_storage())
        .filter_map(|e| {
            let n: u32 = e.name().strip_prefix("Component ")?.trim().parse().ok()?;
            Some((n, format!("{base}/{}", e.name())))
        })
        .collect();
    comps.sort_by_key(|(n, _)| *n);
    comps
        .into_iter()
        .next()
        .map(|(_, p)| p)
        .ok_or_else(|| VijeoError::Internal(format!("no Component storage found under {base}")))
}

fn load_resource_manager(cfb: &mut Cfb, target_index: usize) -> VijeoResult<Option<(String, RawResourceManager)>> {
    let Some(path) = find_target_stream(cfb, target_index, RESOURCE_MANAGER_STREAM_SUFFIX)? else {
        return Ok(None);
    };
    let bytes = swx::stream(cfb, &path)
        .ok_or_else(|| VijeoError::Internal(format!("failed to read {path}")))?;
    let rm = parse_resource_manager(&bytes).map_err(VijeoError::Internal)?;
    Ok(Some((path, rm)))
}

fn load_or_create_resource_manager(cfb: &mut Cfb, target_index: usize) -> VijeoResult<(String, RawResourceManager)> {
    if let Some(loaded) = load_resource_manager(cfb, target_index)? {
        return Ok(loaded);
    }
    let comp = find_editor_component_dir(cfb, target_index)?;
    let storage = format!("{comp}/ResourceManagerStorage");
    cfb.create_storage_all(&storage)
        .map_err(|e| VijeoError::Internal(format!("failed to create storage {storage}: {e}")))?;
    Ok((format!("{storage}/ResourceManagerStream"), RawResourceManager::empty_default()))
}

fn load_bitmap_manager(cfb: &mut Cfb, target_index: usize) -> VijeoResult<Option<(String, String, RawBitmapManager)>> {
    let Some(path) = find_target_stream(cfb, target_index, BITMAP_MANAGER_DATA_SUFFIX)? else {
        return Ok(None);
    };
    let bm_dir = path
        .strip_suffix("/BitmapManagerData")
        .ok_or_else(|| VijeoError::Internal(format!("unexpected BitmapManagerData path {path}")))?
        .to_owned();
    let bytes = swx::stream(cfb, &path)
        .ok_or_else(|| VijeoError::Internal(format!("failed to read {path}")))?;
    let bm = parse_bitmap_manager(&bytes).map_err(VijeoError::Internal)?;
    Ok(Some((bm_dir, path, bm)))
}

fn load_or_create_bitmap_manager(cfb: &mut Cfb, target_index: usize) -> VijeoResult<(String, String, RawBitmapManager)> {
    if let Some(loaded) = load_bitmap_manager(cfb, target_index)? {
        return Ok(loaded);
    }
    let comp = find_editor_component_dir(cfb, target_index)?;
    let bm_dir = format!("{comp}/BitmapManager");
    cfb.create_storage_all(&bm_dir)
        .map_err(|e| VijeoError::Internal(format!("failed to create storage {bm_dir}: {e}")))?;
    Ok((bm_dir.clone(), format!("{bm_dir}/BitmapManagerData"), RawBitmapManager::empty_default()))
}

fn list_bm_stream_names(cfb: &Cfb, bm_dir: &str) -> HashSet<String> {
    let Ok(entries) = cfb.read_storage(bm_dir) else {
        return HashSet::new();
    };
    entries.filter(|e| e.is_stream()).map(|e| e.name().to_owned()).collect()
}

fn load_lang_table(cfb: &mut Cfb, target_index: usize) -> VijeoResult<Option<(String, LangTable)>> {
    match langdb::load(cfb, target_index) {
        Some((p, Ok(t))) => Ok(Some((p, t))),
        Some((_, Err(e))) => Err(VijeoError::Internal(format!("failed to parse LangManagerData: {e}"))),
        None => Ok(None),
    }
}

fn decode_text_row(index: usize, row: &RawRmRow, lang: Option<&LangTable>) -> TextResourceState {
    let value = match row.get(COL_DYNAMIC) {
        Some(RawRmWidget::Dynamic(s)) => Some(s.value.clone()),
        _ => None,
    };
    let font = match row.get(COL_FONT_ID) {
        Some(RawRmWidget::FontId { name, .. }) => Some(name.value.clone()),
        _ => None,
    };
    let mut label_id = None;
    let mut text = None;
    let mut localized_texts = BTreeMap::new();
    match row.get(COL_LABEL) {
        Some(RawRmWidget::Label(LabelText::StringId(id))) => {
            label_id = Some(*id);
            if let Some(lt) = lang {
                text = lt.text(*id).map(str::to_owned);
                for (li, lname) in lt.language_names().into_iter().enumerate() {
                    if let Some(t) = lt.text_for_language(li, *id) {
                        localized_texts.insert(lname.to_owned(), t.to_owned());
                    }
                }
            }
        }
        Some(RawRmWidget::Label(LabelText::Texts(list))) => {
            if let Some(first) = list.items.first() {
                text = Some(first.text.clone());
            }
            for item in &list.items {
                localized_texts.insert(item.language.clone(), item.text.clone());
            }
        }
        _ => {}
    }
    TextResourceState {
        index,
        row_id: row.row_id,
        value,
        label_id,
        text,
        localized_texts,
        font,
    }
}

fn decode_text_library(lib: &RawTextLibrary, lang: Option<&LangTable>) -> TextResourceInfo {
    let default_row = lib
        .rows
        .iter()
        .find(|r| r.row_id == ROW_INVALID)
        .map(|r| decode_text_row(0, r, lang));
    let named_rows = lib
        .rows
        .iter()
        .filter(|r| r.row_id != ROW_INVALID)
        .enumerate()
        .map(|(i, r)| decode_text_row(i, r, lang))
        .collect();
    let states = lib
        .states
        .iter()
        .enumerate()
        .map(|(i, r)| decode_text_row(i, r, lang))
        .collect();
    TextResourceInfo {
        name: lib.name.value.clone(),
        object_support: lib.object_support,
        dynamic_type: lib.dynamic_type,
        default_row,
        named_rows,
        states,
    }
}

fn decode_color_row(index: usize, row: &RawRmRow) -> ColorResourceState {
    let text_color = row.color(COL_TEXT_COLOR);
    let color_3d = row.color(COL_COLOR_3D);
    let frame_color = row.color(COL_FRAME_COLOR);
    let plate_color = row.color(COL_PLATE_COLOR);
    let fore_color = row.color(COL_FORE_COLOR);
    let back_color = row.color(COL_BACK_COLOR);
    let blink = match row.get(COL_BLINK) {
        Some(RawRmWidget::Blink(b)) => Some(*b),
        _ => None,
    };
    let pattern = match row.get(COL_PATTERN) {
        Some(RawRmWidget::Pattern(p)) => Some(*p),
        _ => None,
    };
    ColorResourceState {
        index,
        row_id: row.row_id,
        foreground_color: text_color.or(fore_color),
        background_color: plate_color.or(back_color),
        text_color,
        color_3d,
        frame_color,
        plate_color,
        fore_color,
        back_color,
        blink,
        pattern,
    }
}

fn decode_color_library(lib: &RawColorLibrary) -> ColorResourceInfo {
    let default_row = lib
        .rows
        .iter()
        .find(|r| r.row_id == ROW_INVALID)
        .map(|r| decode_color_row(0, r));
    let named_rows = lib
        .rows
        .iter()
        .filter(|r| r.row_id != ROW_INVALID)
        .enumerate()
        .map(|(i, r)| decode_color_row(i, r))
        .collect();
    let states = lib
        .states
        .iter()
        .enumerate()
        .map(|(i, r)| decode_color_row(i, r))
        .collect();
    ColorResourceInfo {
        name: lib.name.value.clone(),
        object_support: lib.object_support,
        default_row,
        named_rows,
        states,
    }
}

fn decode_image_row(
    index: usize,
    row: &RawRmRow,
    bm_paths: &HashMap<String, String>,
) -> ImageResourceState {
    let value = match row.get(COL_DYNAMIC) {
        Some(RawRmWidget::Dynamic(s)) => Some(s.value.clone()),
        _ => None,
    };
    let blink = match row.get(COL_BLINK) {
        Some(RawRmWidget::Blink(b)) => Some(*b),
        _ => None,
    };
    let (bitmap_key, bitmap_id, derived_bitmap_ids, original_path) = match row.get(COL_IMAGE) {
        Some(RawRmWidget::Image(RawImageWidget::Managed { bitmap_key, bitmap_id, derived_ids, .. })) => {
            let key = bitmap_key.value.clone();
            let orig = bm_paths.get(&key).cloned();
            (Some(key), Some(*bitmap_id), derived_ids.clone(), orig)
        }
        Some(RawRmWidget::Image(RawImageWidget::File { path, .. })) if !path.value.is_empty() => {
            (None, None, Vec::new(), Some(path.value.clone()))
        }
        _ => (None, None, Vec::new(), None),
    };
    ImageResourceState {
        index,
        row_id: row.row_id,
        value,
        bitmap_key,
        bitmap_id,
        derived_bitmap_ids,
        original_path,
        blink,
    }
}

fn decode_image_library(
    lib: &RawImageLibrary,
    bm_paths: &HashMap<String, String>,
) -> ImageResourceInfo {
    let default_row = lib
        .rows
        .iter()
        .find(|r| r.row_id == ROW_INVALID)
        .map(|r| decode_image_row(0, r, bm_paths));
    let named_rows = lib
        .rows
        .iter()
        .filter(|r| r.row_id != ROW_INVALID)
        .enumerate()
        .map(|(i, r)| decode_image_row(i, r, bm_paths))
        .collect();
    let states = lib
        .states
        .iter()
        .enumerate()
        .map(|(i, r)| decode_image_row(i, r, bm_paths))
        .collect();
    ImageResourceInfo {
        name: lib.name.value.clone(),
        object_support: lib.object_support,
        dynamic_type: lib.dynamic_type,
        use_transparent_color: lib.use_transparent != 0,
        transparent_color: lib.transparent_color,
        default_row,
        named_rows,
        states,
    }
}

fn build_bm_path_map(bm: Option<&RawBitmapManager>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some(bm) = bm {
        for orig in &bm.originals {
            map.insert(orig.key.value.clone(), orig.original_path.value.clone());
        }
    }
    map
}

// ============================================================================
// Public Read API
// ============================================================================

/// Lists all resource libraries (`TextResource`, `ColorResource`, `ImageResource`, `FontResource`)
/// and `BitmapManager` images for `target_index` in an opened `.SwxCF` compound file.
pub fn list_resources(cfb: &mut Cfb, target_index: usize) -> VijeoResult<ResourceLibrarySummary> {
    // Validate target index exists even when ResourceManagerStream is absent.
    let _ = target_base(cfb, target_index)?;

    let Some((_, rm)) = load_resource_manager(cfb, target_index)? else {
        return Ok(ResourceLibrarySummary::default());
    };
    let lang_loaded = load_lang_table(cfb, target_index)?;
    let lang_ref = lang_loaded.as_ref().map(|(_, t)| t);
    let bm_loaded = load_bitmap_manager(cfb, target_index)?;
    let bm_ref = bm_loaded.as_ref().map(|(_, _, b)| b);
    let bm_paths = build_bm_path_map(bm_ref);

    let text_resources = rm
        .text_libraries
        .iter()
        .map(|lib| decode_text_library(lib, lang_ref))
        .collect();
    let color_resources = rm.color_libraries.iter().map(decode_color_library).collect();
    let image_resources = rm
        .image_libraries
        .iter()
        .map(|lib| decode_image_library(lib, &bm_paths))
        .collect();
    let font_resources = rm
        .font_libraries
        .iter()
        .map(|f| FontResourceInfo {
            name: f.name.clone(),
            lang_id: match f.value {
                LabelText::StringId(id) => Some(id),
                LabelText::Texts(_) => None,
            },
        })
        .collect();
    let managed_bitmaps = bm_ref
        .map(|bm| {
            bm.originals
                .iter()
                .map(|o| {
                    let (width, height) = o.dimensions();
                    ManagedBitmapInfo {
                        key: o.key.value.clone(),
                        primary_id: o.primary_id,
                        original_path: o.original_path.value.clone(),
                        image_type: o.image_type,
                        width,
                        height,
                        ref_count: o.ref_count,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(ResourceLibrarySummary {
        default_font: rm.default_font.value,
        text_resources,
        color_resources,
        image_resources,
        font_resources,
        managed_bitmaps,
    })
}

/// Lists all resource libraries for `target_index` directly from raw `.vdz` ZIP bytes.
pub fn list_resources_vdz(vdz_bytes: &[u8], target_index: usize) -> VijeoResult<ResourceLibrarySummary> {
    let mut zip = zip::ZipArchive::new(Cursor::new(vdz_bytes))
        .map_err(|e| VijeoError::Internal(format!("not a valid .vdz archive: {e}")))?;
    let swx_name = zip
        .file_names()
        .find(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf"))
        .map(str::to_owned)
        .ok_or_else(|| VijeoError::Internal("the .vdz archive does not contain any .SwxCF file".into()))?;
    let mut swx_buf = Vec::new();
    zip.by_name(&swx_name)
        .and_then(|mut f| f.read_to_end(&mut swx_buf).map_err(Into::into))
        .map_err(|e| VijeoError::Internal(format!("failed to read {swx_name} from .vdz: {e}")))?;
    let mut cfb = CompoundFile::open(Cursor::new(swx_buf))
        .map_err(|e| VijeoError::Internal(format!("{swx_name} is not a valid OLE compound file: {e}")))?;
    list_resources(&mut cfb, target_index)
}

// ============================================================================
// TextResource CRUD
// ============================================================================

fn resolve_font_name(rm: &RawResourceManager, requested: Option<&str>, fallback: &str) -> VijeoResult<String> {
    let chosen = requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback);
    if let Some(existing) = rm.font_libraries.iter().find(|f| f.name.eq_ignore_ascii_case(chosen)) {
        return Ok(existing.name.clone());
    }
    if rm.font_libraries.is_empty() {
        return Ok(chosen.to_owned());
    }
    let available: Vec<&str> = rm.font_libraries.iter().map(|f| f.name.as_str()).collect();
    Err(VijeoError::invalid(
        "font",
        format!("font resource '{chosen}' does not exist (available: {})", available.join(", ")),
    ))
}

fn per_language_texts<'a>(lang: &LangTable, state: &'a TextStateInput) -> Vec<&'a str> {
    lang.language_names()
        .into_iter()
        .map(|lname| {
            state
                .localized_texts
                .get(lname)
                .or_else(|| {
                    state
                        .localized_texts
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(lname))
                        .map(|(_, v)| v)
                })
                .map(String::as_str)
                .unwrap_or(state.text.as_str())
        })
        .collect()
}

fn add_lang_text(lang: &mut LangTable, state: &TextStateInput) -> VijeoResult<u32> {
    let texts = per_language_texts(lang, state);
    lang.add_localized(&texts)
        .map_err(|e| VijeoError::Internal(format!("failed to add localized text in LangManagerData: {e}")))
}

fn update_lang_text(lang: &mut LangTable, id: u32, state: &TextStateInput) -> VijeoResult<()> {
    let texts = per_language_texts(lang, state);
    for (li, &txt) in texts.iter().enumerate() {
        if lang.text_for_language(li, id).is_some() {
            lang.set_for_language(li, id, txt)
                .map_err(|e| VijeoError::Internal(format!("failed to update text id {id} in language {li}: {e}")))?;
        }
    }
    Ok(())
}

fn make_text_row(row_id: u32, font_name: &str, label_id: u32, dynamic_val: Option<&str>) -> RawRmRow {
    let mut cells = vec![
        (
            COL_FONT_ID,
            RawRmWidget::FontId {
                name: RawBstr::new(font_name),
                library: None,
            },
        ),
        (COL_LABEL, RawRmWidget::Label(LabelText::StringId(label_id))),
    ];
    if let Some(val) = dynamic_val {
        cells.push((COL_DYNAMIC, RawRmWidget::Dynamic(RawBstr::new(val))));
    }
    RawRmRow { row_id, cells }
}

/// Creates a new `TextResource` (`CTextLibrary`, `object_support = OBJECT_SUPPORT_LIST`)
/// compatible with `NativeList` (`MessageDisplay`) widgets in Vijeo-Designer 6.3.
///
/// Allocates `LangManagerData` entries for the default row (`row 0`) and each state in `states`.
pub fn add_text_resource(
    cfb: &mut Cfb,
    target_index: usize,
    name: &str,
    states: &[TextStateInput],
    default_font: Option<&str>,
) -> VijeoResult<TextResourceInfo> {
    let clean_name = validate_resource_name(name)?;
    Kind::Text.check_count(OBJECT_SUPPORT_LIST, states.len()).map_err(|e| VijeoError::invalid("states", e))?;
    let (rm_path, mut rm) = load_or_create_resource_manager(cfb, target_index)?;

    rm.check_add(cfb, target_index, Kind::Text, &clean_name)?;

    let (lang_path, mut lang) = load_lang_table(cfb, target_index)?.ok_or_else(|| {
        VijeoError::Internal("cannot add text resource: target has no LangManagerData stream".into())
    })?;

    let base_font = resolve_font_name(&rm, default_font, &rm.default_font.value)?;

    // Validate all per-state fonts upfront before mutating LangTable.
    let db = editor::label_db(cfb, target_index, states.iter().any(editor::uses_variables))?;
    let mut resolved_fonts = Vec::with_capacity(states.len());
    for st in states {
        check_text_input(st, db.as_ref())?;
        resolved_fonts.push(resolve_font_name(&rm, st.font.as_deref(), &base_font)?);
    }

    let mut default_id = 0u32;
    let mut state_ids = Vec::with_capacity(states.len());
    lang.batch(|lt| {
        let default_input = TextStateInput {
            value: Some("0".to_owned()),
            text: String::new(),
            localized_texts: BTreeMap::new(),
            font: None,
        };
        let default_texts = per_language_texts(lt, &default_input);
        default_id = lt.add_localized(&default_texts)?;
        for st in states {
            let texts = per_language_texts(lt, st);
            state_ids.push(lt.add_localized(&texts)?);
        }
        Ok(())
    })
    .map_err(|e| VijeoError::Internal(format!("failed to allocate TextResource strings in LangManagerData: {e}")))?;

    let default_row = make_text_row(ROW_INVALID, &base_font, default_id, Some("0"));
    let state_rows: Vec<RawRmRow> = states
        .iter()
        .enumerate()
        .map(|(i, st)| {
            let dyn_val = st.value.clone().unwrap_or_else(|| i.to_string());
            make_text_row(ROW_STATE, &resolved_fonts[i], state_ids[i], Some(&dyn_val))
        })
        .collect();

    let new_lib = RawTextLibrary {
        version: 5,
        name: RawBstr::new(clean_name),
        object_support: OBJECT_SUPPORT_LIST,
        dynamic_type: DYNAMIC_TYPE_INTEGER,
        rows: vec![default_row],
        states: state_rows,
        legacy_v4_blobs: Vec::new(),
    };
    Kind::Text.check_states(new_lib.object_support, Some(new_lib.dynamic_type), &new_lib.states)?;
    let summary = decode_text_library(&new_lib, Some(&lang));
    rm.text_libraries.push(new_lib);

    swx::write_stream(cfb, &lang_path, &lang.b)?;
    swx::write_stream(cfb, &rm_path, &serialize_resource_manager(&rm))?;
    Ok(summary)
}

/// Edits an existing `TextResource` (rename, add/set/remove states, or update the default row).
pub fn edit_text_resource(
    cfb: &mut Cfb,
    target_index: usize,
    name: &str,
    edit: &TextResourceEdit,
) -> VijeoResult<TextResourceInfo> {
    let (rm_path, mut rm) = load_resource_manager(cfb, target_index)?.ok_or_else(|| {
        VijeoError::Internal(format!("target {target_index} has no ResourceManagerStream"))
    })?;

    let idx = rm
        .text_libraries
        .iter()
        .position(|t| t.name.value.eq_ignore_ascii_case(name.trim()))
        .ok_or_else(|| VijeoError::invalid("name", format!("text resource '{}' not found", name.trim())))?;

    if let Some(new_name) = &edit.new_name {
        let clean = validate_resource_name(new_name)?;
        rm.check_unique(&clean, Some((Kind::Text, idx)))?;
        rm.text_libraries[idx].name = RawBstr::new(clean);
    }

    let needs_lang = edit.state_ops.iter().any(|op| {
        matches!(
            op,
            TextResourceStateOp::Add(_) | TextResourceStateOp::Set { .. } | TextResourceStateOp::SetDefault(_)
        )
    });
    let mut lang_loaded = load_lang_table(cfb, target_index)?;
    if needs_lang && lang_loaded.is_none() {
        return Err(VijeoError::Internal(
            "cannot edit text resource states: target has no LangManagerData stream".into(),
        ));
    }
    let mut lang_dirty = false;

    let rm_default_font = rm.default_font.value.clone();
    let has_dynamic_col = rm.text_libraries[idx].object_support & OBJECT_SUPPORT_LIST != 0
        || rm.text_libraries[idx]
            .states
            .iter()
            .chain(rm.text_libraries[idx].rows.iter())
            .any(|r| r.get(COL_DYNAMIC).is_some());

    // Pre-validate all fonts referenced in state_ops.
    let uses_variables = edit.state_ops.iter().any(|op| match op {
        TextResourceStateOp::Add(st) | TextResourceStateOp::Set { state: st, .. } | TextResourceStateOp::SetDefault(st) => {
            editor::uses_variables(st)
        }
        TextResourceStateOp::Remove { .. } => false,
    });
    let db = editor::label_db(cfb, target_index, uses_variables)?;
    let mut op_fonts: Vec<Option<String>> = Vec::with_capacity(edit.state_ops.len());
    for op in &edit.state_ops {
        let f = match op {
            TextResourceStateOp::Add(st) | TextResourceStateOp::Set { state: st, .. } | TextResourceStateOp::SetDefault(st) => {
                Kind::Text.check_input(rm.text_libraries[idx].object_support, None, None, st.value.is_some())?;
                check_text_input(st, db.as_ref())?;
                match st.font.as_deref() {
                    Some(req) => Some(resolve_font_name(&rm, Some(req), &rm_default_font)?),
                    None => None,
                }
            }
            TextResourceStateOp::Remove { .. } => None,
        };
        op_fonts.push(f);
    }

    let lib = &mut rm.text_libraries[idx];
    for (op, resolved_font) in edit.state_ops.iter().zip(op_fonts) {
        match op {
            TextResourceStateOp::Add(st) => {
                let lt = &mut lang_loaded.as_mut().unwrap().1;
                let id = add_lang_text(lt, st)?;
                lang_dirty = true;
                let fallback_font = lib
                    .states
                    .last()
                    .or_else(|| lib.rows.first())
                    .and_then(|r| match r.get(COL_FONT_ID) {
                        Some(RawRmWidget::FontId { name, .. }) => Some(name.value.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| rm_default_font.clone());
                let font_name = resolved_font.unwrap_or(fallback_font);
                let dyn_val = if has_dynamic_col {
                    Some(st.value.clone().unwrap_or_else(|| lib.states.len().to_string()))
                } else {
                    None
                };
                lib.states.push(make_text_row(ROW_STATE, &font_name, id, dyn_val.as_deref()));
            }
            TextResourceStateOp::Set { index, state } => {
                let states_len = lib.states.len();
                let row = lib.states.get_mut(*index).ok_or_else(|| {
                    VijeoError::invalid(
                        "index",
                        format!("text resource state index {index} out of range (len={states_len})"),
                    )
                })?;
                let lt = &mut lang_loaded.as_mut().unwrap().1;
                match row.get(COL_LABEL) {
                    Some(RawRmWidget::Label(LabelText::StringId(existing_id))) if lt.has(*existing_id) => {
                        update_lang_text(lt, *existing_id, state)?;
                    }
                    _ => {
                        let new_id = add_lang_text(lt, state)?;
                        row.set_or_push(COL_LABEL, RawRmWidget::Label(LabelText::StringId(new_id)));
                    }
                }
                lang_dirty = true;
                if let Some(font_name) = resolved_font {
                    row.set_or_push(
                        COL_FONT_ID,
                        RawRmWidget::FontId {
                            name: RawBstr::new(font_name),
                            library: None,
                        },
                    );
                }
                if let Some(val) = &state.value {
                    row.set_or_push(COL_DYNAMIC, RawRmWidget::Dynamic(RawBstr::new(val.clone())));
                }
            }
            TextResourceStateOp::SetDefault(state) => {
                let lt = &mut lang_loaded.as_mut().unwrap().1;
                if let Some(row) = lib.rows.iter_mut().find(|r| r.row_id == ROW_INVALID) {
                    match row.get(COL_LABEL) {
                        Some(RawRmWidget::Label(LabelText::StringId(existing_id))) if lt.has(*existing_id) => {
                            update_lang_text(lt, *existing_id, state)?;
                        }
                        _ => {
                            let new_id = add_lang_text(lt, state)?;
                            row.set_or_push(COL_LABEL, RawRmWidget::Label(LabelText::StringId(new_id)));
                        }
                    }
                    if let Some(font_name) = resolved_font {
                        row.set_or_push(
                            COL_FONT_ID,
                            RawRmWidget::FontId {
                                name: RawBstr::new(font_name),
                                library: None,
                            },
                        );
                    }
                    if let Some(val) = &state.value {
                        row.set_or_push(COL_DYNAMIC, RawRmWidget::Dynamic(RawBstr::new(val.clone())));
                    }
                } else {
                    let id = add_lang_text(lt, state)?;
                    let font_name = resolved_font.unwrap_or_else(|| rm_default_font.clone());
                    let dyn_val = if has_dynamic_col {
                        Some(state.value.as_deref().unwrap_or("0"))
                    } else {
                        None
                    };
                    lib.rows.push(make_text_row(ROW_INVALID, &font_name, id, dyn_val));
                }
                lang_dirty = true;
            }
            TextResourceStateOp::Remove { index } => {
                if *index >= lib.states.len() {
                    return Err(VijeoError::invalid(
                        "index",
                        format!("text resource state index {index} out of range (len={})", lib.states.len()),
                    ));
                }
                lib.states.remove(*index);
            }
        }
    }

    Kind::Text.check_states(lib.object_support, Some(lib.dynamic_type), &lib.states)?;
    let summary = decode_text_library(&rm.text_libraries[idx], lang_loaded.as_ref().map(|(_, t)| t));
    if lang_dirty {
        if let Some((lang_path, lang)) = &lang_loaded {
            swx::write_stream(cfb, lang_path, &lang.b)?;
        }
    }
    swx::write_stream(cfb, &rm_path, &serialize_resource_manager(&rm))?;
    Ok(summary)
}

/// Deletes a `TextResource` by name. Returns `Ok(true)` if removed, `Ok(false)` if not found.
pub fn delete_text_resource(cfb: &mut Cfb, target_index: usize, name: &str) -> VijeoResult<bool> {
    let Some((rm_path, mut rm)) = load_resource_manager(cfb, target_index)? else {
        return Ok(false);
    };
    let Some(idx) = rm
        .text_libraries
        .iter()
        .position(|t| t.name.value.eq_ignore_ascii_case(name.trim()))
    else {
        return Ok(false);
    };
    rm.text_libraries.remove(idx);
    swx::write_stream(cfb, &rm_path, &serialize_resource_manager(&rm))?;
    Ok(true)
}

// ============================================================================
// ColorResource CRUD
// ============================================================================

fn make_list_color_row(row_id: u32, st: &ColorStateInput) -> RawRmRow {
    RawRmRow {
        row_id,
        cells: vec![
            (COL_BLINK, RawRmWidget::Blink(st.blink.unwrap_or(0))),
            (COL_TEXT_COLOR, RawRmWidget::Color(st.foreground_color)),
            (COL_COLOR_3D, RawRmWidget::Color(st.color_3d.unwrap_or(0))),
            (COL_FRAME_COLOR, RawRmWidget::Color(st.frame_color.unwrap_or(DEFAULT_FRAME_COLOR))),
            (COL_PLATE_COLOR, RawRmWidget::Color(st.background_color)),
        ],
    }
}

fn make_color_row_matching_schema(row_id: u32, template: Option<&RawRmRow>, st: &ColorStateInput) -> RawRmRow {
    let Some(tpl) = template else {
        return make_list_color_row(row_id, st);
    };
    let mut row = tpl.clone();
    row.row_id = row_id;
    apply_color_state_to_row(&mut row, st);
    row
}

fn apply_color_state_to_row(row: &mut RawRmRow, st: &ColorStateInput) {
    let has_text = row.get(COL_TEXT_COLOR).is_some();
    let has_plate = row.get(COL_PLATE_COLOR).is_some();
    let has_fore = row.get(COL_FORE_COLOR).is_some();
    let has_back = row.get(COL_BACK_COLOR).is_some();

    if has_text || !has_fore {
        row.set_or_push(COL_TEXT_COLOR, RawRmWidget::Color(st.foreground_color));
    }
    if has_fore {
        row.set_or_push(COL_FORE_COLOR, RawRmWidget::Color(st.foreground_color));
    }
    if has_plate || !has_back {
        row.set_or_push(COL_PLATE_COLOR, RawRmWidget::Color(st.background_color));
    }
    if has_back {
        row.set_or_push(COL_BACK_COLOR, RawRmWidget::Color(st.background_color));
    }
    if let Some(frame) = st.frame_color {
        row.set_or_push(COL_FRAME_COLOR, RawRmWidget::Color(frame));
    }
    if let Some(c3d) = st.color_3d {
        row.set_or_push(COL_COLOR_3D, RawRmWidget::Color(c3d));
    }
    if let Some(blink) = st.blink {
        row.set_or_push(COL_BLINK, RawRmWidget::Blink(blink));
    }
    if let Some(pat) = st.pattern {
        row.set_or_push(COL_PATTERN, RawRmWidget::Pattern(pat));
    }
}

/// Creates a new `ColorResource` (`CColorLibrary`, `object_support = OBJECT_SUPPORT_LIST`)
/// compatible with `NativeList` (`MessageDisplay`) widgets in Vijeo-Designer 6.3.
pub fn add_color_resource(
    cfb: &mut Cfb,
    target_index: usize,
    name: &str,
    states: &[ColorStateInput],
) -> VijeoResult<ColorResourceInfo> {
    let clean_name = validate_resource_name(name)?;
    Kind::Color.check_count(OBJECT_SUPPORT_LIST, states.len()).map_err(|e| VijeoError::invalid("states", e))?;
    let (rm_path, mut rm) = load_or_create_resource_manager(cfb, target_index)?;

    rm.check_add(cfb, target_index, Kind::Color, &clean_name)?;
    for st in states {
        Kind::Color.check_input(OBJECT_SUPPORT_LIST, st.blink, st.pattern, false)?;
    }

    let default_state = ColorStateInput {
        foreground_color: 0x0000_0000,
        background_color: 0x0000_00FF,
        frame_color: Some(DEFAULT_FRAME_COLOR),
        color_3d: Some(0x0000_0000),
        blink: Some(0),
        pattern: None,
    };
    let default_row = make_list_color_row(ROW_INVALID, &default_state);
    let state_rows: Vec<RawRmRow> = states
        .iter()
        .map(|st| make_list_color_row(ROW_STATE, st))
        .collect();

    let new_lib = RawColorLibrary {
        version: 5,
        name: RawBstr::new(clean_name),
        object_support: OBJECT_SUPPORT_LIST,
        rows: vec![default_row],
        states: state_rows,
    };
    let summary = decode_color_library(&new_lib);
    rm.color_libraries.push(new_lib);

    swx::write_stream(cfb, &rm_path, &serialize_resource_manager(&rm))?;
    Ok(summary)
}

/// Edits an existing `ColorResource` (rename, add/set/remove states, or update the default row).
pub fn edit_color_resource(
    cfb: &mut Cfb,
    target_index: usize,
    name: &str,
    edit: &ColorResourceEdit,
) -> VijeoResult<ColorResourceInfo> {
    let (rm_path, mut rm) = load_resource_manager(cfb, target_index)?.ok_or_else(|| {
        VijeoError::Internal(format!("target {target_index} has no ResourceManagerStream"))
    })?;

    let idx = rm
        .color_libraries
        .iter()
        .position(|c| c.name.value.eq_ignore_ascii_case(name.trim()))
        .ok_or_else(|| VijeoError::invalid("name", format!("color resource '{}' not found", name.trim())))?;

    if let Some(new_name) = &edit.new_name {
        let clean = validate_resource_name(new_name)?;
        rm.check_unique(&clean, Some((Kind::Color, idx)))?;
        rm.color_libraries[idx].name = RawBstr::new(clean);
    }

    let lib = &mut rm.color_libraries[idx];
    for op in &edit.state_ops {
        match op {
            ColorResourceStateOp::Add(st) | ColorResourceStateOp::Set { state: st, .. } | ColorResourceStateOp::SetDefault(st) => {
                Kind::Color.check_input(lib.object_support, st.blink, st.pattern, false)?;
            }
            ColorResourceStateOp::Remove { .. } => {}
        }
        match op {
            ColorResourceStateOp::Add(st) => {
                let template = lib.states.last().or_else(|| lib.rows.first()).cloned();
                lib.states.push(make_color_row_matching_schema(ROW_STATE, template.as_ref(), st));
            }
            ColorResourceStateOp::Set { index, state } => {
                let states_len = lib.states.len();
                let row = lib.states.get_mut(*index).ok_or_else(|| {
                    VijeoError::invalid(
                        "index",
                        format!("color resource state index {index} out of range (len={states_len})"),
                    )
                })?;
                apply_color_state_to_row(row, state);
            }
            ColorResourceStateOp::SetDefault(state) => {
                if let Some(row) = lib.rows.iter_mut().find(|r| r.row_id == ROW_INVALID) {
                    apply_color_state_to_row(row, state);
                } else {
                    let template = lib.states.first().cloned();
                    lib.rows.push(make_color_row_matching_schema(ROW_INVALID, template.as_ref(), state));
                }
            }
            ColorResourceStateOp::Remove { index } => {
                if *index >= lib.states.len() {
                    return Err(VijeoError::invalid(
                        "index",
                        format!("color resource state index {index} out of range (len={})", lib.states.len()),
                    ));
                }
                lib.states.remove(*index);
            }
        }
    }

    Kind::Color.check_states(lib.object_support, None, &lib.states)?;
    let summary = decode_color_library(&rm.color_libraries[idx]);
    swx::write_stream(cfb, &rm_path, &serialize_resource_manager(&rm))?;
    Ok(summary)
}

/// Deletes a `ColorResource` by name. Returns `Ok(true)` if removed, `Ok(false)` if not found.
pub fn delete_color_resource(cfb: &mut Cfb, target_index: usize, name: &str) -> VijeoResult<bool> {
    let Some((rm_path, mut rm)) = load_resource_manager(cfb, target_index)? else {
        return Ok(false);
    };
    let Some(idx) = rm
        .color_libraries
        .iter()
        .position(|c| c.name.value.eq_ignore_ascii_case(name.trim()))
    else {
        return Ok(false);
    };
    rm.color_libraries.remove(idx);
    swx::write_stream(cfb, &rm_path, &serialize_resource_manager(&rm))?;
    Ok(true)
}

// ============================================================================
// ImageResource CRUD
// ============================================================================

struct BitmapTx {
    bm_dir: String,
    bm_data_path: String,
    bm: RawBitmapManager,
    existing_streams: HashSet<String>,
    pending_streams: Vec<(String, Vec<u8>)>,
    dirty: bool,
}

impl BitmapTx {
    fn open_or_create(cfb: &mut Cfb, target_index: usize) -> VijeoResult<Self> {
        let (bm_dir, bm_data_path, bm) = load_or_create_bitmap_manager(cfb, target_index)?;
        let existing_streams = list_bm_stream_names(cfb, &bm_dir);
        Ok(Self {
            bm_dir,
            bm_data_path,
            bm,
            existing_streams,
            pending_streams: Vec::new(),
            dirty: false,
        })
    }

    fn resolve_source(&mut self, src: &ImageSource, blank_color: u32) -> VijeoResult<RawImageWidget> {
        match src {
            ImageSource::Empty => self.resolve_blank_placeholder(blank_color),
            ImageSource::ExistingBitmapId(id) => {
                let pos = self
                    .bm
                    .originals
                    .iter()
                    .position(|o| o.contains_id(*id))
                    .ok_or_else(|| {
                        VijeoError::invalid(
                            "image",
                            format!("BitmapManager image ID {id} not found in target"),
                        )
                    })?;
                let ref_id = self.bm.alloc_id();
                let orig = &mut self.bm.originals[pos];
                orig.add_ref_id(ref_id);
                let key = orig.key.value.clone();
                self.dirty = true;
                Ok(RawImageWidget::Managed {
                    flag: 1,
                    bitmap_key: RawBstr::new(key),
                    bitmap_id: ref_id,
                    derived_ids: Vec::new(),
                })
            }
            ImageSource::ExistingBitmapKey(key) => self.add_ref_by_key(key),
            ImageSource::ImportFile(path) => {
                let raw = std::fs::read(path)
                    .map_err(|e| VijeoError::io(path, format!("failed to read image file: {e}")))?;
                let label = path.display().to_string();
                self.import_bytes(&label, &raw)
            }
            ImageSource::ImportBytes { label, bytes } => self.import_bytes(label, bytes),
        }
    }

    fn add_ref_by_key(&mut self, key: &str) -> VijeoResult<RawImageWidget> {
        let clean_key = key.trim();
        let pos = self
            .bm
            .originals
            .iter()
            .position(|o| o.key.value.eq_ignore_ascii_case(clean_key))
            .ok_or_else(|| {
                VijeoError::invalid(
                    "image",
                    format!("BitmapManager key '{clean_key}' not found in target"),
                )
            })?;
        let ref_id = self.bm.alloc_id();
        let orig = &mut self.bm.originals[pos];
        orig.add_ref_id(ref_id);
        let real_key = orig.key.value.clone();
        self.dirty = true;
        Ok(RawImageWidget::Managed {
            flag: 1,
            bitmap_key: RawBstr::new(real_key),
            bitmap_id: ref_id,
            derived_ids: Vec::new(),
        })
    }

    /// Returns a managed 1x1 blank BMP placeholder in `BitmapManager` (reusing an existing
    /// `_blank_1x1.bmp` original when already present) so Vijeo 6.3 `CImageLibrary::Validate`
    /// never fails with Error 2502 ("Image file must be a valid file format").
    fn resolve_blank_placeholder(&mut self, blank_color: u32) -> VijeoResult<RawImageWidget> {
        if let Some(pos) = self
            .bm
            .originals
            .iter()
            .position(|o| o.original_path.value == BLANK_PLACEHOLDER_PATH)
        {
            let ref_id = self.bm.alloc_id();
            let orig = &mut self.bm.originals[pos];
            orig.add_ref_id(ref_id);
            let key = orig.key.value.clone();
            self.dirty = true;
            return Ok(RawImageWidget::Managed {
                flag: 1,
                bitmap_key: RawBstr::new(key),
                bitmap_id: ref_id,
                derived_ids: Vec::new(),
            });
        }
        let bmp = make_blank_bmp24(blank_color);
        self.import_bytes(BLANK_PLACEHOLDER_PATH, &bmp)
    }

    fn import_bytes(&mut self, label: &str, raw_bytes: &[u8]) -> VijeoResult<RawImageWidget> {
        let (_, _, bmp_bytes) = decode_image_bytes_to_bmp(raw_bytes, label)
            .map_err(|e| VijeoError::invalid("image", e))?;
        if bmp_bytes.len() < 54 {
            return Err(VijeoError::Internal(format!(
                "decoded BMP for '{label}' is shorter than 54 bytes"
            )));
        }
        let header = bmp_bytes[14..54].to_vec();
        let key = self.bm.generate_unique_key(&self.existing_streams);
        let primary_id = self.bm.alloc_id();

        self.existing_streams.insert(key.clone());
        self.pending_streams.push((format!("{}/{key}", self.bm_dir), bmp_bytes));
        self.bm.originals.push(RawBitmapOriginal {
            key: RawBstr::new(key.clone()),
            original_path: RawBstr::new(label),
            primary_id,
            id_list: RawBstr::new(format!("_{primary_id}_")),
            ref_count: 1,
            image_type: IMAGE_TYPE_BMP,
            header,
        });
        self.dirty = true;

        Ok(RawImageWidget::Managed {
            flag: 1,
            bitmap_key: RawBstr::new(key),
            bitmap_id: primary_id,
            derived_ids: Vec::new(),
        })
    }

    fn release_widget_ref(&mut self, widget: &RawRmWidget) {
        if let RawRmWidget::Image(RawImageWidget::Managed { bitmap_key, bitmap_id, derived_ids, .. }) = widget {
            if let Some(orig) = self
                .bm
                .originals
                .iter_mut()
                .find(|o| o.key.value.eq_ignore_ascii_case(&bitmap_key.value))
            {
                orig.remove_ref_id(*bitmap_id);
                for &did in derived_ids {
                    orig.remove_ref_id(did);
                }
                self.dirty = true;
            }
        }
    }

    fn commit(self, cfb: &mut Cfb) -> VijeoResult<()> {
        if !self.dirty {
            return Ok(());
        }
        for (spath, bytes) in &self.pending_streams {
            swx::write_stream(cfb, spath, bytes)?;
        }
        swx::write_stream(cfb, &self.bm_data_path, &serialize_bitmap_manager(&self.bm))?;
        Ok(())
    }
}

fn make_list_image_row(
    row_id: u32,
    value: Option<&str>,
    image: RawImageWidget,
    blink: u8,
    include_list_cols: bool,
) -> RawRmRow {
    let mut cells = Vec::with_capacity(if include_list_cols { 3 } else { 1 });
    if include_list_cols {
        cells.push((COL_DYNAMIC, RawRmWidget::Dynamic(RawBstr::new(value.unwrap_or("0")))));
    }
    cells.push((COL_IMAGE, RawRmWidget::Image(image)));
    if include_list_cols {
        cells.push((COL_BLINK, RawRmWidget::Blink(blink)));
    }
    RawRmRow { row_id, cells }
}

/// Creates a new `ImageResource` (`CImageLibrary`, `object_support = OBJECT_SUPPORT_LIST`)
/// compatible with `NativeList` (`ImageDisplay`) widgets in Vijeo-Designer 6.3.
///
/// Each state can reference an existing `BitmapManager` ID/key or import a PNG/JPEG/BMP
/// image from disk or memory into `BitmapManager`.
pub fn add_image_resource(
    cfb: &mut Cfb,
    target_index: usize,
    name: &str,
    states: &[ImageStateInput],
    transparent_color: Option<u32>,
) -> VijeoResult<ImageResourceInfo> {
    let clean_name = validate_resource_name(name)?;
    Kind::Image.check_count(OBJECT_SUPPORT_LIST, states.len()).map_err(|e| VijeoError::invalid("states", e))?;
    let (rm_path, mut rm) = load_or_create_resource_manager(cfb, target_index)?;

    rm.check_add(cfb, target_index, Kind::Image, &clean_name)?;
    for st in states {
        Kind::Image.check_input(OBJECT_SUPPORT_LIST, st.blink, None, st.value.is_some())?;
    }

    let eff_transparent = transparent_color.unwrap_or(DEFAULT_TRANSPARENT_COLOR);
    let mut bm_tx = BitmapTx::open_or_create(cfb, target_index)?;

    let mut state_rows = Vec::with_capacity(states.len());
    let mut first_managed_key: Option<String> = None;
    for (i, st) in states.iter().enumerate() {
        let img_widget = bm_tx.resolve_source(&st.image, eff_transparent)?;
        if first_managed_key.is_none() && !matches!(st.image, ImageSource::Empty) {
            if let RawImageWidget::Managed { ref bitmap_key, .. } = img_widget {
                first_managed_key = Some(bitmap_key.value.clone());
            }
        }
        let dyn_val = st.value.clone().unwrap_or_else(|| i.to_string());
        state_rows.push(make_list_image_row(
            ROW_STATE,
            Some(&dyn_val),
            img_widget,
            st.blink.unwrap_or(0),
            true,
        ));
    }

    // Vijeo 6.3 `CImageLibrary::Validate` checks every row including `ROW_INVALID` and emits
    // Error 2502 if its `CImageWidget` resolves to an empty path. Reuse the first state's managed
    // bitmap (matching `LifeBitFromPLC` in Schneider examples) or a 1x1 blank placeholder BMP.
    let default_img = match &first_managed_key {
        Some(key) => bm_tx.add_ref_by_key(key)?,
        None => bm_tx.resolve_blank_placeholder(eff_transparent)?,
    };
    let default_row = make_list_image_row(ROW_INVALID, Some("0"), default_img, 0, true);

    let new_lib = RawImageLibrary {
        version: 5,
        name: RawBstr::new(clean_name),
        object_support: OBJECT_SUPPORT_LIST,
        dynamic_type: DYNAMIC_TYPE_INTEGER,
        use_transparent: u32::from(transparent_color.is_some()),
        transparent_color: eff_transparent,
        rows: vec![default_row],
        states: state_rows,
    };

    let bm_paths = build_bm_path_map(Some(&bm_tx.bm));
    Kind::Image.check_states(new_lib.object_support, Some(new_lib.dynamic_type), &new_lib.states)?;
    let summary = decode_image_library(&new_lib, &bm_paths);
    rm.image_libraries.push(new_lib);

    bm_tx.commit(cfb)?;
    swx::write_stream(cfb, &rm_path, &serialize_resource_manager(&rm))?;
    Ok(summary)
}

/// Edits an existing `ImageResource` (rename, transparent color settings, or add/set/remove states).
pub fn edit_image_resource(
    cfb: &mut Cfb,
    target_index: usize,
    name: &str,
    edit: &ImageResourceEdit,
) -> VijeoResult<ImageResourceInfo> {
    let (rm_path, mut rm) = load_resource_manager(cfb, target_index)?.ok_or_else(|| {
        VijeoError::Internal(format!("target {target_index} has no ResourceManagerStream"))
    })?;

    let idx = rm
        .image_libraries
        .iter()
        .position(|im| im.name.value.eq_ignore_ascii_case(name.trim()))
        .ok_or_else(|| VijeoError::invalid("name", format!("image resource '{}' not found", name.trim())))?;

    if let Some(new_name) = &edit.new_name {
        let clean = validate_resource_name(new_name)?;
        rm.check_unique(&clean, Some((Kind::Image, idx)))?;
        rm.image_libraries[idx].name = RawBstr::new(clean);
    }

    if let Some(use_trans) = edit.use_transparent_color {
        rm.image_libraries[idx].use_transparent = u32::from(use_trans);
    }
    if let Some(tc) = edit.transparent_color {
        rm.image_libraries[idx].transparent_color = tc;
    }

    for op in &edit.state_ops {
        match op {
            ImageResourceStateOp::Add(st) | ImageResourceStateOp::Set { state: st, .. } | ImageResourceStateOp::SetDefault(st) => {
                Kind::Image.check_input(rm.image_libraries[idx].object_support, st.blink, None, st.value.is_some())?;
            }
            ImageResourceStateOp::Remove { .. } => {}
        }
    }
    let needs_bm = edit.state_ops.iter().any(|op| {
        matches!(
            op,
            ImageResourceStateOp::Add(_)
                | ImageResourceStateOp::Set { .. }
                | ImageResourceStateOp::SetDefault(_)
        )
    });
    let mut bm_tx = if needs_bm {
        Some(BitmapTx::open_or_create(cfb, target_index)?)
    } else if let Some((bm_dir, bm_data_path, bm)) = load_bitmap_manager(cfb, target_index)? {
        let existing_streams = list_bm_stream_names(cfb, &bm_dir);
        Some(BitmapTx {
            bm_dir,
            bm_data_path,
            bm,
            existing_streams,
            pending_streams: Vec::new(),
            dirty: false,
        })
    } else {
        None
    };

    let lib = &mut rm.image_libraries[idx];
    let blank_color = lib.transparent_color;
    let include_list_cols = lib.object_support & OBJECT_SUPPORT_LIST != 0
        || lib
            .states
            .iter()
            .chain(lib.rows.iter())
            .any(|r| r.get(COL_DYNAMIC).is_some());

    for op in &edit.state_ops {
        match op {
            ImageResourceStateOp::Add(st) => {
                let img = bm_tx
                    .as_mut()
                    .expect("BitmapTx opened for Add")
                    .resolve_source(&st.image, blank_color)?;
                let dyn_val = st.value.clone().unwrap_or_else(|| lib.states.len().to_string());
                lib.states.push(make_list_image_row(
                    ROW_STATE,
                    Some(&dyn_val),
                    img,
                    st.blink.unwrap_or(0),
                    include_list_cols,
                ));
            }
            ImageResourceStateOp::Set { index, state } => {
                let states_len = lib.states.len();
                let row = lib.states.get_mut(*index).ok_or_else(|| {
                    VijeoError::invalid(
                        "index",
                        format!("image resource state index {index} out of range (len={states_len})"),
                    )
                })?;
                let tx = bm_tx.as_mut().expect("BitmapTx opened for Set");
                if let Some(old_img) = row.get(COL_IMAGE) {
                    tx.release_widget_ref(old_img);
                }
                let new_img = tx.resolve_source(&state.image, blank_color)?;
                row.set_or_push(COL_IMAGE, RawRmWidget::Image(new_img));
                if let Some(val) = &state.value {
                    row.set_or_push(COL_DYNAMIC, RawRmWidget::Dynamic(RawBstr::new(val.clone())));
                }
                if let Some(blink) = state.blink {
                    row.set_or_push(COL_BLINK, RawRmWidget::Blink(blink));
                }
            }
            ImageResourceStateOp::SetDefault(state) => {
                let tx = bm_tx.as_mut().expect("BitmapTx opened for SetDefault");
                if let Some(row) = lib.rows.iter_mut().find(|r| r.row_id == ROW_INVALID) {
                    if let Some(old_img) = row.get(COL_IMAGE) {
                        tx.release_widget_ref(old_img);
                    }
                    let new_img = tx.resolve_source(&state.image, blank_color)?;
                    row.set_or_push(COL_IMAGE, RawRmWidget::Image(new_img));
                    if let Some(val) = &state.value {
                        row.set_or_push(COL_DYNAMIC, RawRmWidget::Dynamic(RawBstr::new(val.clone())));
                    }
                    if let Some(blink) = state.blink {
                        row.set_or_push(COL_BLINK, RawRmWidget::Blink(blink));
                    }
                } else {
                    let new_img = tx.resolve_source(&state.image, blank_color)?;
                    lib.rows.push(make_list_image_row(
                        ROW_INVALID,
                        Some(state.value.as_deref().unwrap_or("0")),
                        new_img,
                        state.blink.unwrap_or(0),
                        include_list_cols,
                    ));
                }
            }
            ImageResourceStateOp::Remove { index } => {
                if *index >= lib.states.len() {
                    return Err(VijeoError::invalid(
                        "index",
                        format!("image resource state index {index} out of range (len={})", lib.states.len()),
                    ));
                }
                let removed = lib.states.remove(*index);
                if let (Some(tx), Some(old_img)) = (&mut bm_tx, removed.get(COL_IMAGE)) {
                    tx.release_widget_ref(old_img);
                }
            }
        }
    }

    let bm_paths = build_bm_path_map(bm_tx.as_ref().map(|tx| &tx.bm));
    Kind::Image.check_states(lib.object_support, Some(lib.dynamic_type), &lib.states)?;
    let summary = decode_image_library(&rm.image_libraries[idx], &bm_paths);

    if let Some(tx) = bm_tx {
        tx.commit(cfb)?;
    }
    swx::write_stream(cfb, &rm_path, &serialize_resource_manager(&rm))?;
    Ok(summary)
}

/// Deletes an `ImageResource` by name (updating `BitmapManagerData` reference counts if present).
/// Returns `Ok(true)` if removed, `Ok(false)` if not found.
pub fn delete_image_resource(cfb: &mut Cfb, target_index: usize, name: &str) -> VijeoResult<bool> {
    let Some((rm_path, mut rm)) = load_resource_manager(cfb, target_index)? else {
        return Ok(false);
    };
    let Some(idx) = rm
        .image_libraries
        .iter()
        .position(|im| im.name.value.eq_ignore_ascii_case(name.trim()))
    else {
        return Ok(false);
    };
    let removed = rm.image_libraries.remove(idx);

    if let Some((bm_dir, bm_data_path, bm)) = load_bitmap_manager(cfb, target_index)? {
        let existing_streams = list_bm_stream_names(cfb, &bm_dir);
        let mut tx = BitmapTx {
            bm_dir,
            bm_data_path,
            bm,
            existing_streams,
            pending_streams: Vec::new(),
            dirty: false,
        };
        for row in removed.rows.iter().chain(removed.states.iter()) {
            if let Some(img) = row.get(COL_IMAGE) {
                tx.release_widget_ref(img);
            }
        }
        tx.commit(cfb)?;
    }

    swx::write_stream(cfb, &rm_path, &serialize_resource_manager(&rm))?;
    Ok(true)
}

/// Convenience helper for loading a `.vdz` or `.SwxCF` path in tests.
#[cfg(test)]
fn open_corpus_cfb(path: &std::path::Path) -> VijeoResult<Cfb> {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("swxcf"))
    {
        swx::open_swx(path)
    } else {
        swx::open_vdz(path)
    }
}

// ============================================================================
// Unit & Corpus Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::nativelist::{NativeList, NativeListSpec};

    fn repo_corpus(rel: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus")
            .join(rel)
    }

    fn all_corpus_paths() -> Vec<PathBuf> {
        vec![
            PathBuf::from(
                r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz",
            ),
            PathBuf::from(
                r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz",
            ),
            PathBuf::from(
                r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\MaterialWork_Drill_HW_M221.vdz",
            ),
            PathBuf::from(
                r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Packaging_TempCtrl_HW_M221.vdz",
            ),
            repo_corpus("cosas/cosas.SwxCF"),
            repo_corpus("analogicalarm/analogicalarm.SwxCF"),
            repo_corpus("McpAlarmas.vdz"),
            repo_corpus("McpCarpetas.vdz"),
            repo_corpus("McpDosTargets.vdz"),
            PathBuf::from(r"tests/fixtures/SAMPLE_LAB1_B.vdz"),
            PathBuf::from(r"tests/fixtures/SAMPLE_LAB3_B.vdz"),
            PathBuf::from(r"tests/fixtures/SAMPLE_LAB5_B.vdz"),
        ]
    }

    #[test]
    fn corpus_resource_manager_and_bitmap_manager_roundtrip_byte_exact() {
        let mut rm_checked = 0usize;
        let mut bm_checked = 0usize;
        for path in all_corpus_paths() {
            if !path.is_file() {
                continue;
            }
            let mut cfb = open_corpus_cfb(&path)
                .unwrap_or_else(|e| panic!("failed to open {}: {e}", path.display()));
            let target_count = swx::target_storages(&cfb).len();
            for ti in 0..target_count {
                if let Some(rm_path) = find_target_stream(&cfb, ti, RESOURCE_MANAGER_STREAM_SUFFIX).unwrap() {
                    let orig = swx::stream(&mut cfb, &rm_path).unwrap();
                    let parsed = parse_resource_manager(&orig).unwrap_or_else(|e| {
                        panic!("{} target {ti} parse_resource_manager failed: {e}", path.display())
                    });
                    let rt = serialize_resource_manager(&parsed);
                    assert_eq!(
                        rt, orig,
                        "byte-exact ResourceManagerStream roundtrip mismatch for {} target {ti}",
                        path.display()
                    );
                    rm_checked += 1;
                }
                if let Some(bm_path) = find_target_stream(&cfb, ti, BITMAP_MANAGER_DATA_SUFFIX).unwrap() {
                    let orig = swx::stream(&mut cfb, &bm_path).unwrap();
                    let parsed = parse_bitmap_manager(&orig).unwrap_or_else(|e| {
                        panic!("{} target {ti} parse_bitmap_manager failed: {e}", path.display())
                    });
                    let rt = serialize_bitmap_manager(&parsed);
                    assert_eq!(
                        rt, orig,
                        "byte-exact BitmapManagerData roundtrip mismatch for {} target {ti}",
                        path.display()
                    );
                    bm_checked += 1;
                }
                let summary = list_resources(&mut cfb, ti).unwrap();
                assert!(!summary.default_font.is_empty(), "{} target {ti} should have default_font", path.display());
            }
        }
        assert!(rm_checked > 0 || !all_corpus_paths().iter().any(|p| p.is_file()));
        let _ = bm_checked;
    }

    #[test]
    fn packaging_and_compact_examples_decode_known_resources() {
        let pkg = PathBuf::from(
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Packaging_TempCtrl_HW_M221.vdz",
        );
        if pkg.is_file() {
            let vdz_bytes = std::fs::read(&pkg).unwrap();
            let summary = list_resources_vdz(&vdz_bytes, 0).expect("list_resources_vdz on Packaging");
            assert_eq!(summary.default_font, "DefaultFont");

            let pid_states = summary
                .text_resources
                .iter()
                .find(|t| t.name == "PIDStates")
                .expect("PIDStates TextResource");
            assert_eq!(pid_states.object_support, OBJECT_SUPPORT_LIST);
            assert_eq!(pid_states.states.len(), 27);
            assert_eq!(pid_states.states[0].value.as_deref(), Some("0"));
            assert_eq!(pid_states.states[0].font.as_deref(), Some("FontResource001"));
            assert!(pid_states.states[0].text.as_deref().unwrap_or("").contains("PID"));

            let color1 = summary
                .color_resources
                .iter()
                .find(|c| c.name == "ColorResource001")
                .expect("ColorResource001 ColorResource");
            assert_eq!(color1.states.len(), 30);
            assert!(color1.states[0].foreground_color.is_some());
            assert!(color1.states[0].background_color.is_some());
        }

        let compact = PathBuf::from(
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz",
        );
        if compact.is_file() {
            let mut cfb = swx::open_vdz(&compact).unwrap();
            let summary = list_resources(&mut cfb, 0).expect("list_resources on Compact_Hardwired");
            assert_eq!(summary.color_resources.len(), 8);
            assert_eq!(summary.text_resources.len(), 2);
            assert_eq!(summary.image_resources.len(), 1);
            assert_eq!(summary.image_resources[0].name, "LifeBitFromPLC");
            assert!(!summary.managed_bitmaps.is_empty());
            let row9 = summary.image_resources[0]
                .named_rows
                .iter()
                .find(|r| r.row_id == ROW_ON_UP)
                .expect("OnUp row");
            assert_eq!(row9.bitmap_key.as_deref(), Some("VMWARE2703141328023"));
            assert_eq!(row9.bitmap_id, Some(3));
            assert_eq!(row9.derived_bitmap_ids, vec![6]);
            assert!(row9.original_path.as_deref().unwrap_or("").contains("Machines_Green.jpg"));
        }
    }

    #[test]
    fn text_and_color_resource_full_crud_and_nativelist_compatibility() {
        let path = repo_corpus("cosas/cosas.SwxCF");
        if !path.is_file() {
            return;
        }
        let mut cfb = swx::open_swx(&path).expect("open cosas.SwxCF");

        // --- TextResource CRUD ---
        let states = vec![
            TextStateInput {
                value: Some("0".into()),
                text: "Stopped".into(),
                localized_texts: BTreeMap::new(),
                font: None,
            },
            TextStateInput {
                value: Some("1".into()),
                text: "Running".into(),
                localized_texts: BTreeMap::new(),
                font: Some("DefaultFont".into()),
            },
            TextStateInput {
                value: Some("2".into()),
                text: "Fault".into(),
                localized_texts: BTreeMap::new(),
                font: None,
            },
        ];
        let created = add_text_resource(&mut cfb, 0, "MotorStates", &states, None).expect("add_text_resource");
        assert_eq!(created.name, "MotorStates");
        assert_eq!(created.object_support, OBJECT_SUPPORT_LIST);
        assert_eq!(created.states.len(), 3);
        assert_eq!(created.states[0].text.as_deref(), Some("Stopped"));
        assert_eq!(created.states[1].text.as_deref(), Some("Running"));
        assert_eq!(created.states[2].text.as_deref(), Some("Fault"));
        assert_eq!(created.states[0].font.as_deref(), Some("DefaultFont"));

        // Duplicate name rejected (case-insensitive) and nonexistent font rejected.
        assert!(add_text_resource(&mut cfb, 0, "motorstates", &states, None).is_err());
        assert!(add_text_resource(&mut cfb, 0, "BadFontRes", &states, Some("NoSuchFont")).is_err());

        // Edit: rename, update state 1, add state 3, update default, remove state 2.
        let edited = edit_text_resource(
            &mut cfb,
            0,
            "MotorStates",
            &TextResourceEdit {
                new_name: Some("PumpStates".into()),
                state_ops: vec![
                    TextResourceStateOp::Set {
                        index: 1,
                        state: TextStateInput {
                            value: Some("10".into()),
                            text: "Active".into(),
                            localized_texts: BTreeMap::new(),
                            font: None,
                        },
                    },
                    TextResourceStateOp::Add(TextStateInput {
                        value: Some("99".into()),
                        text: "Maintenance".into(),
                        localized_texts: BTreeMap::new(),
                        font: None,
                    }),
                    TextResourceStateOp::SetDefault(TextStateInput {
                        value: Some("0".into()),
                        text: "Unknown".into(),
                        localized_texts: BTreeMap::new(),
                        font: None,
                    }),
                    TextResourceStateOp::Remove { index: 2 },
                ],
            },
        )
        .expect("edit_text_resource");

        assert_eq!(edited.name, "PumpStates");
        assert_eq!(edited.default_row.as_ref().and_then(|r| r.text.as_deref()), Some("Unknown"));
        assert_eq!(edited.states.len(), 3);
        assert_eq!(edited.states[0].text.as_deref(), Some("Stopped"));
        assert_eq!(edited.states[1].text.as_deref(), Some("Active"));
        assert_eq!(edited.states[1].value.as_deref(), Some("10"));
        assert_eq!(edited.states[2].text.as_deref(), Some("Maintenance"));
        assert_eq!(edited.states[2].value.as_deref(), Some("99"));

        // --- ColorResource CRUD ---
        let color_states = vec![
            ColorStateInput {
                foreground_color: 0x00FF_FFFF,
                background_color: 0x0080_8080,
                frame_color: None,
                color_3d: None,
                blink: Some(0),
                pattern: None,
            },
            ColorStateInput {
                foreground_color: 0x0000_0000,
                background_color: 0x0000_FF00,
                frame_color: Some(0x0040_4040),
                color_3d: None,
                blink: Some(0),
                pattern: None,
            },
            ColorStateInput {
                foreground_color: 0x00FF_FFFF,
                background_color: 0x0000_00FF,
                frame_color: None,
                color_3d: None,
                blink: Some(1),
                pattern: None,
            },
        ];
        let c_created = add_color_resource(&mut cfb, 0, "PumpColors", &color_states).expect("add_color_resource");
        assert_eq!(c_created.name, "PumpColors");
        assert_eq!(c_created.object_support, OBJECT_SUPPORT_LIST);
        assert_eq!(c_created.states.len(), 3);
        assert_eq!(c_created.states[1].foreground_color, Some(0x0000_0000));
        assert_eq!(c_created.states[1].background_color, Some(0x0000_FF00));
        assert_eq!(c_created.states[2].blink, Some(1));

        let c_edited = edit_color_resource(
            &mut cfb,
            0,
            "PumpColors",
            &ColorResourceEdit {
                new_name: Some("PumpPalette".into()),
                state_ops: vec![
                    ColorResourceStateOp::Set {
                        index: 0,
                        state: ColorStateInput {
                            foreground_color: 0x0011_2233,
                            background_color: 0x0044_5566,
                            frame_color: None,
                            color_3d: None,
                            blink: Some(2),
                            pattern: None,
                        },
                    },
                    ColorResourceStateOp::Add(ColorStateInput {
                        foreground_color: 0x0000_FFFF,
                        background_color: 0x0000_0000,
                        frame_color: None,
                        color_3d: None,
                        blink: Some(0),
                        pattern: None,
                    }),
                    ColorResourceStateOp::Remove { index: 3 },
                ],
            },
        )
        .expect("edit_color_resource");
        assert_eq!(c_edited.name, "PumpPalette");
        assert_eq!(c_edited.states.len(), 3);
        assert_eq!(c_edited.states[0].foreground_color, Some(0x0011_2233));
        assert_eq!(c_edited.states[0].background_color, Some(0x0044_5566));
        assert_eq!(c_edited.states[0].blink, Some(2));

        // Verify NativeList (MessageDisplay) builds cleanly referencing these resources.
        let nl = NativeList::build_disk(&NativeListSpec::message_display(
            "PumpStateVar",
            edited.states.len() as u16,
            &edited.name,
            &c_edited.name,
        ))
        .expect("NativeList::build_disk");
        assert_eq!(NativeList::parse(&nl.write()).unwrap(), nl);
        assert_eq!(nl.text_resource_id, "PumpStates");
        assert_eq!(nl.color_resource_id, "PumpPalette");

        // Verify byte-exact round-trip of mutated ResourceManagerStream and LangManagerData.
        let rm_path = find_target_stream(&cfb, 0, RESOURCE_MANAGER_STREAM_SUFFIX).unwrap().unwrap();
        let rm_bytes = swx::stream(&mut cfb, &rm_path).unwrap();
        let parsed_rm = parse_resource_manager(&rm_bytes).unwrap();
        assert_eq!(serialize_resource_manager(&parsed_rm), rm_bytes);

        let (_, lt) = langdb::load(&mut cfb, 0).unwrap();
        assert!(lt.is_ok());

        // Delete both resources and verify removal.
        assert!(delete_text_resource(&mut cfb, 0, "PumpStates").unwrap());
        assert!(!delete_text_resource(&mut cfb, 0, "PumpStates").unwrap());
        assert!(delete_color_resource(&mut cfb, 0, "PumpPalette").unwrap());
        assert!(!delete_color_resource(&mut cfb, 0, "PumpPalette").unwrap());

        let after = list_resources(&mut cfb, 0).unwrap();
        assert!(after.text_resources.is_empty());
        assert!(after.color_resources.is_empty());
    }

    #[test]
    fn image_resource_crud_with_disk_import_and_existing_bitmap_id() {
        let path = repo_corpus("cosas/cosas.SwxCF");
        if !path.is_file() {
            return;
        }
        let mut cfb = swx::open_swx(&path).expect("open cosas.SwxCF");

        // Create two tiny PNG files on disk (solid green and solid red).
        let dir = std::env::temp_dir().join(format!("vijeo_res_img_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut pm_green = resvg::tiny_skia::Pixmap::new(8, 8).unwrap();
        pm_green.fill(resvg::tiny_skia::Color::from_rgba8(0, 200, 40, 255));
        let green_png = dir.join("state_ok.png");
        std::fs::write(&green_png, pm_green.encode_png().unwrap()).unwrap();

        let mut pm_red = resvg::tiny_skia::Pixmap::new(8, 8).unwrap();
        pm_red.fill(resvg::tiny_skia::Color::from_rgba8(220, 20, 20, 255));
        let red_png = dir.join("state_alarm.png");
        std::fs::write(&red_png, pm_red.encode_png().unwrap()).unwrap();

        // Add ImageResource importing PNG from disk (cosas.SwxCF has NO BitmapManager yet!).
        let created = add_image_resource(
            &mut cfb,
            0,
            "ValveIcons",
            &[
                ImageStateInput {
                    value: Some("0".into()),
                    image: ImageSource::ImportFile(green_png.clone()),
                    blink: Some(0),
                },
                ImageStateInput {
                    value: Some("1".into()),
                    image: ImageSource::ImportFile(red_png.clone()),
                    blink: Some(1),
                },
            ],
            Some(0x00FF_00FF),
        )
        .expect("add_image_resource");

        assert_eq!(created.name, "ValveIcons");
        assert_eq!(created.object_support, OBJECT_SUPPORT_LIST);
        assert!(created.use_transparent_color);
        assert_eq!(created.transparent_color, 0x00FF_00FF);
        assert_eq!(created.states.len(), 2);
        let id0 = created.states[0].bitmap_id.expect("state 0 bitmap_id");
        let key0 = created.states[0].bitmap_key.clone().expect("state 0 bitmap_key");
        let key1 = created.states[1].bitmap_key.clone().expect("state 1 bitmap_key");
        assert_ne!(key0, key1);

        // Verify raw BMP streams were written into BitmapManager storage.
        let comp = find_editor_component_dir(&cfb, 0).unwrap();
        let bmp0 = swx::stream(&mut cfb, &format!("{comp}/BitmapManager/{key0}")).expect("bmp0 stream");
        assert!(bmp0.starts_with(b"BM"));
        let bmp1 = swx::stream(&mut cfb, &format!("{comp}/BitmapManager/{key1}")).expect("bmp1 stream");
        assert!(bmp1.starts_with(b"BM"));

        // Edit: add state 2 referencing existing BitmapManager ID `id0`, rename, and remove state 1.
        let edited = edit_image_resource(
            &mut cfb,
            0,
            "ValveIcons",
            &ImageResourceEdit {
                new_name: Some("ValveStatusIcons".into()),
                use_transparent_color: Some(false),
                transparent_color: None,
                state_ops: vec![
                    ImageResourceStateOp::Add(ImageStateInput {
                        value: Some("2".into()),
                        image: ImageSource::ExistingBitmapId(id0),
                        blink: Some(0),
                    }),
                    ImageResourceStateOp::Remove { index: 1 },
                ],
            },
        )
        .expect("edit_image_resource");

        assert_eq!(edited.name, "ValveStatusIcons");
        assert!(!edited.use_transparent_color);
        assert_eq!(edited.states.len(), 2);
        assert_eq!(edited.states[1].bitmap_key.as_deref(), Some(key0.as_str()));
        assert_ne!(edited.states[1].bitmap_id, Some(id0)); // fresh ref ID allocated

        // Verify NativeList (ImageDisplay) builds cleanly referencing this ImageResource.
        let nl = NativeList::build_disk(&NativeListSpec::image_display(
            "ValveStateVar",
            edited.states.len() as u16,
            &edited.name,
        ))
        .expect("NativeList::image_display");
        assert_eq!(NativeList::parse(&nl.write()).unwrap(), nl);
        assert_eq!(nl.image_resource_id, "ValveStatusIcons");

        // Verify byte-exact round-trip of both ResourceManagerStream and BitmapManagerData.
        let rm_path = find_target_stream(&cfb, 0, RESOURCE_MANAGER_STREAM_SUFFIX).unwrap().unwrap();
        let rm_bytes = swx::stream(&mut cfb, &rm_path).unwrap();
        assert_eq!(serialize_resource_manager(&parse_resource_manager(&rm_bytes).unwrap()), rm_bytes);

        let bm_path = find_target_stream(&cfb, 0, BITMAP_MANAGER_DATA_SUFFIX).unwrap().unwrap();
        let bm_bytes = swx::stream(&mut cfb, &bm_path).unwrap();
        let bm_parsed = parse_bitmap_manager(&bm_bytes).unwrap();
        assert_eq!(serialize_bitmap_manager(&bm_parsed), bm_bytes);
        let orig0 = bm_parsed.originals.iter().find(|o| o.key.value == key0).unwrap();
        // Referenced by default_row (ROW_INVALID) + state 0 + state 1 (previously added as state 2).
        assert_eq!(orig0.ref_count, 3);
        assert_eq!(
            edited.default_row.as_ref().and_then(|r| r.bitmap_key.as_deref()),
            Some(key0.as_str())
        );

        // Delete ImageResource and verify ref counts decremented.
        assert!(delete_image_resource(&mut cfb, 0, "ValveStatusIcons").unwrap());
        assert!(!delete_image_resource(&mut cfb, 0, "ValveStatusIcons").unwrap());
        let bm_after = parse_bitmap_manager(&swx::stream(&mut cfb, &bm_path).unwrap()).unwrap();
        let orig0_after = bm_after.originals.iter().find(|o| o.key.value == key0).unwrap();
        assert_eq!(orig0_after.ref_count, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn existing_bitmap_id_in_compact_hardwired_links_cleanly() {
        let compact = PathBuf::from(
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz",
        );
        if !compact.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&compact).unwrap();
        let summary_before = list_resources(&mut cfb, 0).unwrap();
        let first_bm = summary_before.managed_bitmaps.first().expect("at least one managed bitmap");
        let existing_id = first_bm.primary_id;
        let existing_key = first_bm.key.clone();

        let created = add_image_resource(
            &mut cfb,
            0,
            "CustomStatusImg",
            &[
                ImageStateInput {
                    value: Some("0".into()),
                    image: ImageSource::ExistingBitmapId(existing_id),
                    blink: Some(0),
                },
                ImageStateInput {
                    value: Some("1".into()),
                    image: ImageSource::ExistingBitmapKey(existing_key.clone()),
                    blink: Some(0),
                },
            ],
            None,
        )
        .expect("add_image_resource using existing BitmapManager entries");

        assert_eq!(created.states.len(), 2);
        assert_eq!(created.states[0].bitmap_key.as_deref(), Some(existing_key.as_str()));
        assert_eq!(created.states[1].bitmap_key.as_deref(), Some(existing_key.as_str()));

        let rm_path = find_target_stream(&cfb, 0, RESOURCE_MANAGER_STREAM_SUFFIX).unwrap().unwrap();
        let rm_bytes = swx::stream(&mut cfb, &rm_path).unwrap();
        assert_eq!(serialize_resource_manager(&parse_resource_manager(&rm_bytes).unwrap()), rm_bytes);

        let bm_path = find_target_stream(&cfb, 0, BITMAP_MANAGER_DATA_SUFFIX).unwrap().unwrap();
        let bm_bytes = swx::stream(&mut cfb, &bm_path).unwrap();
        assert_eq!(serialize_bitmap_manager(&parse_bitmap_manager(&bm_bytes).unwrap()), bm_bytes);
    }

    #[test]
    fn edit_existing_packaging_color_resource_preserves_extra_columns() {
        let pkg = PathBuf::from(
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Packaging_TempCtrl_HW_M221.vdz",
        );
        if !pkg.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&pkg).unwrap();
        let updated = edit_color_resource(
            &mut cfb,
            0,
            "ColorResource001",
            &ColorResourceEdit {
                new_name: None,
                state_ops: vec![ColorResourceStateOp::Set {
                    index: 0,
                    state: ColorStateInput {
                        foreground_color: 0x00FF_FFFF,
                        background_color: 0x0000_8000,
                        frame_color: None,
                        color_3d: None,
                        blink: Some(0),
                        pattern: None,
                    },
                }],
            },
        )
        .expect("edit ColorResource001");

        // ColorResource001 has v28=0x88 (List | ColorAnimation), so Pattern, ForeColor, BackColor stay intact.
        assert_eq!(updated.states[0].text_color, Some(0x00FF_FFFF));
        assert_eq!(updated.states[0].plate_color, Some(0x0000_8000));
        assert_eq!(updated.states[0].fore_color, Some(0x00FF_FFFF));
        assert_eq!(updated.states[0].back_color, Some(0x0000_8000));
        assert_eq!(updated.states[0].pattern, Some(1));
    }

    #[test]
    fn synthetic_cfb_without_resource_manager_and_image_import_bytes() {
        let mut cfb = CompoundFile::create(Cursor::new(Vec::new())).expect("create cfb");
        cfb.create_storage_all("/Targets/Target 1/Component 1").unwrap();

        // Reading when ResourceManagerStream is absent returns empty default cleanly.
        let empty = list_resources(&mut cfb, 0).expect("list_resources on empty cfb");
        assert!(empty.text_resources.is_empty());
        assert!(empty.color_resources.is_empty());
        assert!(empty.image_resources.is_empty());

        // Creating a ColorResource bootstraps ResourceManagerStorage/ResourceManagerStream.
        let col = add_color_resource(
            &mut cfb,
            0,
            "StatusColors",
            &[ColorStateInput {
                foreground_color: 0x0000_0000,
                background_color: 0x0000_FF00,
                frame_color: None,
                color_3d: None,
                blink: Some(0),
                pattern: None,
            }],
        )
        .expect("bootstrap color resource");
        assert_eq!(col.states.len(), 1);

        // Creating an ImageResource with Empty + ImportBytes (PNG) bootstraps BitmapManager.
        let mut pm = resvg::tiny_skia::Pixmap::new(4, 4).unwrap();
        pm.fill(resvg::tiny_skia::Color::from_rgba8(10, 20, 240, 255));
        let png_bytes = pm.encode_png().unwrap();

        let img = add_image_resource(
            &mut cfb,
            0,
            "IconSet",
            &[
                ImageStateInput {
                    value: Some("0".into()),
                    image: ImageSource::Empty,
                    blink: Some(0),
                },
                ImageStateInput {
                    value: Some("1".into()),
                    image: ImageSource::ImportBytes {
                        label: "blue_dot.png".into(),
                        bytes: png_bytes,
                    },
                    blink: Some(0),
                },
            ],
            None,
        )
        .expect("bootstrap image resource");

        assert_eq!(img.states.len(), 2);
        // Empty state resolves to a valid 1x1 blank placeholder BMP in BitmapManager (no Error 2502).
        assert!(img.states[0].bitmap_key.is_some());
        assert_eq!(img.states[0].original_path.as_deref(), Some(BLANK_PLACEHOLDER_PATH));
        assert!(img.states[1].bitmap_key.is_some());
        assert_eq!(img.states[1].original_path.as_deref(), Some("blue_dot.png"));
        // Default row (ROW_INVALID) reuses the first explicit image (blue_dot.png).
        assert_eq!(
            img.default_row.as_ref().and_then(|r| r.original_path.as_deref()),
            Some("blue_dot.png")
        );

        // Replacing state 1 with Empty decrements blue_dot.png ref_count and reuses _blank_1x1.bmp.
        let img2 = edit_image_resource(
            &mut cfb,
            0,
            "IconSet",
            &ImageResourceEdit {
                state_ops: vec![ImageResourceStateOp::Set {
                    index: 1,
                    state: ImageStateInput {
                        value: Some("1".into()),
                        image: ImageSource::Empty,
                        blink: Some(0),
                    },
                }],
                ..Default::default()
            },
        )
        .expect("replace with Empty");
        assert_eq!(img2.states[1].original_path.as_deref(), Some(BLANK_PLACEHOLDER_PATH));
        assert_eq!(img2.states[0].bitmap_key, img2.states[1].bitmap_key);
        let summary = list_resources(&mut cfb, 0).unwrap();
        assert_eq!(summary.managed_bitmaps.len(), 2);
        let blue = summary
            .managed_bitmaps
            .iter()
            .find(|b| b.original_path == "blue_dot.png")
            .expect("blue_dot.png");
        assert_eq!(blue.ref_count, 1); // still referenced by default_row
        assert_eq!(blue.width, Some(4));
        assert_eq!(blue.height, Some(4));
        let blank = summary
            .managed_bitmaps
            .iter()
            .find(|b| b.original_path == BLANK_PLACEHOLDER_PATH)
            .expect("_blank_1x1.bmp");
        assert_eq!(blank.ref_count, 2); // state 0 + state 1
        assert_eq!(blank.width, Some(1));
        assert_eq!(blank.height, Some(1));
        let blank_stream = swx::stream(&mut cfb, &format!("/Targets/Target 1/Component 1/BitmapManager/{}", blank.key))
            .expect("blank stream");
        assert!(blank_stream.starts_with(b"BM"));
        assert_eq!(blank_stream.len(), 58);
    }

    #[test]
    fn multilanguage_text_resource_localized_texts_roundtrip() {
        let path = repo_corpus("cosas/cosas.SwxCF");
        if !path.is_file() {
            return;
        }
        let mut cfb = swx::open_swx(&path).expect("open cosas.SwxCF");
        // Add a second language ("English") to LangManagerData.
        let (lp, lt_res) = langdb::load(&mut cfb, 0).expect("LangManagerData");
        let mut lt = lt_res.expect("parse LangManagerData");
        let primary_lang = lt.language.clone();
        if lt.add_language("English", None, None).is_err() {
            return;
        }
        swx::write_stream(&mut cfb, &lp, &lt.b).unwrap();

        let mut loc0 = BTreeMap::new();
        loc0.insert(primary_lang.clone(), "Detenido".to_owned());
        loc0.insert("English".to_owned(), "Stopped".to_owned());

        let mut loc1 = BTreeMap::new();
        loc1.insert(primary_lang.clone(), "Marcha".to_owned());
        loc1.insert("English".to_owned(), "Running".to_owned());

        let created = add_text_resource(
            &mut cfb,
            0,
            "BilingualStates",
            &[
                TextStateInput {
                    value: Some("0".into()),
                    text: "Detenido".into(),
                    localized_texts: loc0,
                    font: None,
                },
                TextStateInput {
                    value: Some("1".into()),
                    text: "Marcha".into(),
                    localized_texts: loc1,
                    font: None,
                },
            ],
            None,
        )
        .expect("add bilingual TextResource");

        assert_eq!(created.states[0].localized_texts.get(&primary_lang).map(String::as_str), Some("Detenido"));
        assert_eq!(created.states[0].localized_texts.get("English").map(String::as_str), Some("Stopped"));
        assert_eq!(created.states[1].localized_texts.get("English").map(String::as_str), Some("Running"));

        // Edit English text of state 1 and verify both languages read back properly.
        let mut loc1_upd = BTreeMap::new();
        loc1_upd.insert(primary_lang.clone(), "En Marcha".to_owned());
        loc1_upd.insert("English".to_owned(), "Operating".to_owned());
        let edited = edit_text_resource(
            &mut cfb,
            0,
            "BilingualStates",
            &TextResourceEdit {
                new_name: None,
                state_ops: vec![TextResourceStateOp::Set {
                    index: 1,
                    state: TextStateInput {
                        value: Some("1".into()),
                        text: "En Marcha".into(),
                        localized_texts: loc1_upd,
                        font: None,
                    },
                }],
            },
        )
        .expect("edit bilingual TextResource");

        assert_eq!(edited.states[1].localized_texts.get(&primary_lang).map(String::as_str), Some("En Marcha"));
        assert_eq!(edited.states[1].localized_texts.get("English").map(String::as_str), Some("Operating"));
    }

    #[test]
    fn bitmap_manager_roundtrips_non_empty_free_ids() {
        let bm = RawBitmapManager {
            version: 6,
            originals: vec![RawBitmapOriginal {
                key: RawBstr::new("BMP001"),
                original_path: RawBstr::new("C:\\img\\icon.bmp"),
                primary_id: 1,
                id_list: RawBstr::new("_1_"),
                ref_count: 1,
                image_type: IMAGE_TYPE_BMP,
                header: vec![40; 40],
            }],
            next_id: 98,
            free_ids: (67..=86).collect(),
            derived: vec![RawBitmapDerived {
                id: 2,
                filename: RawBstr::new("Bitmap02.bmp"),
                ref_count: 1,
            }],
            tail: vec![0],
        };
        let bytes = serialize_bitmap_manager(&bm);
        let parsed = parse_bitmap_manager(&bytes).expect("parse BitmapManagerData with 20 free_ids");
        assert_eq!(parsed, bm);
        assert_eq!(serialize_bitmap_manager(&parsed), bytes);
    }

    #[test]
    fn resource_manager_roundtrips_v1_and_v4_libraries() {
        // v1 ResourceManagerStream (no trailing default_font BSTR).
        let v1 = RawResourceManager {
            version: 1,
            color_libraries: Vec::new(),
            text_libraries: Vec::new(),
            image_libraries: Vec::new(),
            font_libraries: vec![FontLibrary {
                version: 1,
                name: "DefaultFont".to_owned(),
                value: LabelText::StringId(78),
            }],
            default_font: RawBstr { value: String::new(), is_null: true },
            tail: vec![0],
        };
        let b1 = serialize_resource_manager(&v1);
        let p1 = parse_resource_manager(&b1).expect("parse v1 ResourceManagerStream");
        assert_eq!(p1, v1);
        assert_eq!(serialize_resource_manager(&p1), b1);

        // v2 ResourceManagerStream with v4 CColorLibrary, CTextLibrary, and CImageLibrary.
        let v4_mix = RawResourceManager {
            version: 2,
            color_libraries: vec![RawColorLibrary {
                version: 4,
                name: RawBstr::new("LegacyColor"),
                object_support: 0x80,
                rows: vec![RawRmRow { row_id: 0, cells: vec![(COL_PATTERN, RawRmWidget::Pattern(1))] }],
                states: Vec::new(),
            }],
            text_libraries: vec![RawTextLibrary {
                version: 4,
                name: RawBstr::new("LegacyText"),
                object_support: 0x20,
                dynamic_type: DYNAMIC_TYPE_INTEGER,
                rows: Vec::new(),
                states: Vec::new(),
                legacy_v4_blobs: vec![vec![0xEF, 0xEF, 0xEF, 0xEF, 0xDA, 0x50, 0xED, 0x1C]],
            }],
            image_libraries: vec![RawImageLibrary {
                version: 4,
                name: RawBstr::new("LegacyImage"),
                object_support: 0x08,
                dynamic_type: DYNAMIC_TYPE_INTEGER,
                use_transparent: 0,
                transparent_color: DEFAULT_TRANSPARENT_COLOR,
                rows: Vec::new(),
                states: Vec::new(),
            }],
            font_libraries: vec![FontLibrary {
                version: 5,
                name: "DefaultFont".to_owned(),
                value: LabelText::StringId(1),
            }],
            default_font: RawBstr::new("DefaultFont"),
            tail: vec![0],
        };
        let b4 = serialize_resource_manager(&v4_mix);
        let p4 = parse_resource_manager(&b4).expect("parse v4 libraries");
        assert_eq!(p4, v4_mix);
        assert_eq!(serialize_resource_manager(&p4), b4);
    }
}
