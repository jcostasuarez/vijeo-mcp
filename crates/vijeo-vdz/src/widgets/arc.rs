//! Arc (`Arc`, version 3, XML `<Arc>`): elliptical arc defined by the common header bounding rect,
//! start and end angles in radians, line color/width/style, blink, and line gradient.
//!
//! Verified byte-for-byte against `docs/reference/vd-6.3/corpus/analogicalarm/analogicalarm.SwxCF`.
#![allow(dead_code)]

use super::bin::{Reader, Writer, R};
use super::shapes::{Blink, Color, Gradient};

/// Class GUID for Arc.
pub const GUID_ARC: &str = "{94122865-3DE8-4419-9FC8-FDBFC6AD2092}";

/// Class data for an `Arc` (version 1..=3).
#[derive(Debug, Clone, PartialEq)]
pub struct Arc {
    pub version: u32,
    /// Line color (COLORREF `0x00BBGGRR`).
    pub line_color: Color,
    /// Background color of the line pattern.
    pub back_color: Color,
    pub line_blink: Blink,
    pub back_blink: Blink,
    /// Line width in pixels.
    pub line_width: f64,
    /// Line style (0 = solid, ...).
    pub line_style: u32,
    /// Start angle in radians.
    pub start_angle: f64,
    /// End angle in radians.
    pub end_angle: f64,
    /// Background transparency flag.
    pub back_trans: u32,
    /// Line transparency / direction flag (`0xFFFF_FFFF` observed in v3).
    pub line_trans: u32,
    pub reserved1: u32,
    pub reserved2: u32,
    /// Line gradient (present in version >= 2).
    pub line_gradient: Option<Gradient>,
}

impl Arc {
    pub fn parse(b: &[u8]) -> R<Arc> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version == 0 || version > 3 {
            return Err(format!("Arc: unsupported version {version}"));
        }
        let line_color = Color(r.u32()?);
        let back_color = Color(r.u32()?);
        let line_blink = Blink::from_u16(r.u16()?);
        let back_blink = Blink::from_u16(r.u16()?);
        let line_width = r.f64()?;
        let line_style = r.u32()?;
        let start_angle = r.f64()?;
        let end_angle = r.f64()?;
        let back_trans = r.u32()?;
        let line_trans = r.u32()?;
        let reserved1 = r.u32()?;
        let reserved2 = r.u32()?;
        let line_gradient = if version >= 2 { Some(Gradient::parse(&mut r)?) } else { None };
        if r.left() != 0 {
            return Err(format!("Arc: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(Arc {
            version,
            line_color,
            back_color,
            line_blink,
            back_blink,
            line_width,
            line_style,
            start_angle,
            end_angle,
            back_trans,
            line_trans,
            reserved1,
            reserved2,
            line_gradient,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u32(self.line_color.0);
        w.u32(self.back_color.0);
        w.u16(self.line_blink.to_u16());
        w.u16(self.back_blink.to_u16());
        w.f64(self.line_width);
        w.u32(self.line_style);
        w.f64(self.start_angle);
        w.f64(self.end_angle);
        w.u32(self.back_trans);
        w.u32(self.line_trans);
        w.u32(self.reserved1);
        w.u32(self.reserved2);
        if self.version >= 2 {
            self.line_gradient.clone().unwrap_or_else(|| Gradient::plain(0x02FF_FFFF)).write(&mut w);
        }
        w.o
    }

    /// Start angle in degrees.
    pub fn start_angle_deg(&self) -> f64 {
        self.start_angle.to_degrees()
    }

    /// End angle in degrees.
    pub fn end_angle_deg(&self) -> f64 {
        self.end_angle.to_degrees()
    }

    /// Angular sweep (`end_angle - start_angle`) in degrees.
    pub fn sweep_angle_deg(&self) -> f64 {
        (self.end_angle - self.start_angle).to_degrees()
    }

    /// Default arc (1 px white line, 0°..180°).
    pub fn default_arc() -> Arc {
        Arc {
            version: 3,
            line_color: Color::WHITE,
            back_color: Color::BLACK,
            line_blink: Blink::None,
            back_blink: Blink::None,
            line_width: 1.0,
            line_style: 0,
            start_angle: 0.0,
            end_angle: std::f64::consts::PI,
            back_trans: 0,
            line_trans: u32::MAX,
            reserved1: 0,
            reserved2: 0,
            line_gradient: Some(Gradient::plain(0x02FF_FFFF)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::PanelObjects;
    use std::io::Read;

    #[test]
    fn roundtrip_default_arc() {
        let a = Arc::default_arc();
        let raw = a.write();
        assert_eq!(raw.len(), 68);
        let back = Arc::parse(&raw).unwrap();
        assert_eq!(back, a);
        assert!((back.sweep_angle_deg() - 180.0).abs() < 1e-9);
    }

    #[test]
    fn roundtrip_corpus_analogicalarm_arc() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus/analogicalarm/analogicalarm.SwxCF");
        if !path.exists() {
            return;
        }
        let buf = std::fs::read(&path).unwrap();
        let mut cfb = cfb::CompoundFile::open(std::io::Cursor::new(buf)).unwrap();
        let mut go = Vec::new();
        cfb.open_stream("/Targets/Target 1/Component 1/WindowList/BasePanelsList/Panel0/GraphicalObject")
            .unwrap()
            .read_to_end(&mut go)
            .unwrap();
        let panel = PanelObjects::parse(&go).unwrap();
        let (_, node) = panel.objects.iter().find(|(_, n)| n.kind() == "Arc").expect("Arc01");
        assert_eq!(node.guid(), GUID_ARC);
        let arc = Arc::parse(node.class_data()).unwrap();
        assert_eq!(arc.write(), node.class_data(), "Arc byte-for-byte roundtrip");
        assert_eq!(arc.version, 3);
        assert_eq!(arc.line_color, Color::WHITE);
        assert_eq!(arc.line_width, 1.0);
        assert!((arc.start_angle_deg() - 62.978).abs() < 0.01);
        assert!((arc.end_angle_deg() - 258.297).abs() < 0.01);
    }
}
