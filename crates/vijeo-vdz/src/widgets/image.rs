//! Image (`Bitmap.dll`, version 15, XML `<Image>`): embedded BMP or EMF (Enhanced Metafile) image,
//! original file path, display mode (Stretch / ProportionalStretch), transparency, and transparent color
//! (BMP and EMF).
//!
//! Verified byte-for-byte against all 124 real images in the corpus (`docs/reference/vd-6.3/corpus/clips/*.bin`).
#![allow(dead_code)]

use super::bin::{Reader, Writer, R};
use super::shapes::Color;

/// Class GUID for Image (`Bitmap.dll`).
pub const GUID_IMAGE: &str = "{C29C3B73-7AD6-4E52-A271-30A8376E05C2}";
/// Legacy class GUID for Image (v2 header).
pub const GUID_IMAGE_OLD: &str = "{B926ADF7-AF05-11D2-8CDB-00A0C9A0FF8F}";

/// 4-byte tag preceding the EMF payload size in `Bitmap.dll` v15.
const EMF_TAG: u32 = 0x0000_746C;

/// Format of the image embedded in an `Image` object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImagePayload {
    /// Windows bitmap (`BM...`).
    Bmp(Vec<u8>),
    /// Enhanced Metafile (`ENHMETAHEADER` + records).
    Emf {
        /// Header tag (`0x0000746C` across the entire corpus).
        tag: u32,
        data: Vec<u8>,
    },
    /// No embedded data (`save_flags & 1 == 0`).
    None,
}

impl ImagePayload {
    pub fn format_name(&self) -> &'static str {
        match self {
            ImagePayload::Bmp(_) => "BMP",
            ImagePayload::Emf { .. } => "EMF",
            ImagePayload::None => "None",
        }
    }

    pub fn byte_len(&self) -> usize {
        match self {
            ImagePayload::Bmp(d) | ImagePayload::Emf { data: d, .. } => d.len(),
            ImagePayload::None => 0,
        }
    }
}

/// Image fitting mode within the bounding rect (XML `DisplayMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayMode {
    ProportionalStretch,
    Stretch,
}

impl DisplayMode {
    pub fn as_str(self) -> &'static str {
        match self {
            DisplayMode::ProportionalStretch => "ProportionalStretch",
            DisplayMode::Stretch => "Stretch",
        }
    }
}

/// Class data for an `Image` object (`Bitmap.dll`, version 15).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub version: u32,
    /// Original import path (XML `OriginalFilePath`, or `"Clipboard Enhanced Metafile"`).
    pub original_path: String,
    /// Flags byte 0 (bit 0 = transparency enabled; bit 1 observed on filtered/compressed images).
    pub trans_flags: u8,
    /// Flags byte 1 (bit 0: `1` = `Stretch`, `0` = `ProportionalStretch`; `0x19` / `0x18` in the corpus).
    pub mode_flags: u8,
    /// Flags byte 2 (bit 3 = `0x08`: `1` = EMF, `0` = BMP; `0x8C` / `0x84` in the corpus).
    pub format_flags: u8,
    /// Flags byte 3 (`0x8C` for EMF, `0x0C` for BMP).
    pub extra_flags: u8,
    /// Reserved field (`u32`, 0 across the entire corpus).
    pub reserved: u32,
    /// Color depth / bits per pixel (8 or 6 in the corpus).
    pub color_depth: u16,
    /// Transparent color (XML `TransparentColor`, COLORREF `0x00BBGGRR`).
    pub transparent_color: Color,
    /// Save flags (9 in clipboard; bit 0 = embedded image).
    pub save_flags: u32,
    /// Embedded binary data (BMP or EMF).
    pub payload: ImagePayload,
    /// Trailing flags (4 bytes: `0x000001C0` with `TransparentColorEMF`, `0x50`/`0x60`/`0` otherwise).
    pub tail_flags: u32,
    /// Intermediate tail byte (`0` in the corpus).
    pub tail_byte: u8,
    /// EMF transparent color (XML `TransparentColorEMF`; `0x00000008` in EMFs with transparent background).
    pub emf_transparent_color: Color,
}

impl Image {
    pub fn parse(b: &[u8]) -> R<Image> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version != 15 {
            return Err(format!("Image: unsupported version {version} (expected 15)"));
        }
        let original_path = r.bstr()?;
        let trans_flags = r.u8()?;
        let mode_flags = r.u8()?;
        let format_flags = r.u8()?;
        let extra_flags = r.u8()?;
        let reserved = r.u32()?;
        let color_depth = r.u16()?;
        let transparent_color = Color(r.u32()?);
        let save_flags = r.u32()?;

        let is_emf = format_flags & 0x08 != 0;
        let payload = if save_flags & 1 != 0 {
            if is_emf {
                let tag = r.u32()?;
                let n = r.u32()? as usize;
                let data = r.bytes(n)?.to_vec();
                ImagePayload::Emf { tag, data }
            } else {
                let n = r.u32()? as usize;
                let data = r.bytes(n)?.to_vec();
                ImagePayload::Bmp(data)
            }
        } else {
            ImagePayload::None
        };

        let tail_flags = r.u32()?;
        let tail_byte = r.u8()?;
        let emf_transparent_color = Color(r.u32()?);

        if r.left() != 0 {
            return Err(format!("Image: {} trailing bytes at {:#x}", r.left(), r.p));
        }

        Ok(Image {
            version,
            original_path,
            trans_flags,
            mode_flags,
            format_flags,
            extra_flags,
            reserved,
            color_depth,
            transparent_color,
            save_flags,
            payload,
            tail_flags,
            tail_byte,
            emf_transparent_color,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.bstr(&self.original_path);
        w.u8(self.trans_flags);
        w.u8(self.mode_flags);
        w.u8(self.format_flags);
        w.u8(self.extra_flags);
        w.u32(self.reserved);
        w.u16(self.color_depth);
        w.u32(self.transparent_color.0);
        w.u32(self.save_flags);
        if self.save_flags & 1 != 0 {
            match &self.payload {
                ImagePayload::Bmp(data) => {
                    w.u32(data.len() as u32);
                    w.bytes(data);
                }
                ImagePayload::Emf { tag, data } => {
                    w.u32(*tag);
                    w.u32(data.len() as u32);
                    w.bytes(data);
                }
                ImagePayload::None => {
                    if self.format_flags & 0x08 != 0 {
                        w.u32(EMF_TAG);
                    }
                    w.u32(0);
                }
            }
        }
        w.u32(self.tail_flags);
        w.u8(self.tail_byte);
        w.u32(self.emf_transparent_color.0);
        w.o
    }

    /// Whether transparency is enabled (bit 0 of `trans_flags`).
    pub fn transparency_enabled(&self) -> bool {
        self.trans_flags & 1 != 0
    }

    /// Fitting mode (`Stretch` if bit 0 of `mode_flags` is 1, otherwise `ProportionalStretch`).
    pub fn display_mode(&self) -> DisplayMode {
        if self.mode_flags & 1 != 0 {
            DisplayMode::Stretch
        } else {
            DisplayMode::ProportionalStretch
        }
    }

    /// Whether the image is an EMF metafile.
    pub fn is_emf(&self) -> bool {
        self.format_flags & 0x08 != 0
    }

    /// File name (last component of `original_path`, or all of `original_path` if it has no separators).
    pub fn resource_name(&self) -> &str {
        self.original_path.rsplit(['\\', '/']).next().unwrap_or(&self.original_path)
    }
}
