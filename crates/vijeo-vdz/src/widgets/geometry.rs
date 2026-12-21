//! Geometric shape widgets (following the common header and `0x1CED50DA` marker):
//!
//! - [`Dot`] (`Dot.dll`, v1): single point with `(x, y)`, color, blink, and pixel size.
//! - [`Pie`] (`Pie.dll`, v1..=3): filled elliptical sector with start/end angles and fill/line gradients.
//! - [`SymPolygon`] (`sympolygon.dll`, v1..=3): regular/star polygon with `num_sides`, `shape_flag`, and rotation `angle`.
//! - [`BezierCurve`] (`BezierCurve.dll`, v1..=2): cubic/poly Bezier curve with `(f64, f64)` control points and line gradient.
//! - [`Scale`] (`Scale.dll`, v1): linear or circular tick scale with divisions, sub-divisions, start/end angles, and orientation.
//!
//! Every struct round-trips byte-for-byte (`parse` -> `write` reproduces identical bytes) and is
//! verified against the Vijeo-Designer 6.2 SP9 sample projects (`Scale` ×75, `SymPolygon` ×44,
//! `BezierCurve` ×28, `Pie` ×23, `Dot` ×8).

use super::bin::{Reader, Writer, R};
use super::shapes::{Blink, Color, Gradient};

pub const GUID_DOT: &str = "{975F1095-4FAF-4F39-9E70-3AF003F4AC52}";
pub const GUID_PIE: &str = "{C0E3BF5B-3D58-4D95-86B1-570E00856691}";
pub const GUID_SYM_POLYGON: &str = "{40DCF99F-4F72-4324-9579-1CCC57F811FA}";
pub const GUID_BEZIER_CURVE: &str = "{C3E49131-12E1-4B0B-B800-16EB9D8115F7}";
pub const GUID_SCALE: &str = "{14A49847-15B6-4EEE-A41D-A4D5C716C886}";
pub const GUID_SCALE_LEGACY: &str = "{25806192-B36E-11D1-956F-008029E62139}";

// ---------------------------------------------------------------------------------------------------------
// Dot (`Dot.dll`, v1)
// ---------------------------------------------------------------------------------------------------------

/// Class data for a `Dot` widget (`Dot.dll`, version 1).
#[derive(Debug, Clone, PartialEq)]
pub struct Dot {
    pub version: u32,
    pub x: f64,
    pub y: f64,
    pub color: Color,
    pub blink: Blink,
    pub size: u32,
    pub color_trans: u32,
    /// Trailing `u32 count | count × u32` (`0` in standard Save; read loop in `Dot.dll::Load`).
    pub extra: Vec<u32>,
}

impl Dot {
    pub fn parse(b: &[u8]) -> R<Dot> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version != 1 {
            return Err(format!("Dot: unsupported version {version}"));
        }
        let x = r.f64()?;
        let y = r.f64()?;
        let color = Color(r.u32()?);
        let blink = Blink::from_u16(r.u16()?);
        let size = r.u32()?;
        let color_trans = r.u32()?;
        let extra_count = r.u32()? as usize;
        if extra_count > 1024 {
            return Err(format!("Dot: implausible extra_count {extra_count}"));
        }
        let mut extra = Vec::with_capacity(extra_count);
        for _ in 0..extra_count {
            extra.push(r.u32()?);
        }
        if r.left() != 0 {
            return Err(format!("Dot: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(Dot { version, x, y, color, blink, size, color_trans, extra })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.f64(self.x);
        w.f64(self.y);
        w.u32(self.color.0);
        w.u16(self.blink.to_u16());
        w.u32(self.size);
        w.u32(self.color_trans);
        w.u32(self.extra.len() as u32);
        for &v in &self.extra {
            w.u32(v);
        }
        w.o
    }
}

// ---------------------------------------------------------------------------------------------------------
// Pie (`Pie.dll`, v1..=3)
// ---------------------------------------------------------------------------------------------------------

/// Class data for a `Pie` widget (`Pie.dll`, version 1..=3).
#[derive(Debug, Clone, PartialEq)]
pub struct Pie {
    pub version: u32,
    pub fill_color: Color,
    pub line_color: Color,
    pub back_color: Color,
    pub fill_blink: Blink,
    pub line_blink: Blink,
    pub back_blink: Blink,
    pub line_width: f64,
    pub line_style: u32,
    pub pattern: u16,
    /// Start angle in radians.
    pub start_angle: f64,
    /// End angle in radians.
    pub end_angle: f64,
    pub back_trans: u32,
    pub fill_trans: u32,
    pub line_trans: u32,
    pub reserved: u32,
    /// Present when `version >= 2`.
    pub fill_gradient: Option<Gradient>,
    /// Present when `version >= 2`.
    pub line_gradient: Option<Gradient>,
}

impl Pie {
    pub fn parse(b: &[u8]) -> R<Pie> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version == 0 || version > 3 {
            return Err(format!("Pie: unsupported version {version}"));
        }
        let fill_color = Color(r.u32()?);
        let line_color = Color(r.u32()?);
        let back_color = Color(r.u32()?);
        let fill_blink = Blink::from_u16(r.u16()?);
        let line_blink = Blink::from_u16(r.u16()?);
        let back_blink = Blink::from_u16(r.u16()?);
        let line_width = r.f64()?;
        let line_style = r.u32()?;
        let pattern = r.u16()?;
        let start_angle = r.f64()?;
        let end_angle = r.f64()?;
        let back_trans = r.u32()?;
        let fill_trans = r.u32()?;
        let line_trans = r.u32()?;
        let reserved = r.u32()?;
        let (fill_gradient, line_gradient) = if version >= 2 {
            (Some(Gradient::parse(&mut r)?), Some(Gradient::parse(&mut r)?))
        } else {
            (None, None)
        };
        if r.left() != 0 {
            return Err(format!("Pie: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(Pie {
            version,
            fill_color,
            line_color,
            back_color,
            fill_blink,
            line_blink,
            back_blink,
            line_width,
            line_style,
            pattern,
            start_angle,
            end_angle,
            back_trans,
            fill_trans,
            line_trans,
            reserved,
            fill_gradient,
            line_gradient,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u32(self.fill_color.0);
        w.u32(self.line_color.0);
        w.u32(self.back_color.0);
        w.u16(self.fill_blink.to_u16());
        w.u16(self.line_blink.to_u16());
        w.u16(self.back_blink.to_u16());
        w.f64(self.line_width);
        w.u32(self.line_style);
        w.u16(self.pattern);
        w.f64(self.start_angle);
        w.f64(self.end_angle);
        w.u32(self.back_trans);
        w.u32(self.fill_trans);
        w.u32(self.line_trans);
        w.u32(self.reserved);
        if self.version >= 2 {
            self.fill_gradient.clone().unwrap_or_else(|| Gradient::plain(0x02FF_0000)).write(&mut w);
            self.line_gradient.clone().unwrap_or_else(|| Gradient::plain(0x02FF_FFFF)).write(&mut w);
        }
        w.o
    }

    pub fn start_angle_deg(&self) -> f64 {
        self.start_angle.to_degrees()
    }

    pub fn end_angle_deg(&self) -> f64 {
        self.end_angle.to_degrees()
    }
}

// ---------------------------------------------------------------------------------------------------------
// SymPolygon (`sympolygon.dll`, v1..=3)
// ---------------------------------------------------------------------------------------------------------

/// Class data for a regular/symmetric polygon (`sympolygon.dll`, `CSymPoly`, version 1..=3).
#[derive(Debug, Clone, PartialEq)]
pub struct SymPolygon {
    pub version: u32,
    pub fill_color: Color,
    pub line_color: Color,
    pub back_color: Color,
    pub fill_blink: Blink,
    pub line_blink: Blink,
    pub back_blink: Blink,
    pub line_width: f64,
    pub line_style: u32,
    pub pattern: u16,
    pub back_trans: u32,
    pub fill_trans: u32,
    pub line_trans: u32,
    /// Number of sides (e.g. `5.0` for a pentagon, `6.0` for a hexagon).
    pub num_sides: f64,
    /// Shape mode flag (`0` = regular polygon, `1` = star; inverted in legacy version < 2).
    pub shape_flag: u16,
    /// Rotation angle in radians.
    pub angle: f64,
    pub reserved: u32,
    /// Present when `version >= 3`.
    pub fill_gradient: Option<Gradient>,
    /// Present when `version >= 3`.
    pub line_gradient: Option<Gradient>,
}

impl SymPolygon {
    pub fn parse(b: &[u8]) -> R<SymPolygon> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version == 0 || version > 3 {
            return Err(format!("SymPolygon: unsupported version {version}"));
        }
        let fill_color = Color(r.u32()?);
        let line_color = Color(r.u32()?);
        let back_color = Color(r.u32()?);
        let fill_blink = Blink::from_u16(r.u16()?);
        let line_blink = Blink::from_u16(r.u16()?);
        let back_blink = Blink::from_u16(r.u16()?);
        let line_width = r.f64()?;
        let line_style = r.u32()?;
        let pattern = r.u16()?;
        let back_trans = r.u32()?;
        let fill_trans = r.u32()?;
        let line_trans = r.u32()?;
        let num_sides = r.f64()?;
        let shape_flag = r.u16()?;
        let angle = r.f64()?;
        let reserved = r.u32()?;
        let (fill_gradient, line_gradient) = if version >= 3 {
            (Some(Gradient::parse(&mut r)?), Some(Gradient::parse(&mut r)?))
        } else {
            (None, None)
        };
        if r.left() != 0 {
            return Err(format!("SymPolygon: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(SymPolygon {
            version,
            fill_color,
            line_color,
            back_color,
            fill_blink,
            line_blink,
            back_blink,
            line_width,
            line_style,
            pattern,
            back_trans,
            fill_trans,
            line_trans,
            num_sides,
            shape_flag,
            angle,
            reserved,
            fill_gradient,
            line_gradient,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u32(self.fill_color.0);
        w.u32(self.line_color.0);
        w.u32(self.back_color.0);
        w.u16(self.fill_blink.to_u16());
        w.u16(self.line_blink.to_u16());
        w.u16(self.back_blink.to_u16());
        w.f64(self.line_width);
        w.u32(self.line_style);
        w.u16(self.pattern);
        w.u32(self.back_trans);
        w.u32(self.fill_trans);
        w.u32(self.line_trans);
        w.f64(self.num_sides);
        w.u16(self.shape_flag);
        w.f64(self.angle);
        w.u32(self.reserved);
        if self.version >= 3 {
            self.fill_gradient.clone().unwrap_or_else(|| Gradient::plain(0x02FF_0000)).write(&mut w);
            self.line_gradient.clone().unwrap_or_else(|| Gradient::plain(0x02FF_FFFF)).write(&mut w);
        }
        w.o
    }
}

// ---------------------------------------------------------------------------------------------------------
// BezierCurve (`BezierCurve.dll`, v1..=2)
// ---------------------------------------------------------------------------------------------------------

/// Class data for a `BezierCurve` widget (`BezierCurve.dll`, version 1..=2).
#[derive(Debug, Clone, PartialEq)]
pub struct BezierCurve {
    pub version: u32,
    pub line_color: Color,
    pub back_color: Color,
    pub line_blink: Blink,
    pub back_blink: Blink,
    pub line_width: f64,
    pub line_style: u32,
    pub back_trans: u32,
    pub line_trans: u32,
    /// Control points `(x, y)` in panel pixels.
    pub points: Vec<(f64, f64)>,
    pub reserved: u32,
    /// Line shading style (present when `version >= 2`; same 2-byte field as `Line` / `Polyline`).
    pub shading: Option<i16>,
}

impl BezierCurve {
    pub fn parse(b: &[u8]) -> R<BezierCurve> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version == 0 || version > 2 {
            return Err(format!("BezierCurve: unsupported version {version}"));
        }
        let line_color = Color(r.u32()?);
        let back_color = Color(r.u32()?);
        let line_blink = Blink::from_u16(r.u16()?);
        let back_blink = Blink::from_u16(r.u16()?);
        let line_width = r.f64()?;
        let line_style = r.u32()?;
        let num_points = r.u16()? as usize;
        let back_trans = r.u32()?;
        let line_trans = r.u32()?;
        let mut points = Vec::with_capacity(num_points);
        for _ in 0..num_points {
            let x = r.f64()?;
            let y = r.f64()?;
            points.push((x, y));
        }
        let reserved = r.u32()?;
        let shading = if version >= 2 { Some(r.i16()?) } else { None };
        if r.left() != 0 {
            return Err(format!("BezierCurve: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(BezierCurve {
            version,
            line_color,
            back_color,
            line_blink,
            back_blink,
            line_width,
            line_style,
            back_trans,
            line_trans,
            points,
            reserved,
            shading,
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
        w.u16(self.points.len() as u16);
        w.u32(self.back_trans);
        w.u32(self.line_trans);
        for &(x, y) in &self.points {
            w.f64(x);
            w.f64(y);
        }
        w.u32(self.reserved);
        if self.version >= 2 {
            w.i16(self.shading.unwrap_or(0));
        }
        w.o
    }
}

// ---------------------------------------------------------------------------------------------------------
// Scale (`Scale.dll`, v1)
// ---------------------------------------------------------------------------------------------------------

/// Class data for a `Scale` tick-marks widget (`Scale.dll`, version 1).
#[derive(Debug, Clone, PartialEq)]
pub struct Scale {
    pub version: u32,
    pub line_color: Color,
    pub back_color: Color,
    pub line_blink: Blink,
    pub back_blink: Blink,
    pub line_width: f64,
    pub line_style: u32,
    pub num_divisions: u32,
    pub sub_divisions: f64,
    /// Start angle in radians (circular scales).
    pub start_angle: f64,
    /// End angle in radians (circular scales).
    pub end_angle: f64,
    /// Orientation / direction enum (`0..=4`).
    pub orientation: u32,
    pub back_trans: u32,
    pub line_trans: u32,
    pub reserved: u32,
}

impl Scale {
    pub fn parse(b: &[u8]) -> R<Scale> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version != 1 {
            return Err(format!("Scale: unsupported version {version}"));
        }
        let line_color = Color(r.u32()?);
        let back_color = Color(r.u32()?);
        let line_blink = Blink::from_u16(r.u16()?);
        let back_blink = Blink::from_u16(r.u16()?);
        let line_width = r.f64()?;
        let line_style = r.u32()?;
        let num_divisions = r.u32()?;
        let sub_divisions = r.f64()?;
        let start_angle = r.f64()?;
        let end_angle = r.f64()?;
        let orientation = r.u32()?;
        let back_trans = r.u32()?;
        let line_trans = r.u32()?;
        let reserved = r.u32()?;
        if r.left() != 0 {
            return Err(format!("Scale: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(Scale {
            version,
            line_color,
            back_color,
            line_blink,
            back_blink,
            line_width,
            line_style,
            num_divisions,
            sub_divisions,
            start_angle,
            end_angle,
            orientation,
            back_trans,
            line_trans,
            reserved,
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
        w.u32(self.num_divisions);
        w.f64(self.sub_divisions);
        w.f64(self.start_angle);
        w.f64(self.end_angle);
        w.u32(self.orientation);
        w.u32(self.back_trans);
        w.u32(self.line_trans);
        w.u32(self.reserved);
        w.o
    }
}
