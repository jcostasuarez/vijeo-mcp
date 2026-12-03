//! Image (`Bitmap.dll`, version 15, XML `<Image>`): embedded BMP or EMF (Enhanced Metafile) image,
//! on-disk `BitmapManager` references (`save_flags == 0`), original file path, display mode
//! (Stretch / ProportionalStretch), transparency, and transparent color (BMP and EMF).
//!
//! Verified byte-for-byte against all 124 clipboard images (`docs/reference/vd-6.3/corpus/clips/*.bin`)
//! and real on-disk `GraphicalObject` images across Vijeo 6.3 `.vdz` projects.
#![allow(dead_code)]

use std::path::Path;

use base64::Engine as _;
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree};

use super::bin::{Reader, Writer, R};
use super::shapes::Color;

/// Class GUID for Image (`Bitmap.dll`).
pub const GUID_IMAGE: &str = "{C29C3B73-7AD6-4E52-A271-30A8376E05C2}";
/// Legacy class GUID for Image (v2 header).
pub const GUID_IMAGE_OLD: &str = "{B926ADF7-AF05-11D2-8CDB-00A0C9A0FF8F}";

/// 4-byte tag preceding the EMF payload size in `Bitmap.dll` v15.
pub const EMF_TAG: u32 = 0x0000_746C;

/// Minimum/maximum accepted image dimensions when importing from disk.
const MAX_IMAGE_DIM: u32 = 16_384;

/// Format of the image embedded in an `Image` object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImagePayload {
    /// Windows bitmap (`BM...`), embedded (`save_flags & 1 != 0`).
    Bmp(Vec<u8>),
    /// Enhanced Metafile (`ENHMETAHEADER` + records), embedded (`save_flags & 1 != 0`).
    Emf {
        /// Header tag (`0x0000746C` across the entire corpus).
        tag: u32,
        data: Vec<u8>,
    },
    /// On-disk reference to `BitmapManager` (`save_flags & 1 == 0`): numeric stream ID + resource key.
    Managed {
        bitmap_id: u32,
        bitmap_key: String,
    },
    /// No embedded data (`save_flags & 1 == 0`, minimal 9-byte tail).
    None,
}

impl ImagePayload {
    pub fn format_name(&self) -> &'static str {
        match self {
            ImagePayload::Bmp(_) => "BMP",
            ImagePayload::Emf { .. } => "EMF",
            ImagePayload::Managed { .. } => "Managed",
            ImagePayload::None => "None",
        }
    }

    pub fn byte_len(&self) -> usize {
        match self {
            ImagePayload::Bmp(d) | ImagePayload::Emf { data: d, .. } => d.len(),
            ImagePayload::Managed { .. } | ImagePayload::None => 0,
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
        } else if r.left() == 9 {
            ImagePayload::None
        } else {
            let bitmap_id = r.u32()?;
            let bitmap_key = r.bstr()?;
            ImagePayload::Managed { bitmap_id, bitmap_key }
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
                ImagePayload::Managed { .. } | ImagePayload::None => {
                    if self.format_flags & 0x08 != 0 {
                        w.u32(EMF_TAG);
                    }
                    w.u32(0);
                }
            }
        } else if let ImagePayload::Managed { bitmap_id, bitmap_key } = &self.payload {
            w.u32(*bitmap_id);
            w.bstr(bitmap_key);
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

/// Reads the `TouchAnimation` attached to an `Image` (or any graphical object) via its header extension.
pub fn touch_animation(node: &crate::objects::Node) -> Option<R<super::action::touch::TouchAnimation>> {
    super::action::touch::TouchAnimation::from_node(node)
}

/// Returns all panel/popup navigation targets attached to an `Image` (or any graphical object) via `TouchAnimation`.
pub fn touch_panel_refs(node: &crate::objects::Node) -> Vec<super::action::touch::TouchPanelRef> {
    match touch_animation(node) {
        Some(Ok(ta)) => ta.panel_refs(),
        _ => Vec::new(),
    }
}

/// Remaps `ChangePanel` / `PopupPanel` target PanelIDs inside an `Image`'s (or any object's) `TouchAnimation`.
/// Returns the number of remapped touch rows (0 if no `TouchAnimation` or no matching IDs).
pub fn remap_touch_panel_ids(
    node: &mut crate::objects::Node,
    mapping: &std::collections::BTreeMap<u32, u32>,
) -> R<usize> {
    let Some(res) = touch_animation(node) else {
        return Ok(0);
    };
    let mut ta = res?;
    let n = ta.remap_panel_ids(mapping)?;
    if n > 0 {
        ta.set_on_node(node)?;
    }
    Ok(n)
}

/// Configures or updates the `TouchAnimation` attached to an `Image` (or graphical shape).
pub fn set_touch_animation(
    node: &mut crate::objects::Node,
    spec: &super::anim::TouchAnimationSpec,
    resolve_panel: &dyn Fn(bool, &str) -> R<u16>,
) -> R<(Vec<String>, Vec<String>)> {
    super::anim::set_touch_animation(node, spec, resolve_panel)
}

/// Removes `TouchAnimation` from an `Image` (or graphical shape).
pub fn remove_touch_animation(node: &mut crate::objects::Node) -> R<bool> {
    super::anim::remove_touch_animation(node)
}

/// Applies string-map `TouchAnimation` properties on an `Image` (or graphical shape).
pub fn set_touch_properties(
    node: &mut crate::objects::Node,
    props: &std::collections::BTreeMap<String, String>,
    resolve_panel: &dyn Fn(bool, &str) -> R<u16>,
) -> R<(Vec<String>, Vec<String>)> {
    super::anim::set_touch_properties(node, props, resolve_panel)
}

/// Encodes a premultiplied RGBA `tiny_skia::Pixmap` as a standard 24-bit bottom-up Windows BMP
/// (`BM` + 40-byte `BITMAPINFOHEADER` + BGR rows padded to 4-byte boundaries, composited over white).
fn pixmap_to_bmp24(pixmap: &Pixmap) -> Vec<u8> {
    let w = pixmap.width();
    let h = pixmap.height();
    let row_bytes = (w as usize) * 3;
    let row_stride = (row_bytes + 3) & !3;
    let img_size = row_stride * (h as usize);
    let file_size = 54 + img_size;
    let mut out = Vec::with_capacity(file_size);

    // BITMAPFILEHEADER (14 bytes)
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());

    // BITMAPINFOHEADER (40 bytes), matching real Vijeo 6.3 24-bit BMPs (96 DPI = 0x0EC4).
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&(img_size as u32).to_le_bytes());
    out.extend_from_slice(&3780i32.to_le_bytes()); // 96 DPI X
    out.extend_from_slice(&3780i32.to_le_bytes()); // 96 DPI Y
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    let pixels = pixmap.pixels();
    let pad = row_stride - row_bytes;
    for y in (0..h as usize).rev() {
        let row = &pixels[y * (w as usize)..(y + 1) * (w as usize)];
        for p in row {
            // tiny_skia stores premultiplied RGBA: compositing over opaque white is c + (255 - a).
            let inv_a = 255u8.saturating_sub(p.alpha());
            let r = p.red().saturating_add(inv_a);
            let g = p.green().saturating_add(inv_a);
            let b = p.blue().saturating_add(inv_a);
            out.push(b);
            out.push(g);
            out.push(r);
        }
        out.resize(out.len() + pad, 0);
    }
    out
}

/// Extracts `(width, height)` from a JPEG byte stream by scanning SOF markers.
fn jpeg_dimensions(b: &[u8]) -> Result<(u32, u32), String> {
    if b.len() < 4 || b[0] != 0xFF || b[1] != 0xD8 {
        return Err("invalid JPEG header".into());
    }
    let mut i = 2usize;
    while i < b.len() {
        while i < b.len() && b[i] != 0xFF {
            i += 1;
        }
        while i < b.len() && b[i] == 0xFF {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let marker = b[i];
        i += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if marker == 0x00 || marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            continue;
        }
        if i + 2 > b.len() {
            return Err("truncated JPEG segment length".into());
        }
        let seg_len = u16::from_be_bytes([b[i], b[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > b.len() {
            return Err("invalid JPEG segment length".into());
        }
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof {
            if seg_len < 7 {
                return Err("truncated JPEG SOF segment".into());
            }
            let h = u16::from_be_bytes([b[i + 3], b[i + 4]]) as u32;
            let w = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
            if w == 0 || h == 0 {
                return Err(format!("invalid JPEG dimensions {w}x{h}"));
            }
            return Ok((w, h));
        }
        i += seg_len;
    }
    Err("JPEG is missing a Start-of-Frame (SOF) marker".into())
}

/// Validates and decodes raw PNG, JPEG, or BMP bytes into `(width, height, bmp_bytes)`.
pub fn decode_image_bytes_to_bmp(bytes: &[u8], label: &str) -> Result<(u32, u32, Vec<u8>), String> {
    if bytes.starts_with(b"BM") {
        if bytes.len() < 54 {
            return Err(format!("BMP '{label}' is too short ({} bytes)", bytes.len()));
        }
        let bf_off_bits = u32::from_le_bytes(bytes[10..14].try_into().unwrap()) as usize;
        let bi_size = u32::from_le_bytes(bytes[14..18].try_into().unwrap()) as usize;
        if bi_size < 40 || 14 + bi_size > bytes.len() || bf_off_bits > bytes.len() {
            return Err(format!("BMP '{label}' has an invalid BITMAPINFOHEADER"));
        }
        let bi_width = i32::from_le_bytes(bytes[18..22].try_into().unwrap());
        let bi_height = i32::from_le_bytes(bytes[22..26].try_into().unwrap());
        if bi_width <= 0 || bi_height == 0 {
            return Err(format!("BMP '{label}' has invalid dimensions {bi_width}x{bi_height}"));
        }
        let w = bi_width as u32;
        let h = bi_height.unsigned_abs();
        if w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
            return Err(format!("BMP '{label}' dimensions {w}x{h} exceed maximum {MAX_IMAGE_DIM}"));
        }
        return Ok((w, h, bytes.to_vec()));
    }

    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let pixmap = Pixmap::decode_png(bytes)
            .map_err(|e| format!("failed to decode PNG '{label}': {e}"))?;
        let (w, h) = (pixmap.width(), pixmap.height());
        if w == 0 || h == 0 || w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
            return Err(format!("PNG '{label}' has unsupported dimensions {w}x{h}"));
        }
        return Ok((w, h, pixmap_to_bmp24(&pixmap)));
    }

    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let (w, h) = jpeg_dimensions(bytes).map_err(|e| format!("failed to parse JPEG '{label}': {e}"))?;
        if w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
            return Err(format!("JPEG '{label}' dimensions {w}x{h} exceed maximum {MAX_IMAGE_DIM}"));
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}"><image href="data:image/jpeg;base64,{b64}" width="{w}" height="{h}" preserveAspectRatio="none"/></svg>"#
        );
        let tree = Tree::from_str(&svg, &Options::default())
            .map_err(|e| format!("failed to decode JPEG '{label}': {e}"))?;
        let mut pixmap = Pixmap::new(w, h)
            .ok_or_else(|| format!("failed to allocate {w}x{h} raster buffer for JPEG '{label}'"))?;
        resvg::render(&tree, Transform::default(), &mut pixmap.as_mut());
        // Verify usvg actually decoded the JPEG (if decoding silently failed, every pixel stays alpha=0).
        if !pixmap.pixels().iter().any(|p| p.alpha() > 0) {
            return Err(format!("failed to decode JPEG pixel data for '{label}'"));
        }
        return Ok((w, h, pixmap_to_bmp24(&pixmap)));
    }

    Err(format!("unsupported image format for '{label}': expected PNG, JPEG, or BMP"))
}

/// Builds a valid Vijeo 6.3 `Image` (`GUID_IMAGE`, `Bitmap.dll` v15) `Node::Leaf` from a local
/// PNG, JPEG, or BMP file on disk.
///
/// Decodes PNG/JPEG files into a 24-bit Windows BMP (`ImagePayload::Bmp`) and embeds the payload
/// (`save_flags = 9`) matching real Vijeo 6.3 `Image` widgets so the node round-trips cleanly
/// through [`Image::parse`] and [`crate::objects::PanelObjects::parse`] and renders in `render.rs`.
/// When `width` or `height` is `None`, native image dimensions (or aspect-preserving size if only
/// one axis is specified) are used.
pub fn build_image_node_from_file(
    name: &str,
    image_path: &Path,
    x: i32,
    y: i32,
    width: Option<i32>,
    height: Option<i32>,
) -> Result<crate::objects::Node, String> {
    let clean_name = name.trim();
    if clean_name.is_empty() {
        return Err("image object name cannot be empty".into());
    }
    if let Some(w) = width {
        if w < 1 {
            return Err(format!("image width must be at least 1 (got {w})"));
        }
    }
    if let Some(h) = height {
        if h < 1 {
            return Err(format!("image height must be at least 1 (got {h})"));
        }
    }
    let raw = std::fs::read(image_path)
        .map_err(|e| format!("failed to read image '{}': {e}", image_path.display()))?;
    let label = image_path.display().to_string();
    let (native_w, native_h, bmp) = decode_image_bytes_to_bmp(&raw, &label)?;

    let (w, h) = match (width, height) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, (((w as i64) * (native_h as i64)) / (native_w as i64)).max(1) as i32),
        (None, Some(h)) => ((((h as i64) * (native_w as i64)) / (native_h as i64)).max(1) as i32, h),
        (None, None) => (native_w as i32, native_h as i32),
    };

    let img = Image {
        version: 15,
        original_path: label,
        trans_flags: 0,
        mode_flags: 0x19, // Stretch (observed on corpus BMPs in Packaging_TempCtrl_HW_M221.vdz)
        format_flags: 0x84, // BMP
        extra_flags: 0x0C, // BMP
        reserved: 0,
        color_depth: 8,
        transparent_color: Color(0x007B_08FF),
        save_flags: 9, // Embedded payload (bit 0 = 1)
        payload: ImagePayload::Bmp(bmp),
        tail_flags: 0,
        tail_byte: 0,
        emf_transparent_color: Color(0),
    };
    let class_data = img.write();
    // Verify exact round-trip before building the Node.
    let parsed = Image::parse(&class_data)
        .map_err(|e| format!("internal verification failed for Image class_data: {e}"))?;
    if parsed != img {
        return Err("internal verification failed: Image round-trip mismatch".into());
    }

    let guid = crate::objects::guid_bytes(GUID_IMAGE)?;
    crate::objects::Node::new_leaf(
        guid,
        clean_name,
        [x, y, w, h],
        &crate::objects::EMPTY_EXTENSION,
        &class_data,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::{Clip, Node};
    use crate::widgets::action::touch::{
        popup_action, popup_position, TouchAnimation, TouchOp, TouchPanelRef, TouchPopupPosition, TouchPopupTarget,
        TouchRow, TouchSpecial, VERSION as TOUCH_VERSION,
    };
    use crate::widgets::anim::Extent;

    fn first_image(nodes: &[Node]) -> Option<&Node> {
        for n in nodes {
            if n.kind() == "Image" {
                return Some(n);
            }
            for (_, c) in n.children() {
                if let Some(found) = first_image(std::slice::from_ref(c)) {
                    return Some(found);
                }
            }
        }
        None
    }

    #[test]
    fn image_with_touch_animation_exposes_and_remaps_popup_and_panel_targets() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus/clips/Energy.bin");
        let mut img_node = if path.exists() {
            let clip = Clip::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
            first_image(&clip.objects).expect("Energy.bin should contain an Image").clone()
        } else {
            let g = crate::objects::guid_bytes(GUID_IMAGE).unwrap();
            let img = Image {
                version: 15,
                original_path: "mode_icon.bmp".into(),
                trans_flags: 0,
                mode_flags: 0x18,
                format_flags: 0x84,
                extra_flags: 0x0C,
                reserved: 0,
                color_depth: 8,
                transparent_color: Color(0),
                save_flags: 0,
                payload: ImagePayload::None,
                tail_flags: 0,
                tail_byte: 0,
                emf_transparent_color: Color(0),
            };
            Node::new_leaf(g, "ImgModo", [10, 10, 48, 48], &crate::objects::EMPTY_EXTENSION, &img.write()).unwrap()
        };

        // Attach a TouchAnimation that opens popup P10031 (centered) AND changes to panel P12.
        let ta = TouchAnimation {
            version: TOUCH_VERSION,
            extent: Extent::DEFAULT,
            reverse: false,
            touch_buzzer: true,
            output_buzzer: true,
            enable_touch: true,
            f_select_version: 2,
            rows: vec![
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::PopupPanel {
                        action: popup_action::OPEN,
                        target: TouchPopupTarget::ByPanelId(10031),
                        position: Some(TouchPopupPosition::Mode(popup_position::CENTERED)),
                    },
                    internal_id: 1,
                },
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::Special(TouchSpecial::ChangePanel(12)),
                    internal_id: 2,
                },
            ],
        };
        ta.set_on_node(&mut img_node).unwrap();

        // Image class data stays byte-exact and parseable.
        let parsed_img = Image::parse(img_node.class_data()).unwrap();
        assert_eq!(parsed_img.write(), img_node.class_data());

        // Inspection exposes both targets via touch_panel_refs AND Node::strings().
        assert_eq!(
            touch_panel_refs(&img_node),
            vec![
                TouchPanelRef { kind: "PopupOpenCentered", panel_id: 10031, is_popup: true },
                TouchPanelRef { kind: "ChangePanel", panel_id: 12, is_popup: false },
            ]
        );
        let strs = img_node.strings();
        assert!(strs.iter().any(|s| s == "touch=PopupOpen(P10031, Centered)"), "got {strs:?}");
        assert!(strs.iter().any(|s| s == "touch=ChangePanel(P12)"), "got {strs:?}");

        // Remap SET3 popup/panel IDs -> SET5 IDs.
        let mapping = std::collections::BTreeMap::from([(10031u32, 10051u32), (12, 52)]);
        assert_eq!(remap_touch_panel_ids(&mut img_node, &mapping).unwrap(), 2);
        assert_eq!(
            touch_panel_refs(&img_node),
            vec![
                TouchPanelRef { kind: "PopupOpenCentered", panel_id: 10051, is_popup: true },
                TouchPanelRef { kind: "ChangePanel", panel_id: 52, is_popup: false },
            ]
        );
        let strs_after = img_node.strings();
        assert!(strs_after.iter().any(|s| s == "touch=PopupOpen(P10051, Centered)"));
        assert!(strs_after.iter().any(|s| s == "touch=ChangePanel(P52)"));
    }

    #[test]
    fn corpus_on_disk_images_roundtrip_byte_for_byte() {
        let files = [
            r"C:\Users\Operador\Desktop\BK\EZEIZA_SET1_VJD6.3_20261110.vdz",
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz",
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Packaging_TempCtrl_HW_M221.vdz",
            concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\cosas\cosas.SwxCF"),
        ];
        fn verify_node(n: &Node, total: &mut usize) {
            if n.kind() == "Image" {
                *total += 1;
                let parsed = Image::parse(n.class_data())
                    .unwrap_or_else(|e| panic!("failed to parse on-disk Image '{}': {e}", n.name()));
                assert_eq!(
                    parsed.write(),
                    n.class_data(),
                    "byte-for-byte roundtrip failed for on-disk Image '{}'",
                    n.name()
                );
                assert!(
                    matches!(parsed.payload, ImagePayload::Managed { .. } | ImagePayload::Bmp(_) | ImagePayload::Emf { .. }),
                    "unexpected payload for '{}': {:?}",
                    n.name(),
                    parsed.payload
                );
                assert!(n.inspect().is_some(), "inspect() failed for on-disk Image '{}'", n.name());
            }
            for (_, c) in n.children() {
                verify_node(c, total);
            }
        }
        let mut any_file = false;
        let mut total = 0usize;
        for f in files {
            let p = Path::new(f);
            if !p.is_file() {
                continue;
            }
            any_file = true;
            let mut cfb = if f.ends_with(".SwxCF") {
                crate::swx::open_swx(p).unwrap()
            } else {
                crate::swx::open_vdz(p).unwrap()
            };
            for s in crate::screens::list_screens(&mut cfb, 0, false) {
                let go = format!("{}/GraphicalObject", s.dir);
                if let Some(raw) = crate::swx::stream(&mut cfb, &go) {
                    if let Ok(po) = crate::objects::PanelObjects::parse(&raw) {
                        for (_, n) in &po.objects {
                            verify_node(n, &mut total);
                        }
                    }
                }
            }
        }
        if any_file {
            assert!(total > 0, "expected at least one on-disk Image across corpus files");
        }
    }

    #[test]
    fn build_image_node_from_png_bmp_and_jpeg_files() {
        // Genuine 4x4 baseline JPEG (red RGB ~(220, 40, 20)).
        const SAMPLE_4X4_JPEG: &[u8] = &[
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x01, 0x00, 0x60,
            0x00, 0x60, 0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06, 0x07, 0x06, 0x05, 0x08,
            0x07, 0x07, 0x07, 0x09, 0x09, 0x08, 0x0A, 0x0C, 0x14, 0x0D, 0x0C, 0x0B, 0x0B, 0x0C, 0x19, 0x12,
            0x13, 0x0F, 0x14, 0x1D, 0x1A, 0x1F, 0x1E, 0x1D, 0x1A, 0x1C, 0x1C, 0x20, 0x24, 0x2E, 0x27, 0x20,
            0x22, 0x2C, 0x23, 0x1C, 0x1C, 0x28, 0x37, 0x29, 0x2C, 0x30, 0x31, 0x34, 0x34, 0x34, 0x1F, 0x27,
            0x39, 0x3D, 0x38, 0x32, 0x3C, 0x2E, 0x33, 0x34, 0x32, 0xFF, 0xDB, 0x00, 0x43, 0x01, 0x09, 0x09,
            0x09, 0x0C, 0x0B, 0x0C, 0x18, 0x0D, 0x0D, 0x18, 0x32, 0x21, 0x1C, 0x21, 0x32, 0x32, 0x32, 0x32,
            0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
            0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
            0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0xFF, 0xC0,
            0x00, 0x11, 0x08, 0x00, 0x04, 0x00, 0x04, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11,
            0x01, 0xFF, 0xC4, 0x00, 0x1F, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09,
            0x0A, 0x0B, 0xFF, 0xC4, 0x00, 0xB5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05,
            0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7D, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21,
            0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xA1, 0x08, 0x23,
            0x42, 0xB1, 0xC1, 0x15, 0x52, 0xD1, 0xF0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0A, 0x16, 0x17,
            0x18, 0x19, 0x1A, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A,
            0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A,
            0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A,
            0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
            0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7,
            0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5,
            0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE1, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF1,
            0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9, 0xFA, 0xFF, 0xC4, 0x00, 0x1F, 0x01, 0x00, 0x03,
            0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
            0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0xFF, 0xC4, 0x00, 0xB5, 0x11, 0x00,
            0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00,
            0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13,
            0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xA1, 0xB1, 0xC1, 0x09, 0x23, 0x33, 0x52, 0xF0, 0x15,
            0x62, 0x72, 0xD1, 0x0A, 0x16, 0x24, 0x34, 0xE1, 0x25, 0xF1, 0x17, 0x18, 0x19, 0x1A, 0x26, 0x27,
            0x28, 0x29, 0x2A, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
            0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
            0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88,
            0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6,
            0xA7, 0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4,
            0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE2,
            0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9,
            0xFA, 0xFF, 0xDA, 0x00, 0x0C, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3F, 0x00, 0xE6,
            0xE8, 0xA2, 0x8A, 0xF9, 0xB3, 0xF5, 0x23, 0xFF, 0xD9,
        ];

        let dir = std::env::temp_dir().join(format!("vijeo_img_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        // 1. PNG (16x8 solid blue)
        let mut pm = Pixmap::new(16, 8).unwrap();
        pm.fill(resvg::tiny_skia::Color::from_rgba8(10, 80, 220, 255));
        let png_path = dir.join("logo_test.png");
        std::fs::write(&png_path, pm.encode_png().unwrap()).unwrap();

        let png_node = build_image_node_from_file("ImgLogo", &png_path, 20, 30, None, None).unwrap();
        assert_eq!(png_node.kind(), "Image");
        assert_eq!(png_node.name(), "ImgLogo");
        assert_eq!(png_node.rect(), [20, 30, 35, 37]);
        let parsed = Image::parse(png_node.class_data()).unwrap();
        assert_eq!(parsed.resource_name(), "logo_test.png");
        assert_eq!(parsed.save_flags, 9);
        match &parsed.payload {
            ImagePayload::Bmp(b) => {
                assert!(b.starts_with(b"BM"));
                assert_eq!(i32::from_le_bytes(b[18..22].try_into().unwrap()), 16);
                assert_eq!(i32::from_le_bytes(b[22..26].try_into().unwrap()), 8);
                // Check first pixel BGR = (220, 80, 10)
                assert_eq!(&b[54..57], &[220, 80, 10]);
            }
            other => panic!("expected Bmp payload, got {other:?}"),
        }

        // Aspect-preserving single-axis resize (16x8 -> width=64 => height=32)
        let scaled = build_image_node_from_file("ImgScaled", &png_path, 0, 0, Some(64), None).unwrap();
        assert_eq!(scaled.rect(), [0, 0, 63, 31]);

        // 2. BMP (direct)
        let bmp_bytes = pixmap_to_bmp24(&pm);
        let bmp_path = dir.join("direct.bmp");
        std::fs::write(&bmp_path, &bmp_bytes).unwrap();
        let bmp_node = build_image_node_from_file("ImgBmp", &bmp_path, 5, 10, Some(40), Some(20)).unwrap();
        assert_eq!(bmp_node.rect(), [5, 10, 44, 29]);
        let parsed_bmp = Image::parse(bmp_node.class_data()).unwrap();
        assert_eq!(parsed_bmp.payload, ImagePayload::Bmp(bmp_bytes));

        // 3. JPEG
        let jpg_path = dir.join("photo.jpg");
        std::fs::write(&jpg_path, SAMPLE_4X4_JPEG).unwrap();
        let jpg_node = build_image_node_from_file("ImgJpg", &jpg_path, 10, 10, Some(32), Some(24)).unwrap();
        assert_eq!(jpg_node.rect(), [10, 10, 41, 33]);
        let parsed_jpg = Image::parse(jpg_node.class_data()).unwrap();
        assert_eq!(parsed_jpg.payload.format_name(), "BMP");
        match &parsed_jpg.payload {
            ImagePayload::Bmp(b) => {
                assert_eq!(i32::from_le_bytes(b[18..22].try_into().unwrap()), 4);
                assert_eq!(i32::from_le_bytes(b[22..26].try_into().unwrap()), 4);
                // Decoded red pixel (BGR): R should be high (>180), B/G low (<80).
                assert!(b[56] > 180 && b[55] < 80 && b[54] < 80, "unexpected JPEG BGR {:?}", &b[54..57]);
            }
            other => panic!("expected Bmp payload for JPEG, got {other:?}"),
        }

        // 4. PanelObjects round-trip
        let po = crate::objects::PanelObjects {
            version: 2,
            objects: vec![([0u8; 16], png_node), ([0u8; 16], bmp_node), ([0u8; 16], jpg_node)],
            footer: vec![0, 0, 0, 0, 0],
        };
        let stream = po.stream();
        let po2 = crate::objects::PanelObjects::parse(&stream).unwrap();
        assert_eq!(po2.objects.len(), 3);
        for (_, n) in &po2.objects {
            assert_eq!(n.kind(), "Image");
            Image::parse(n.class_data()).unwrap();
            assert!(n.inspect().is_some());
        }

        // 5. Error cases
        let bad_path = dir.join("bad.txt");
        std::fs::write(&bad_path, b"not an image").unwrap();
        assert!(build_image_node_from_file("Bad", &bad_path, 0, 0, None, None).is_err());
        assert!(build_image_node_from_file("", &png_path, 0, 0, None, None).is_err());
        assert!(build_image_node_from_file("ZeroW", &png_path, 0, 0, Some(0), None).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
