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
}
