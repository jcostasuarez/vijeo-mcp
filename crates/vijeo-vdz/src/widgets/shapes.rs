//! Class data (following the common header and 0x1CED50DA marker) for basic shapes in
//! Vijeo-Designer 6.3: Text (`TextObject.dll`, v11), Rectangle (`RoundRect.dll`, v2), Line (`LineObject.dll`, v2),
//! Ellipse/Circle (`CircObject.dll`, v2), Polyline (`PolyLine.dll`, v3), and Polygon (`Polygon.dll`, v3).
//! Uses only std + `bin.rs` (Reader/Writer). Grammar and sources in NOTAS.md.
//!
//! All structs roundtrip byte-for-byte (`parse` → `write` produces identical bytes) and provide a
//! `default_*` constructor for creating new objects with the most common corpus defaults.
#![allow(dead_code)]

use super::bin::{Reader, Writer, R};

// ---------------------------------------------------------------------------------------------------------
// Class GUIDs (as stored in the stream, before the common header)
// ---------------------------------------------------------------------------------------------------------

pub const GUID_TEXT: &str = "{CFD4B0CC-678F-4F78-980C-24C14CBE68E1}";
pub const GUID_RECTANGLE: &str = "{3BE64A91-D329-4653-9891-AA4EE97464C2}";
pub const GUID_LINE: &str = "{78914787-36A8-4096-9256-DF9BD6C180AA}";
pub const GUID_ELLIPSE: &str = "{22A41009-62E3-4612-B997-032976965397}";
pub const GUID_POLYLINE: &str = "{8CCD8CE7-3AC7-447A-BF36-C3A7A9FA73F1}";
pub const GUID_POLYGON: &str = "{8FDB4A8B-C40F-4336-A1EA-BFDA2A4545B7}";

// ---------------------------------------------------------------------------------------------------------
// Common types
// ---------------------------------------------------------------------------------------------------------

/// Transparency bit on a color (in the COLORREF itself and in XML, e.g. `BackColor="08000000"`).
pub const TRANSPARENT_BIT: u32 = 0x0800_0000;

/// Color as stored by Vijeo: Windows COLORREF `0x00BBGGRR` (R in low byte), plus flags in the
/// high byte: 0x08 = transparent; 0x02 (PALETTERGB) appears in gradient colors.
/// XML writes it as uppercase hex (`"A4A09F"` = R 0x9F, G 0xA0, B 0xA4) with an even number of
/// digits (`"00"`, `"FF00"`, `"0A9902"`, `"08000000"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Color(pub u32);

impl Color {
    pub const BLACK: Color = Color(0);
    pub const WHITE: Color = Color(0x00FF_FFFF);
    pub fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color(r as u32 | (g as u32) << 8 | (b as u32) << 16)
    }
    /// Transparent color (what Vijeo stores for "no fill": `08000000`).
    pub fn transparent() -> Color {
        Color(TRANSPARENT_BIT)
    }
    pub fn r(self) -> u8 {
        self.0 as u8
    }
    pub fn g(self) -> u8 {
        (self.0 >> 8) as u8
    }
    pub fn b(self) -> u8 {
        (self.0 >> 16) as u8
    }
    pub fn is_transparent(self) -> bool {
        self.0 & TRANSPARENT_BIT != 0
    }
    /// Parses from an XML attribute (`"A4A09F"`, `"08000000"`).
    pub fn from_xml(s: &str) -> R<Color> {
        u32::from_str_radix(s, 16).map(Color).map_err(|_| format!("invalid color: {s:?}"))
    }
    /// Formats as Vijeo XML (with the transparency bit set if `trans != 0`).
    pub fn to_xml(self, trans: u32) -> String {
        let v = if trans != 0 { self.0 | TRANSPARENT_BIT } else { self.0 };
        let s = format!("{v:X}");
        if s.len() % 2 == 1 {
            format!("0{s}")
        } else {
            s
        }
    }
}

/// Blink mode (`g_blinkMap` in HMIManagers): None 0, Fast 1, Mid 2, Slow 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Blink {
    #[default]
    None,
    Fast,
    Mid,
    Slow,
    Other(u16),
}

impl Blink {
    pub fn from_u16(v: u16) -> Blink {
        match v {
            0 => Blink::None,
            1 => Blink::Fast,
            2 => Blink::Mid,
            3 => Blink::Slow,
            o => Blink::Other(o),
        }
    }
    pub fn to_u16(self) -> u16 {
        match self {
            Blink::None => 0,
            Blink::Fast => 1,
            Blink::Mid => 2,
            Blink::Slow => 3,
            Blink::Other(o) => o,
        }
    }
    pub fn xml(self) -> String {
        match self {
            Blink::None => "None".into(),
            Blink::Fast => "Fast".into(),
            Blink::Mid => "Mid".into(),
            Blink::Slow => "Slow".into(),
            Blink::Other(o) => o.to_string(),
        }
    }
}

/// Color gradient (fill, line, or text): shading style (`eShadingStyle`; 0 = solid) and
/// additional colors (the first entry in the internal list is the object's own color and is not serialized).
/// Serialized as: i16 style, u16 n, n × u32 color.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Gradient {
    pub style: i16,
    pub colors: Vec<Color>,
}

impl Gradient {
    /// What Vijeo writes on an object without a gradient: style 0 and one extra color (0x02FF0000 for fill,
    /// 0x02FFFFFF for line and text).
    pub fn plain(extra: u32) -> Gradient {
        Gradient { style: 0, colors: vec![Color(extra)] }
    }
    pub fn parse(r: &mut Reader) -> R<Gradient> {
        let style = r.i16()?;
        let n = r.u16()? as usize;
        let mut colors = Vec::with_capacity(n);
        for _ in 0..n {
            colors.push(Color(r.u32()?));
        }
        Ok(Gradient { style, colors })
    }
    pub fn write(&self, w: &mut Writer) {
        w.i16(self.style);
        w.u16(self.colors.len() as u16);
        for c in &self.colors {
            w.u32(c.0);
        }
    }
}

/// BSTR distinguishing null (u32 0) from the empty string (u32 2 + NUL).
fn rd_bstr(r: &mut Reader) -> R<Option<String>> {
    let at = r.p;
    let n = r.u32()?;
    if n == 0 {
        return Ok(None);
    }
    r.p = at;
    r.bstr().map(Some)
}

fn wr_bstr(w: &mut Writer, s: &Option<String>) {
    match s {
        None => w.u32(0),
        Some(s) => w.bstr(s),
    }
}

fn end(r: &Reader, what: &str) -> R<()> {
    if r.left() != 0 {
        return Err(format!("{what}: {} trailing bytes at {:#x}", r.left(), r.p));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// Rectangle (RoundRect.dll, CRoundRectObject, version 2)
// ---------------------------------------------------------------------------------------------------------

/// Rectangle corner shape (`g_rectShapeMap`): Normal 0, Rounded 1, Cut (chamfer) 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecShape {
    #[default]
    Normal,
    Rounded,
    Cut,
    Other(u16),
}

impl RecShape {
    pub fn from_u16(v: u16) -> RecShape {
        match v {
            0 => RecShape::Normal,
            1 => RecShape::Rounded,
            2 => RecShape::Cut,
            o => RecShape::Other(o),
        }
    }
    pub fn to_u16(self) -> u16 {
        match self {
            RecShape::Normal => 0,
            RecShape::Rounded => 1,
            RecShape::Cut => 2,
            RecShape::Other(o) => o,
        }
    }
    pub fn xml(self) -> String {
        match self {
            RecShape::Normal => "Normal".into(),
            RecShape::Rounded => "Rounded".into(),
            RecShape::Cut => "Cut".into(),
            RecShape::Other(o) => o.to_string(),
        }
    }
}

/// Rectangle (XML `<Rectangle>`, `<Style BackColor BackBlink LineColor LineBlink LineStyle LineWidth ForeColor
/// ForeBlink Pattern RecShape Corner>`). "Fore" is the fill; "Back" is the pattern background color.
#[derive(Debug, Clone, PartialEq)]
pub struct Rectangle {
    pub version: u32,
    pub fore_color: Color,
    pub line_color: Color,
    pub back_color: Color,
    pub fore_blink: Blink,
    pub line_blink: Blink,
    pub back_blink: Blink,
    /// Line width in pixels (Vijeo stores an integer value as double).
    pub line_width: f64,
    /// Line style (XML LineStyle: 0 = solid, ...).
    pub line_style: u32,
    /// Fill pattern (XML Pattern; 1 = solid).
    pub pattern: u16,
    /// Relative corner radius: Corner (px) = round(longer_side × ratio), see [`Rectangle::corner_px`].
    pub corner_ratio: f64,
    /// Transparency flags (!= 0: transparent; XML ORs 0x08000000 onto the color).
    pub back_trans: u32,
    pub fore_trans: u32,
    pub line_trans: u32,
    pub shape: RecShape,
    /// u32 that Vijeo always writes as 0 and ignores on read.
    pub reserved: u32,
    /// Gradients (version >= 2 only).
    pub fore_gradient: Option<Gradient>,
    pub line_gradient: Option<Gradient>,
}

impl Rectangle {
    pub fn parse(b: &[u8]) -> R<Rectangle> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version == 0 || version > 2 {
            return Err(format!("Rectangle: unsupported version {version}"));
        }
        let fore_color = Color(r.u32()?);
        let line_color = Color(r.u32()?);
        let back_color = Color(r.u32()?);
        let fore_blink = Blink::from_u16(r.u16()?);
        let line_blink = Blink::from_u16(r.u16()?);
        let back_blink = Blink::from_u16(r.u16()?);
        let line_width = r.f64()?;
        let line_style = r.u32()?;
        let pattern = r.u16()?;
        let corner_ratio = r.f64()?;
        let back_trans = r.u32()?;
        let fore_trans = r.u32()?;
        let line_trans = r.u32()?;
        let shape = RecShape::from_u16(r.u16()?);
        let reserved = r.u32()?;
        let (fore_gradient, line_gradient) =
            if version >= 2 { (Some(Gradient::parse(&mut r)?), Some(Gradient::parse(&mut r)?)) } else { (None, None) };
        end(&r, "Rectangle")?;
        Ok(Rectangle {
            version,
            fore_color,
            line_color,
            back_color,
            fore_blink,
            line_blink,
            back_blink,
            line_width,
            line_style,
            pattern,
            corner_ratio,
            back_trans,
            fore_trans,
            line_trans,
            shape,
            reserved,
            fore_gradient,
            line_gradient,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u32(self.fore_color.0);
        w.u32(self.line_color.0);
        w.u32(self.back_color.0);
        w.u16(self.fore_blink.to_u16());
        w.u16(self.line_blink.to_u16());
        w.u16(self.back_blink.to_u16());
        w.f64(self.line_width);
        w.u32(self.line_style);
        w.u16(self.pattern);
        w.f64(self.corner_ratio);
        w.u32(self.back_trans);
        w.u32(self.fore_trans);
        w.u32(self.line_trans);
        w.u16(self.shape.to_u16());
        w.u32(self.reserved);
        if self.version >= 2 {
            self.fore_gradient.clone().unwrap_or_else(|| Gradient::plain(0x02FF_0000)).write(&mut w);
            self.line_gradient.clone().unwrap_or_else(|| Gradient::plain(0x02FF_FFFF)).write(&mut w);
        }
        w.o
    }

    /// New rectangle with the most common corpus style: A4A09F gray fill, 2 px 309500 green border,
    /// 3 px rounded corners (for an object of size `width` × `height`, as in the common header).
    pub fn default_rectangle(width: i32, height: i32) -> Rectangle {
        let mut r = Rectangle {
            version: 2,
            fore_color: Color(0x00A4_A09F),
            line_color: Color(0x0030_9500),
            back_color: Color::BLACK,
            fore_blink: Blink::None,
            line_blink: Blink::None,
            back_blink: Blink::None,
            line_width: 2.0,
            line_style: 0,
            pattern: 1,
            corner_ratio: 1.0 / 6.0,
            back_trans: 0,
            fore_trans: 0,
            line_trans: 0,
            shape: RecShape::Rounded,
            reserved: 0,
            fore_gradient: Some(Gradient::plain(0x02FF_0000)),
            line_gradient: Some(Gradient::plain(0x02FF_FFFF)),
        };
        r.set_corner_px(3, width, height);
        r
    }

    /// Corner radius in pixels (XML Corner attribute) for an object of size `width` × `height` (XML width and
    /// height, `r - l + 1` from the header). Matches RoundRect.dll: with dx = width - 1 and
    /// dy = height - 1, round(max(dx, dy) × ratio), clamped to half (integer) of the shorter side and to 599.
    pub fn corner_px(&self, width: i32, height: i32) -> i32 {
        corner_px(self.corner_ratio, width, height)
    }

    /// Sets the corner radius in pixels (inverse of [`Rectangle::corner_px`]).
    pub fn set_corner_px(&mut self, px: i32, width: i32, height: i32) {
        let m = (width.max(height) - 1).max(1) as f64;
        self.corner_ratio = px as f64 / m;
    }
}

/// Corner radius (px) from the stored ratio (`FUN_616465b3` in RoundRect.dll). `w`/`h`: object width and height
/// (`r - l + 1`, as in XML); Vijeo computes using `r - l` and `b - t`.
pub fn corner_px(ratio: f64, w: i32, h: i32) -> i32 {
    let (dx, dy) = ((w - 1) as f64, (h - 1) as f64);
    let big = dx.max(dy);
    let mut c = (big * ratio + 0.5).floor() as i32;
    if dy < dx && dy * 0.5 < c as f64 {
        c = (dy as i32) / 2;
    }
    if dx < dy && dx * 0.5 < c as f64 {
        c = (dx as i32) / 2;
    }
    c.min(599)
}

// ---------------------------------------------------------------------------------------------------------
// Line (LineObject.dll, CLineLineObject, version 2)
// ---------------------------------------------------------------------------------------------------------

/// Line arrowheads (XML Direction): None 0, Start 1, End 2, Both 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Arrows {
    #[default]
    None,
    Start,
    End,
    Both,
    Other(u16),
}

impl Arrows {
    pub fn from_u16(v: u16) -> Arrows {
        match v {
            0 => Arrows::None,
            1 => Arrows::Start,
            2 => Arrows::End,
            3 => Arrows::Both,
            o => Arrows::Other(o),
        }
    }
    pub fn to_u16(self) -> u16 {
        match self {
            Arrows::None => 0,
            Arrows::Start => 1,
            Arrows::End => 2,
            Arrows::Both => 3,
            Arrows::Other(o) => o,
        }
    }
    pub fn xml(self) -> String {
        match self {
            Arrows::None => "None".into(),
            Arrows::Start => "Start".into(),
            Arrows::End => "End".into(),
            Arrows::Both => "Both".into(),
            Arrows::Other(o) => o.to_string(),
        }
    }
}

/// Line (XML `<Line>` with object-relative `<StartPoint X Y>`, `<EndPoint X Y>` and `<Style BackColor BackBlink
/// LineColor LineBlink LineStyle LineWidth Direction>`).
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub version: u32,
    pub line_color: Color,
    /// Background color (arrowhead fill / line pattern background).
    pub back_color: Color,
    pub line_blink: Blink,
    pub back_blink: Blink,
    pub line_width: f64,
    pub line_style: u32,
    /// Endpoints in absolute panel coordinates (double); the common header holds the bounding rect.
    pub start: (f64, f64),
    pub end: (f64, f64),
    pub back_trans: u32,
    pub line_trans: u32,
    pub arrows: Arrows,
    /// Always 0 (ignored by Vijeo on read).
    pub reserved: u32,
    /// Line shading style (version >= 2 only; 0 across the corpus).
    pub shading: Option<i16>,
}

impl Line {
    pub fn parse(b: &[u8]) -> R<Line> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version == 0 || version > 2 {
            return Err(format!("Line: unsupported version {version}"));
        }
        let line_color = Color(r.u32()?);
        let back_color = Color(r.u32()?);
        let line_blink = Blink::from_u16(r.u16()?);
        let back_blink = Blink::from_u16(r.u16()?);
        let line_width = r.f64()?;
        let line_style = r.u32()?;
        let start = (r.f64()?, r.f64()?);
        let end_ = (r.f64()?, r.f64()?);
        let back_trans = r.u32()?;
        let line_trans = r.u32()?;
        let arrows = Arrows::from_u16(r.u16()?);
        let reserved = r.u32()?;
        let shading = if version >= 2 { Some(r.i16()?) } else { None };
        end(&r, "Line")?;
        Ok(Line {
            version,
            line_color,
            back_color,
            line_blink,
            back_blink,
            line_width,
            line_style,
            start,
            end: end_,
            back_trans,
            line_trans,
            arrows,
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
        w.f64(self.start.0);
        w.f64(self.start.1);
        w.f64(self.end.0);
        w.f64(self.end.1);
        w.u32(self.back_trans);
        w.u32(self.line_trans);
        w.u16(self.arrows.to_u16());
        w.u32(self.reserved);
        if self.version >= 2 {
            w.i16(self.shading.unwrap_or(0));
        }
        w.o
    }

    /// New line from (x1, y1) to (x2, y2) in panel coordinates, with the most common corpus style
    /// (2 px 319400 green, no arrows). The common header must hold the bounding rect
    /// (min x, min y, max x, max y) — see [`Line::bounds`].
    pub fn default_line(x1: i32, y1: i32, x2: i32, y2: i32) -> Line {
        Line {
            version: 2,
            line_color: Color(0x0031_9400),
            back_color: Color::BLACK,
            line_blink: Blink::None,
            back_blink: Blink::None,
            line_width: 2.0,
            line_style: 0,
            start: (x1 as f64, y1 as f64),
            end: (x2 as f64, y2 as f64),
            back_trans: 0,
            line_trans: 0,
            arrows: Arrows::None,
            reserved: 0,
            shading: Some(0),
        }
    }

    /// Inclusive bounding rect `(l, t, r, b)` matching the endpoints (used in the common header).
    pub fn bounds(&self) -> [i32; 4] {
        let (x1, y1, x2, y2) = (self.start.0 as i32, self.start.1 as i32, self.end.0 as i32, self.end.1 as i32);
        [x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)]
    }

    /// Shifts both endpoints (when moving the object, the common header must also be shifted).
    pub fn shift(&mut self, dx: f64, dy: f64) {
        self.start = (self.start.0 + dx, self.start.1 + dy);
        self.end = (self.end.0 + dx, self.end.1 + dy);
    }
}

// ---------------------------------------------------------------------------------------------------------
// Polyline (PolyLine.dll, version 3) and Polygon (Polygon.dll, version 3)
// ---------------------------------------------------------------------------------------------------------

/// Polyline (XML `<PolyLine>` with `<Point PolyPointX PolyPointY>` and `<Style>`).
/// Vertices are stored in absolute panel coordinates (`f64`), just like [`Line`].
#[derive(Debug, Clone, PartialEq)]
pub struct Polyline {
    pub version: u32,
    pub line_color: Color,
    pub back_color: Color,
    pub line_blink: Blink,
    pub back_blink: Blink,
    pub line_width: f64,
    pub line_style: u32,
    pub back_trans: u32,
    pub line_trans: u32,
    pub arrows: Arrows,
    /// Vertices in absolute panel coordinates `(x, y)`.
    pub points: Vec<(f64, f64)>,
    /// Always 0.
    pub reserved: u32,
    /// Line shading style (version >= 2; 0 in the corpus).
    pub shading: Option<i16>,
}

impl Polyline {
    pub fn parse(b: &[u8]) -> R<Polyline> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version == 0 || version > 3 {
            return Err(format!("Polyline: unsupported version {version}"));
        }
        let line_color = Color(r.u32()?);
        let back_color = Color(r.u32()?);
        let line_blink = Blink::from_u16(r.u16()?);
        let back_blink = Blink::from_u16(r.u16()?);
        let line_width = r.f64()?;
        let line_style = r.u32()?;
        let back_trans = r.u32()?;
        let line_trans = r.u32()?;
        let arrows = Arrows::from_u16(r.u16()?);
        let n = r.u32()? as usize;
        if n > 100_000 {
            return Err(format!("Polyline: invalid vertex count ({n})"));
        }
        let mut points = Vec::with_capacity(n);
        for _ in 0..n {
            points.push((r.f64()?, r.f64()?));
        }
        let reserved = r.u32()?;
        let shading = if version >= 2 { Some(r.i16()?) } else { None };
        end(&r, "Polyline")?;
        Ok(Polyline {
            version,
            line_color,
            back_color,
            line_blink,
            back_blink,
            line_width,
            line_style,
            back_trans,
            line_trans,
            arrows,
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
        w.u32(self.back_trans);
        w.u32(self.line_trans);
        w.u16(self.arrows.to_u16());
        w.u32(self.points.len() as u32);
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

    /// Inclusive bounding rect `(l, t, r, b)` of the vertices.
    pub fn bounds(&self) -> Option<[i32; 4]> {
        let &(x0, y0) = self.points.first()?;
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (x0, y0, x0, y0);
        for &(x, y) in &self.points[1..] {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        Some([min_x.floor() as i32, min_y.floor() as i32, max_x.floor() as i32, max_y.floor() as i32])
    }

    /// Shifts all vertices.
    pub fn shift(&mut self, dx: f64, dy: f64) {
        self.map_points(|x, y| (x + dx, y + dy));
    }

    /// Applies transformation `f` to all vertices.
    pub fn map_points(&mut self, f: impl Fn(f64, f64) -> (f64, f64)) {
        for p in &mut self.points {
            *p = f(p.0, p.1);
        }
    }
}

/// Polygon (XML `<Polygon>` with closed vertices and `<Style>` with fill and gradients).
/// Vertices are stored in absolute panel coordinates (`f64`).
#[derive(Debug, Clone, PartialEq)]
pub struct Polygon {
    pub version: u32,
    pub fore_color: Color,
    pub line_color: Color,
    pub back_color: Color,
    pub fore_blink: Blink,
    pub line_blink: Blink,
    pub back_blink: Blink,
    pub line_width: f64,
    pub line_style: u32,
    pub pattern: u16,
    pub back_trans: u32,
    pub fore_trans: u32,
    pub line_trans: u32,
    /// Vertices in absolute panel coordinates `(x, y)` (the last usually closes back to the first).
    pub points: Vec<(f64, f64)>,
    /// Always 0.
    pub reserved: u32,
    pub fore_gradient: Option<Gradient>,
    pub line_gradient: Option<Gradient>,
}

impl Polygon {
    pub fn parse(b: &[u8]) -> R<Polygon> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version == 0 || version > 3 {
            return Err(format!("Polygon: unsupported version {version}"));
        }
        let fore_color = Color(r.u32()?);
        let line_color = Color(r.u32()?);
        let back_color = Color(r.u32()?);
        let fore_blink = Blink::from_u16(r.u16()?);
        let line_blink = Blink::from_u16(r.u16()?);
        let back_blink = Blink::from_u16(r.u16()?);
        let line_width = r.f64()?;
        let line_style = r.u32()?;
        let pattern = r.u16()?;
        let back_trans = r.u32()?;
        let fore_trans = r.u32()?;
        let line_trans = r.u32()?;
        let n = r.u32()? as usize;
        if n > 100_000 {
            return Err(format!("Polygon: invalid vertex count ({n})"));
        }
        let mut points = Vec::with_capacity(n);
        for _ in 0..n {
            points.push((r.f64()?, r.f64()?));
        }
        let reserved = r.u32()?;
        let (fore_gradient, line_gradient) =
            if version >= 2 { (Some(Gradient::parse(&mut r)?), Some(Gradient::parse(&mut r)?)) } else { (None, None) };
        end(&r, "Polygon")?;
        Ok(Polygon {
            version,
            fore_color,
            line_color,
            back_color,
            fore_blink,
            line_blink,
            back_blink,
            line_width,
            line_style,
            pattern,
            back_trans,
            fore_trans,
            line_trans,
            points,
            reserved,
            fore_gradient,
            line_gradient,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u32(self.fore_color.0);
        w.u32(self.line_color.0);
        w.u32(self.back_color.0);
        w.u16(self.fore_blink.to_u16());
        w.u16(self.line_blink.to_u16());
        w.u16(self.back_blink.to_u16());
        w.f64(self.line_width);
        w.u32(self.line_style);
        w.u16(self.pattern);
        w.u32(self.back_trans);
        w.u32(self.fore_trans);
        w.u32(self.line_trans);
        w.u32(self.points.len() as u32);
        for &(x, y) in &self.points {
            w.f64(x);
            w.f64(y);
        }
        w.u32(self.reserved);
        if self.version >= 2 {
            self.fore_gradient.clone().unwrap_or_else(|| Gradient::plain(0x02FF_0000)).write(&mut w);
            self.line_gradient.clone().unwrap_or_else(|| Gradient::plain(0x02FF_FFFF)).write(&mut w);
        }
        w.o
    }

    /// Inclusive bounding rect `(l, t, r, b)` of the vertices.
    pub fn bounds(&self) -> Option<[i32; 4]> {
        let &(x0, y0) = self.points.first()?;
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (x0, y0, x0, y0);
        for &(x, y) in &self.points[1..] {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        Some([min_x.floor() as i32, min_y.floor() as i32, max_x.floor() as i32, max_y.floor() as i32])
    }

    /// Shifts all vertices.
    pub fn shift(&mut self, dx: f64, dy: f64) {
        self.map_points(|x, y| (x + dx, y + dy));
    }

    /// Applies transformation `f` to all vertices.
    pub fn map_points(&mut self, f: impl Fn(f64, f64) -> (f64, f64)) {
        for p in &mut self.points {
            *p = f(p.0, p.1);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------
// Ellipse / Circle (CircObject.dll, CCircleObject, version 2)
// ---------------------------------------------------------------------------------------------------------

/// Ellipse (XML `<Ellipse>`, `<Style BackColor BackBlink LineColor LineBlink LineStyle LineWidth ForeColor
/// ForeBlink Pattern>`). Occupies the common header's bounding rect.
#[derive(Debug, Clone, PartialEq)]
pub struct Ellipse {
    pub version: u32,
    pub fore_color: Color,
    pub line_color: Color,
    pub back_color: Color,
    pub fore_blink: Blink,
    pub line_blink: Blink,
    pub back_blink: Blink,
    pub line_width: f64,
    /// Line style (u16 here, u32 in Rectangle).
    pub line_style: u16,
    pub pattern: u16,
    pub line_trans: u32,
    pub fore_trans: u32,
    pub back_trans: u32,
    /// u32 zeroed by Vijeo before writing.
    pub reserved: u32,
    pub fore_gradient: Option<Gradient>,
    pub line_gradient: Option<Gradient>,
}

impl Ellipse {
    pub fn parse(b: &[u8]) -> R<Ellipse> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version == 0 || version > 2 {
            return Err(format!("Ellipse: unsupported version {version}"));
        }
        let fore_color = Color(r.u32()?);
        let line_color = Color(r.u32()?);
        let back_color = Color(r.u32()?);
        let fore_blink = Blink::from_u16(r.u16()?);
        let line_blink = Blink::from_u16(r.u16()?);
        let back_blink = Blink::from_u16(r.u16()?);
        let line_width = r.f64()?;
        let line_style = r.u16()?;
        let pattern = r.u16()?;
        let line_trans = r.u32()?;
        let fore_trans = r.u32()?;
        let back_trans = r.u32()?;
        let reserved = r.u32()?;
        let (fore_gradient, line_gradient) =
            if version >= 2 { (Some(Gradient::parse(&mut r)?), Some(Gradient::parse(&mut r)?)) } else { (None, None) };
        end(&r, "Ellipse")?;
        Ok(Ellipse {
            version,
            fore_color,
            line_color,
            back_color,
            fore_blink,
            line_blink,
            back_blink,
            line_width,
            line_style,
            pattern,
            line_trans,
            fore_trans,
            back_trans,
            reserved,
            fore_gradient,
            line_gradient,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u32(self.fore_color.0);
        w.u32(self.line_color.0);
        w.u32(self.back_color.0);
        w.u16(self.fore_blink.to_u16());
        w.u16(self.line_blink.to_u16());
        w.u16(self.back_blink.to_u16());
        w.f64(self.line_width);
        w.u16(self.line_style);
        w.u16(self.pattern);
        w.u32(self.line_trans);
        w.u32(self.fore_trans);
        w.u32(self.back_trans);
        w.u32(self.reserved);
        if self.version >= 2 {
            self.fore_gradient.clone().unwrap_or_else(|| Gradient::plain(0x02FF_0000)).write(&mut w);
            self.line_gradient.clone().unwrap_or_else(|| Gradient::plain(0x02FF_FFFF)).write(&mut w);
        }
        w.o
    }

    /// New ellipse: 80FF orange fill with 1 px white border (matching corpus samples).
    pub fn default_ellipse() -> Ellipse {
        Ellipse {
            version: 2,
            fore_color: Color(0x0000_80FF),
            line_color: Color::WHITE,
            back_color: Color::BLACK,
            fore_blink: Blink::None,
            line_blink: Blink::None,
            back_blink: Blink::None,
            line_width: 1.0,
            line_style: 0,
            pattern: 1,
            line_trans: 0,
            fore_trans: 0,
            back_trans: 0,
            reserved: 0,
            fore_gradient: Some(Gradient::plain(0x02FF_0000)),
            line_gradient: Some(Gradient::plain(0x02FF_FFFF)),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------
// Multilingual fonts and texts (HMIManagers.dll: CLanguageFont, CLanguageString, CLanguageDataList)
// ---------------------------------------------------------------------------------------------------------

/// Font type (XML FontType): GP 0 (terminal bitmap fonts), TrueType 1, AGFA 2.
pub const FONT_GP: u32 = 0;
pub const FONT_TRUETYPE: u32 = 1;
pub const FONT_AGFA: u32 = 2;
/// Font style (XML FontStyle): Normal 0, Bold 1, 3D 2.
pub const STYLE_NORMAL: u32 = 0;
pub const STYLE_BOLD: u32 = 1;
pub const STYLE_3D: u32 = 2;
/// GP faces (XML FontFace when FontType="GP").
pub const GP_FACES: [&str; 16] = [
    "GPFontSansSerif",
    "GPFontJGothic",
    "GPFontJMincho",
    "GPFontKGothic",
    "GPFontKMincho",
    "GPFontSongTi",
    "GPFontFangSong",
    "GPFontTaiSongTi",
    "GPFontTaiMingLiu",
    "GPFontModern6x10",
    "GPFontModern8x13",
    "GPFontModern8x13F",
    "GPFontModern13x23",
    "GPFontModern13x23F",
    "GPFontModern28x50",
    "GPFontCyrillic",
];
/// AGFA faces (XML FontFace when FontType="AGFA").
pub const AGFA_FACES: [&str; 10] = [
    "AgfaFontJapanese",
    "AgfaFontKorean",
    "AgfaFontSmpChinese",
    "AgfaFontTrdChinese",
    "AgfaFontLatin",
    "AgfaFontSegment",
    "AgfaFontUtahWGL",
    "AgfaFontAndaleWGL",
    "AgfaFontArabic",
    "AgfaFontHebrew",
];

/// `CLanguageFont` (version 4). Stores data for all three font types simultaneously; XML only exposes the
/// active type: GP → FontFace=`GP_FACES[gp_face]`, FontWidth=`gp_width`, FontHeightOrSize=`gp_height`;
/// TrueType → TrueTypeFontFace=`tt_face`, FontWidth=`tt_width`, FontHeightOrSize=`tt_height`;
/// AGFA → FontFace=`AGFA_FACES[agfa_face]`, FontSize=points(`agfa_size` px).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Font {
    pub version: u32,
    pub font_type: u32,
    pub style: u32,
    /// TrueType: height (`lfHeight`, negative = character height) and second value (`FontWidth` in XML).
    pub tt_height: i32,
    pub tt_width: i32,
    pub tt_face: Option<String>,
    pub gp_height: i32,
    pub gp_width: i32,
    pub gp_face: u32,
    pub charset: u8,
    pub agfa_size: i32,
    pub agfa_face: u32,
}

impl Font {
    pub fn parse(r: &mut Reader) -> R<Font> {
        let version = r.u32()?;
        if version != 4 {
            return Err(format!("CLanguageFont: unsupported version {version} at {:#x}", r.p - 4));
        }
        Ok(Font {
            version,
            font_type: r.u32()?,
            style: r.u32()?,
            tt_height: r.i32()?,
            tt_width: r.i32()?,
            tt_face: rd_bstr(r)?,
            gp_height: r.i32()?,
            gp_width: r.i32()?,
            gp_face: r.u32()?,
            charset: r.u8()?,
            agfa_size: r.i32()?,
            agfa_face: r.u32()?,
        })
    }

    pub fn from_bytes(b: &[u8]) -> R<Font> {
        let mut r = Reader::new(b);
        let f = Font::parse(&mut r)?;
        end(&r, "CLanguageFont")?;
        Ok(f)
    }

    pub fn write(&self, w: &mut Writer) {
        w.u32(self.version);
        w.u32(self.font_type);
        w.u32(self.style);
        w.i32(self.tt_height);
        w.i32(self.tt_width);
        wr_bstr(w, &self.tt_face);
        w.i32(self.gp_height);
        w.i32(self.gp_width);
        w.u32(self.gp_face);
        w.u8(self.charset);
        w.i32(self.agfa_size);
        w.u32(self.agfa_face);
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer::new();
        self.write(&mut w);
        w.o
    }

    /// TrueType font (`FontType="TrueType"`). `height_px`: positive pixel height (stored negated as Win32 `lfHeight`).
    pub fn truetype(face: &str, height_px: i32, bold: bool) -> Font {
        let h = -height_px.abs().clamp(4, 256);
        Font {
            version: 4,
            font_type: FONT_TRUETYPE,
            style: if bold { STYLE_BOLD } else { STYLE_NORMAL },
            tt_height: h,
            tt_width: if bold { 700 } else { 400 },
            tt_face: Some(face.to_owned()),
            gp_height: 13,
            gp_width: 8,
            gp_face: 10,
            charset: 0,
            agfa_size: h,
            agfa_face: 4,
        }
    }

    /// Compact human-readable font summary for `vdz_panel_objects` (e.g. `"GP/GPFontModern8x13 8x13 Bold"`
    /// or `"TrueType/Arial 16 Normal"`).
    pub fn summary(&self) -> String {
        let st = match self.style {
            STYLE_NORMAL => "Normal",
            STYLE_BOLD => "Bold",
            STYLE_3D => "3D",
            _ => "Other",
        };
        match self.font_type {
            FONT_GP => {
                let face = GP_FACES.get(self.gp_face as usize).copied().unwrap_or("GPFont");
                format!("GP/{face} {}x{} {st}", self.gp_width, self.gp_height)
            }
            FONT_TRUETYPE => {
                let face = self.tt_face.as_deref().unwrap_or("Arial");
                format!("TrueType/{face} {} {st}", self.tt_height.unsigned_abs())
            }
            FONT_AGFA => {
                let face = AGFA_FACES.get(self.agfa_face as usize).copied().unwrap_or("AgfaFont");
                format!("AGFA/{face} {} {st}", self.agfa_size.unsigned_abs())
            }
            other => format!("Type{other} {st}"),
        }
    }

    /// Scales a font by `factor` (e.g. `0.5` when adapting 1024×768 → 512×384).
    /// TrueType/AGFA fonts scale pixel height smoothly (clamped to `6..=120`); GP bitmap fonts step
    /// to the closest GP modern/sans-serif size (`6x10`, `8x13`, `8x16`, `13x23`, `28x50`).
    pub fn scaled(&self, factor: f64) -> Font {
        let mut out = self.clone();
        if !factor.is_finite() || factor <= 0.0 {
            return out;
        }
        match out.font_type {
            FONT_TRUETYPE => {
                let cur = out.tt_height.unsigned_abs().max(6) as f64;
                let next = (cur * factor).round().clamp(6.0, 120.0) as i32;
                out.tt_height = -next;
                out.agfa_size = -next;
            }
            FONT_AGFA => {
                let cur = out.agfa_size.unsigned_abs().max(6) as f64;
                let next = (cur * factor).round().clamp(6.0, 120.0) as i32;
                out.agfa_size = if out.agfa_size < 0 { -next } else { next };
            }
            FONT_GP => {
                let target_h = (out.gp_height.max(6) as f64 * factor).round();
                // Standard GP modern bitmap steps (face_idx, width, height)
                const STEPS: [(u32, i32, i32); 4] = [
                    (9, 6, 10),   // GPFontModern6x10
                    (10, 8, 13),  // GPFontModern8x13
                    (12, 13, 23), // GPFontModern13x23
                    (14, 28, 50), // GPFontModern28x50
                ];
                if out.gp_face == 0 {
                    // GPFontSansSerif supports 8x8 and 8x16 (and multiples)
                    let (w, h) = if target_h <= 11.0 { (8, 8) } else { (8, 16) };
                    out.gp_width = w;
                    out.gp_height = h;
                } else {
                    let &(face, w, h) = STEPS
                        .iter()
                        .min_by(|a, b| ((a.2 as f64 - target_h).abs()).total_cmp(&((b.2 as f64 - target_h).abs())))
                        .unwrap();
                    out.gp_face = face;
                    out.gp_width = w;
                    out.gp_height = h;
                }
            }
            _ => {}
        }
        out
    }

    /// Applies `font` / `font_type` / `font_face` / `font_size` / `font_height` / `font_width` /
    /// `font_style` / `font_bold` property edits starting from `base`.
    /// Returns `Ok(None)` when the caller explicitly sets `font = "inherit"` / `"default"` to clear
    /// a per-entry override; otherwise returns `Ok(Some(updated_font))`.
    pub fn apply_properties(
        base: Option<&Font>,
        props: &std::collections::BTreeMap<String, String>,
    ) -> R<Option<Font>> {
        let mut f = base.cloned().unwrap_or_else(Font::language_default);
        let mut clear_override = false;

        // Pass 1: shorthand `font` first so granular overrides (`font_bold`, `font_size`, etc.) win on top.
        for (k, v) in props {
            if k.eq_ignore_ascii_case("font") {
                let raw = v.trim();
                if raw.is_empty() || raw.eq_ignore_ascii_case("inherit") || raw.eq_ignore_ascii_case("default") {
                    clear_override = true;
                } else {
                    f = parse_font_shorthand(raw, &f)?;
                    clear_override = false;
                }
            }
        }

        // Pass 2: granular keys.
        let mut any_granular = false;
        let mut explicit_type: Option<u32> = None;
        for (k, v) in props {
            match k.to_ascii_lowercase().as_str() {
                "font_type" | "fonttype" => {
                    any_granular = true;
                    let ty = parse_font_type(v)?;
                    f.font_type = ty;
                    explicit_type = Some(ty);
                }
                _ => {}
            }
        }
        for (k, v) in props {
            let val = v.trim();
            match k.to_ascii_lowercase().as_str() {
                "font" | "font_type" | "fonttype" => {}
                "font_face" | "fontface" | "truetype_font_face" | "truetypefontface" => {
                    any_granular = true;
                    apply_font_face(&mut f, val, explicit_type)?;
                }
                "font_size" | "fontsize" | "font_height" | "fontheight" | "font_height_or_size" | "fontheightorsize" => {
                    any_granular = true;
                    let px = parse_positive_px(val, k)?;
                    match f.font_type {
                        FONT_GP => f.gp_height = px,
                        FONT_TRUETYPE => {
                            f.tt_height = -px;
                            f.agfa_size = -px;
                        }
                        FONT_AGFA => f.agfa_size = -px,
                        _ => f.gp_height = px,
                    }
                }
                "font_width" | "fontwidth" => {
                    any_granular = true;
                    let w: i32 = val.parse().map_err(|_| format!("invalid {k} '{val}' (expected integer)"))?;
                    if !(1..=1000).contains(&w) {
                        return Err(format!("{k} {w} out of range (1..=1000)"));
                    }
                    match f.font_type {
                        FONT_GP => f.gp_width = w,
                        FONT_TRUETYPE => f.tt_width = w,
                        _ => f.gp_width = w,
                    }
                }
                "font_style" | "fontstyle" => {
                    any_granular = true;
                    let st = parse_font_style(val)?;
                    f.style = st;
                    if f.font_type == FONT_TRUETYPE {
                        f.tt_width = if st == STYLE_BOLD { 700 } else { 400 };
                    }
                }
                "font_bold" | "fontbold" | "bold" => {
                    any_granular = true;
                    let b = match val.to_ascii_lowercase().as_str() {
                        "true" | "1" | "yes" | "on" => true,
                        "false" | "0" | "no" | "off" => false,
                        _ => return Err(format!("invalid {k} '{val}' (expected true/false)")),
                    };
                    f.style = if b { STYLE_BOLD } else { STYLE_NORMAL };
                    if f.font_type == FONT_TRUETYPE {
                        f.tt_width = if b { 700 } else { 400 };
                    }
                }
                other => return Err(format!("unsupported font property '{other}'")),
            }
        }

        if clear_override && !any_granular {
            return Ok(None);
        }
        Ok(Some(f))
    }

    /// GP font for a Text object, matching the corpus. `face`: index into [`GP_FACES`]
    /// (9 = GPFontModern6x10, 10 = GPFontModern8x13, 11 = GPFontModern8x13F, 0 = GPFontSansSerif);
    /// `bold`: FontStyle Bold. Size: the face's fixed size ([`gp_size`]).
    pub fn gp(face: u32, bold: bool) -> Font {
        let (w, h) = gp_size(face);
        Font::gp_sized(face, bold, w, h)
    }

    /// Same as [`Font::gp`] with explicit width and height (GPFontSansSerif accepts 8×8 and 8×16 in the corpus).
    /// The shadow TrueType/AGFA fields carry what Vijeo writes alongside GP fonts: Lucida Console
    /// at -8 (6x10) or -11 (8x13, 8x13F, SansSerif), weight 400/700, and the same height in `agfa_size`.
    pub fn gp_sized(face: u32, bold: bool, width: i32, height: i32) -> Font {
        let tt_h = if face == 9 { -8 } else { -11 };
        Font {
            version: 4,
            font_type: FONT_GP,
            style: if bold { STYLE_BOLD } else { STYLE_NORMAL },
            tt_height: tt_h,
            tt_width: if bold { 700 } else { 400 },
            tt_face: Some("Lucida Console".into()),
            gp_height: height,
            gp_width: width,
            gp_face: face,
            charset: 0,
            agfa_size: tt_h,
            agfa_face: 4,
        }
    }

    /// XML FontType/FontStyle/FontFace/FontWidth/FontHeightOrSize attribute values.
    pub fn xml(&self) -> Vec<(&'static str, String)> {
        let ty = match self.font_type {
            0 => "GP".to_string(),
            1 => "TrueType".to_string(),
            2 => "AGFA".to_string(),
            o => o.to_string(),
        };
        let st = match self.style {
            0 => "Normal".to_string(),
            1 => "Bold".to_string(),
            2 => "3D".to_string(),
            o => o.to_string(),
        };
        let mut v = vec![("FontType", ty), ("FontStyle", st)];
        match self.font_type {
            FONT_GP => {
                v.push(("FontFace", GP_FACES.get(self.gp_face as usize).map(|s| s.to_string()).unwrap_or_default()));
                v.push(("FontWidth", self.gp_width.to_string()));
                v.push(("FontHeightOrSize", self.gp_height.to_string()));
            }
            FONT_TRUETYPE => {
                v.push(("TrueTypeFontFace", self.tt_face.clone().unwrap_or_default()));
                v.push(("FontWidth", self.tt_width.to_string()));
                v.push(("FontHeightOrSize", self.tt_height.to_string()));
            }
            _ => {
                v.push(("FontFace", AGFA_FACES.get(self.agfa_face as usize).map(|s| s.to_string()).unwrap_or_default()));
            }
        }
        v
    }
}

/// Width and height in pixels of GP font faces (from their names; SansSerif: 8×16, most common in Toolchest;
/// Asian and Cyrillic faces do not appear in the corpus: 8×16 default, unverified).
pub fn gp_size(face: u32) -> (i32, i32) {
    match face {
        9 => (6, 10),
        10 | 11 => (8, 13),
        12 | 13 => (13, 23),
        14 => (28, 50),
        _ => (8, 16),
    }
}

fn parse_font_type(raw: &str) -> R<u32> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "gp" | "0" | "bitmap" => Ok(FONT_GP),
        "truetype" | "tt" | "ttf" | "1" => Ok(FONT_TRUETYPE),
        "agfa" | "psp" | "2" => Ok(FONT_AGFA),
        other => Err(format!("invalid font_type '{other}' (expected GP, TrueType, or AGFA)")),
    }
}

fn parse_font_style(raw: &str) -> R<u32> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "normal" | "regular" | "0" => Ok(STYLE_NORMAL),
        "bold" | "1" => Ok(STYLE_BOLD),
        "3d" | "2" => Ok(STYLE_3D),
        other => Err(format!("invalid font_style '{other}' (expected Normal, Bold, or 3D)")),
    }
}

fn parse_positive_px(raw: &str, key: &str) -> R<i32> {
    let clean = raw.trim().trim_end_matches("px").trim_end_matches("pt").trim();
    let n: i32 = clean.parse().map_err(|_| format!("invalid {key} '{raw}' (expected positive integer)"))?;
    let abs = n.unsigned_abs() as i32;
    if !(4..=256).contains(&abs) {
        return Err(format!("{key} {abs} out of range (4..=256)"));
    }
    Ok(abs)
}

fn find_gp_face(name: &str) -> Option<u32> {
    let q = name.trim().to_ascii_lowercase();
    if let Some(idx) = GP_FACES.iter().position(|f| f.eq_ignore_ascii_case(&q)) {
        return Some(idx as u32);
    }
    match q.as_str() {
        "6x10" | "modern6x10" => Some(9),
        "8x13" | "modern8x13" => Some(10),
        "8x13f" | "modern8x13f" => Some(11),
        "13x23" | "modern13x23" => Some(12),
        "13x23f" | "modern13x23f" => Some(13),
        "28x50" | "modern28x50" => Some(14),
        "sansserif" | "sans" | "8x16" | "8x8" => Some(0),
        _ => None,
    }
}

fn find_agfa_face(name: &str) -> Option<u32> {
    let q = name.trim();
    AGFA_FACES.iter().position(|f| f.eq_ignore_ascii_case(q)).map(|i| i as u32)
}

fn apply_font_face(f: &mut Font, val: &str, explicit_type: Option<u32>) -> R<()> {
    if val.is_empty() {
        return Err("font_face cannot be empty".into());
    }
    if explicit_type != Some(FONT_TRUETYPE) && explicit_type != Some(FONT_AGFA) {
        if let Some(idx) = find_gp_face(val) {
            let (w, h) = if val.eq_ignore_ascii_case("8x8") { (8, 8) } else { gp_size(idx) };
            f.font_type = FONT_GP;
            f.gp_face = idx;
            f.gp_width = w;
            f.gp_height = h;
            return Ok(());
        }
    }
    if explicit_type != Some(FONT_GP) && explicit_type != Some(FONT_TRUETYPE) {
        if let Some(idx) = find_agfa_face(val) {
            f.font_type = FONT_AGFA;
            f.agfa_face = idx;
            return Ok(());
        }
    }
    if explicit_type == Some(FONT_GP) {
        return Err(format!("unknown GP font face '{val}' (available: {})", GP_FACES.join(", ")));
    }
    if explicit_type == Some(FONT_AGFA) {
        return Err(format!("unknown AGFA font face '{val}' (available: {})", AGFA_FACES.join(", ")));
    }
    // Treat any other face name (e.g. "Arial", "Tahoma", "Segoe UI") as TrueType.
    f.font_type = FONT_TRUETYPE;
    f.tt_face = Some(val.to_owned());
    if f.tt_height == 0 {
        f.tt_height = -14;
    }
    if f.tt_width == 0 {
        f.tt_width = if f.style == STYLE_BOLD { 700 } else { 400 };
    }
    Ok(())
}

/// Parses a compact font string such as:
/// - `"GPFontModern6x10"`, `"GPFontModern8x13 Bold"`, `"GPFontSansSerif 8x16"`, `"6x10"`, `"8x13 Bold"`
/// - `"GP/GPFontModern8x13 8x13 Bold"`, `"GP:GPFontModern6x10:Bold"`
/// - `"Arial 14"`, `"Arial 14 Bold"`, `"Segoe UI 12"`, `"TrueType/Arial 16 Bold"`, `"TrueType:Tahoma:12:Normal"`
/// - `"AgfaFontLatin 14"`
fn parse_font_shorthand(raw: &str, base: &Font) -> R<Font> {
    let mut f = base.clone();
    let trimmed = raw.trim();
    // Colon-separated or slash-prefixed format: "GP/GPFontModern8x13 8x13 Bold" or "TrueType:Arial:14:Bold"
    let (explicit_type, rest) = if let Some((head, tail)) = trimmed.split_once('/') {
        if let Ok(ty) = parse_font_type(head) {
            (Some(ty), tail.trim())
        } else {
            (None, trimmed)
        }
    } else if trimmed.contains(':') {
        let parts: Vec<&str> = trimmed.split(':').map(str::trim).filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            return Err("font specification is empty".into());
        }
        let (et, start_idx) = match parse_font_type(parts[0]) {
            Ok(ty) => (Some(ty), 1),
            Err(_) => (None, 0),
        };
        if let Some(ty) = et {
            f.font_type = ty;
        }
        if let Some(&face) = parts.get(start_idx) {
            apply_font_face(&mut f, face, et)?;
        }
        for &tok in parts.iter().skip(start_idx + 1) {
            apply_font_token(&mut f, tok)?;
        }
        return Ok(f);
    } else {
        (None, trimmed)
    };

    if let Some(ty) = explicit_type {
        f.font_type = ty;
    }

    // Space-separated tokens: trailing style/size tokens are peeled from the right so multi-word TrueType
    // names like "Segoe UI 12 Bold" or "Lucida Console 10" work naturally.
    let mut tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.is_empty() {
        return Err(format!("invalid font specification '{raw}'"));
    }
    let mut trailing_style: Option<u32> = None;
    let mut trailing_dims: Option<(i32, i32)> = None;
    let mut trailing_size: Option<i32> = None;

    while tokens.len() > 1 {
        let last = *tokens.last().unwrap();
        if trailing_style.is_none() {
            if let Ok(st) = parse_font_style(last) {
                if !last.chars().all(|c| c.is_ascii_digit()) {
                    trailing_style = Some(st);
                    tokens.pop();
                    continue;
                }
            }
        }
        if trailing_dims.is_none() {
            if let Some((w, h)) = parse_wxh(last) {
                trailing_dims = Some((w, h));
                tokens.pop();
                continue;
            }
        }
        if trailing_size.is_none() {
            if let Ok(px) = parse_positive_px(last, "font_size") {
                trailing_size = Some(px);
                tokens.pop();
                continue;
            }
        }
        break;
    }

    let face_str = tokens.join(" ");
    apply_font_face(&mut f, &face_str, explicit_type)?;
    if let Some((w, h)) = trailing_dims {
        f.gp_width = w;
        f.gp_height = h;
    }
    if let Some(px) = trailing_size {
        match f.font_type {
            FONT_GP => f.gp_height = px,
            FONT_TRUETYPE => {
                f.tt_height = -px;
                f.agfa_size = -px;
            }
            FONT_AGFA => f.agfa_size = -px,
            _ => f.gp_height = px,
        }
    }
    if let Some(st) = trailing_style {
        f.style = st;
        if f.font_type == FONT_TRUETYPE {
            f.tt_width = if st == STYLE_BOLD { 700 } else { 400 };
        }
    }
    Ok(f)
}

fn parse_wxh(tok: &str) -> Option<(i32, i32)> {
    let lower = tok.to_ascii_lowercase();
    let (a, b) = lower.split_once('x')?;
    let w: i32 = a.parse().ok()?;
    let h: i32 = b.parse().ok()?;
    if (1..=256).contains(&w) && (1..=256).contains(&h) {
        Some((w, h))
    } else {
        None
    }
}

fn apply_font_token(f: &mut Font, tok: &str) -> R<()> {
    if !tok.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(st) = parse_font_style(tok) {
            f.style = st;
            if f.font_type == FONT_TRUETYPE {
                f.tt_width = if st == STYLE_BOLD { 700 } else { 400 };
            }
            return Ok(());
        }
    }
    if let Some((w, h)) = parse_wxh(tok) {
        f.gp_width = w;
        f.gp_height = h;
        return Ok(());
    }
    if let Ok(px) = parse_positive_px(tok, "font_size") {
        match f.font_type {
            FONT_GP => f.gp_height = px,
            FONT_TRUETYPE => {
                f.tt_height = -px;
                f.agfa_size = -px;
            }
            FONT_AGFA => f.agfa_size = -px,
            _ => f.gp_height = px,
        }
        return Ok(());
    }
    Err(format!("unrecognized font token '{tok}'"))
}

/// `(color, flag)` pair for an optional color: `None` = transparent (`08000000` and flag 1, matching
/// Vijeo: the bit in the color and the flag go together in 98% of the corpus). Works for any
/// color/`*_trans` pair across all shape classes.
pub fn paint(c: Option<Color>) -> (Color, u32) {
    match c {
        None => (Color::transparent(), 1),
        Some(c) => (Color(c.0 & !TRANSPARENT_BIT), 0),
    }
}

/// Per-language entry in `CLanguageDataList`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageEntry {
    /// Project language name ("Language1").
    pub language: Option<String>,
    /// Text. Multiple lines separated by LF (`\n`, no CR; newline in XML).
    pub text: Option<String>,
    /// Default language font (project-level; not exported to XML).
    pub language_font: Font,
    /// Text's own font (XML `<Font>`). `None` = inherit the language font.
    pub font: Option<Font>,
    /// XML UserLanguageID (1 = "L1").
    pub language_id: u32,
    /// Unidentified u32 (0 across the corpus).
    pub extra: u32,
}

/// `CLanguageDataList` (version 3): per-language texts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageDataList {
    pub version: u32,
    pub entries: Vec<LanguageEntry>,
}

impl LanguageDataList {
    fn parse(r: &mut Reader) -> R<LanguageDataList> {
        let version = r.u32()?;
        if version != 3 {
            return Err(format!("CLanguageDataList: unsupported version {version} at {:#x}", r.p - 4));
        }
        let n = r.u32()? as usize;
        if n > 1000 {
            return Err(format!("CLanguageDataList: {n} languages"));
        }
        let mut entries = Vec::with_capacity(n);
        for _ in 0..n {
            let language = rd_bstr(r)?;
            let text = rd_bstr(r)?;
            let language_font = Font::parse(r)?;
            let has = r.u32()?;
            let font = match has {
                0 => None,
                1 => Some(Font::parse(r)?),
                o => return Err(format!("CLanguageDataList: invalid font flag {o}")),
            };
            let language_id = r.u32()?;
            let extra = r.u32()?;
            entries.push(LanguageEntry { language, text, language_font, font, language_id, extra });
        }
        Ok(LanguageDataList { version, entries })
    }
    fn write(&self, w: &mut Writer) {
        w.u32(self.version);
        w.u32(self.entries.len() as u32);
        for e in &self.entries {
            wr_bstr(w, &e.language);
            wr_bstr(w, &e.text);
            e.language_font.write(w);
            match &e.font {
                None => w.u32(0),
                Some(f) => {
                    w.u32(1);
                    f.write(w);
                }
            }
            w.u32(e.language_id);
            w.u32(e.extra);
        }
    }
}

/// `CLanguageString` (version 2): text + optional font. In Text, only present when BitmapDisplay is enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageString {
    pub version: u32,
    pub text: Option<String>,
    pub font: Option<Font>,
}

impl LanguageString {
    fn parse(r: &mut Reader) -> R<LanguageString> {
        let version = r.u32()?;
        let text = rd_bstr(r)?;
        let has = r.u8()?;
        let font = if has != 0 { Some(Font::parse(r)?) } else { None };
        Ok(LanguageString { version, text, font })
    }
    fn write(&self, w: &mut Writer) {
        w.u32(self.version);
        wr_bstr(w, &self.text);
        w.u8(self.font.is_some() as u8);
        if let Some(f) = &self.font {
            f.write(w);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------
// Text (TextObject.dll, CTextObject, version 11)
// ---------------------------------------------------------------------------------------------------------

/// Horizontal alignment (`g_horzAlignMap`): Left 0, Center 1, Right 2.
pub const H_LEFT: u16 = 0;
pub const H_CENTER: u16 = 1;
pub const H_RIGHT: u16 = 2;
/// Vertical alignment (`g_vertAlignMap`): Top 0, Middle 1, Bottom 2.
pub const V_TOP: u16 = 0;
pub const V_MIDDLE: u16 = 1;
pub const V_BOTTOM: u16 = 2;
pub const H_ALIGN_XML: [&str; 3] = ["Left", "Center", "Right"];
pub const V_ALIGN_XML: [&str; 3] = ["Top", "Middle", "Bottom"];

/// Text object (XML `<Text HAlign VAlign>` with `<LanguageString>`, `<Font>`, and `<Style BackColor BackBlink LineColor
/// LineBlink LineStyle LineWidth TextColor TextBlink Color3D Blink3D TextLineSpacing GroupNumber OrderNumber
/// TextRotation>`).
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    pub version: u32,
    pub text_blink: Blink,
    pub back_blink: Blink,
    pub blink_3d: Blink,
    /// CDirection property (text direction; not exported to XML; 0 across the corpus).
    pub direction: u16,
    /// Line spacing in pixels (XML TextLineSpacing).
    pub line_spacing: u16,
    pub h_align: u16,
    pub v_align: u16,
    /// Rotation in quarter-turns (XML TextRotation = 90 × value).
    pub rotation: u32,
    pub text_color: Color,
    /// Text box background (transparent: `Color::transparent()` and `back_trans = 1`).
    pub back_color: Color,
    /// 3D emboss color (3D font style).
    pub color_3d: Color,
    pub text_trans: u32,
    pub back_trans: u32,
    pub trans_3d: u32,
    /// String ID in the project's language manager (Vijeo reassigns it on paste).
    pub string_id: u32,
    /// Save flags: 9 on clipboard (bit 0: texts embedded; bit 3: resets GroupNumber/OrderNumber on load).
    pub save_flags: u32,
    /// Per-language texts (present if `save_flags & 1 != 0`; `None` if Vijeo wrote "no list").
    pub languages: Option<LanguageDataList>,
    /// Text box border.
    pub line_color: Color,
    pub line_trans: u32,
    pub line_blink: Blink,
    pub line_width: u32,
    pub line_style: u32,
    /// BitmapDisplay (Vijeo bool: 0 / 0xFFFF).
    pub bitmap_display: u16,
    /// Tab group and order (XML GroupNumber/OrderNumber; -1/0 = ungrouped).
    pub group_number: i16,
    pub order_number: i16,
    /// Bitmap text (only if `bitmap_display != 0`).
    pub bitmap_string: Option<LanguageString>,
    pub back_gradient: Gradient,
    pub text_gradient: Gradient,
    pub line_gradient: Gradient,
}

impl Text {
    pub fn parse(b: &[u8]) -> R<Text> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version != 10 && version != 11 {
            return Err(format!("Text: unsupported version {version} (only 10..=11 are supported)"));
        }
        let text_blink = Blink::from_u16(r.u16()?);
        let back_blink = Blink::from_u16(r.u16()?);
        let blink_3d = Blink::from_u16(r.u16()?);
        let direction = r.u16()?;
        let line_spacing = r.u16()?;
        let h_align = r.u16()?;
        let v_align = r.u16()?;
        let rotation = r.u32()?;
        let text_color = Color(r.u32()?);
        let back_color = Color(r.u32()?);
        let color_3d = Color(r.u32()?);
        let text_trans = r.u32()?;
        let back_trans = r.u32()?;
        let trans_3d = r.u32()?;
        let string_id = r.u32()?;
        let save_flags = r.u32()?;
        let languages = if save_flags & 1 != 0 {
            if version >= 11 {
                match r.u32()? {
                    0 => None,
                    1 => Some(LanguageDataList::parse(&mut r)?),
                    o => return Err(format!("Text: invalid text list flag {o}")),
                }
            } else {
                Some(LanguageDataList::parse(&mut r)?)
            }
        } else {
            None
        };
        let line_color = Color(r.u32()?);
        let line_trans = r.u32()?;
        let line_blink = Blink::from_u16(r.u16()?);
        let line_width = r.u32()?;
        let line_style = r.u32()?;
        let bitmap_display = r.u16()?;
        let group_number = r.i16()?;
        let order_number = r.i16()?;
        let bitmap_string = if bitmap_display != 0 { Some(LanguageString::parse(&mut r)?) } else { None };
        let back_gradient = Gradient::parse(&mut r)?;
        let text_gradient = Gradient::parse(&mut r)?;
        let line_gradient = Gradient::parse(&mut r)?;
        end(&r, "Text")?;
        Ok(Text {
            version,
            text_blink,
            back_blink,
            blink_3d,
            direction,
            line_spacing,
            h_align,
            v_align,
            rotation,
            text_color,
            back_color,
            color_3d,
            text_trans,
            back_trans,
            trans_3d,
            string_id,
            save_flags,
            languages,
            line_color,
            line_trans,
            line_blink,
            line_width,
            line_style,
            bitmap_display,
            group_number,
            order_number,
            bitmap_string,
            back_gradient,
            text_gradient,
            line_gradient,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u16(self.text_blink.to_u16());
        w.u16(self.back_blink.to_u16());
        w.u16(self.blink_3d.to_u16());
        w.u16(self.direction);
        w.u16(self.line_spacing);
        w.u16(self.h_align);
        w.u16(self.v_align);
        w.u32(self.rotation);
        w.u32(self.text_color.0);
        w.u32(self.back_color.0);
        w.u32(self.color_3d.0);
        w.u32(self.text_trans);
        w.u32(self.back_trans);
        w.u32(self.trans_3d);
        w.u32(self.string_id);
        w.u32(self.save_flags);
        if self.save_flags & 1 != 0 {
            if self.version >= 11 {
                match &self.languages {
                    None => w.u32(0),
                    Some(l) => {
                        w.u32(1);
                        l.write(&mut w);
                    }
                }
            } else if let Some(l) = &self.languages {
                l.write(&mut w);
            }
        }
        w.u32(self.line_color.0);
        w.u32(self.line_trans);
        w.u16(self.line_blink.to_u16());
        w.u32(self.line_width);
        w.u32(self.line_style);
        w.u16(self.bitmap_display);
        w.i16(self.group_number);
        w.i16(self.order_number);
        if self.bitmap_display != 0 {
            match &self.bitmap_string {
                Some(s) => s.write(&mut w),
                None => LanguageString { version: 2, text: None, font: None }.write(&mut w),
            }
        }
        self.back_gradient.write(&mut w);
        self.text_gradient.write(&mut w);
        self.line_gradient.write(&mut w);
        w.o
    }

    /// Text of the first language entry, if present.
    pub fn text(&self) -> Option<&str> {
        self.languages.as_ref()?.entries.first()?.text.as_deref()
    }

    /// Updates the text for `language_id` (1 = L1). Lines are separated by LF (`\n`), matching
    /// Vijeo; CRLF is normalized to LF.
    pub fn set_text(&mut self, language_id: u32, text: &str) -> R<()> {
        let norm = text.replace("\r\n", "\n");
        let l = self.languages.as_mut().ok_or("text object has no language list")?;
        let e = l.entries.iter_mut().find(|e| e.language_id == language_id).ok_or("language not found")?;
        e.text = Some(norm);
        Ok(())
    }

    /// New text in language 1 ("Language1") with the most common corpus style: black on transparent
    /// background, no border, regular GPFontModern6x10, left-aligned and vertically centered.
    pub fn default_text(text: &str) -> Text {
        let norm = text.replace("\r\n", "\n");
        Text {
            version: 11,
            text_blink: Blink::None,
            back_blink: Blink::None,
            blink_3d: Blink::None,
            direction: 0,
            line_spacing: 0,
            h_align: H_LEFT,
            v_align: V_MIDDLE,
            rotation: 0,
            text_color: Color::BLACK,
            back_color: Color::transparent(),
            color_3d: Color(0x00FF_0000),
            text_trans: 0,
            back_trans: 1,
            trans_3d: 0,
            string_id: 0,
            save_flags: 9,
            languages: Some(LanguageDataList {
                version: 3,
                entries: vec![LanguageEntry {
                    language: Some("Language1".into()),
                    text: Some(norm),
                    language_font: Font::language_default(),
                    font: Some(Font::gp(9, false)),
                    language_id: 1,
                    extra: 0,
                }],
            }),
            line_color: Color(0x08FF_FFFF),
            line_trans: 1,
            line_blink: Blink::None,
            line_width: 1,
            line_style: 0,
            bitmap_display: 0,
            group_number: -1,
            order_number: 0,
            bitmap_string: None,
            back_gradient: Gradient::plain(0x0200_0000),
            text_gradient: Gradient::plain(0x02FF_FFFF),
            line_gradient: Gradient::plain(0x02FF_FFFF),
        }
    }

    /// First language's own font (exported to XML).
    pub fn font_mut(&mut self) -> Option<&mut Font> {
        self.languages.as_mut()?.entries.first_mut()?.font.as_mut()
    }
}

impl Font {
    /// Default font for "Language1" in corpus projects (regular GPFontModern8x13).
    pub fn language_default() -> Font {
        Font {
            version: 4,
            font_type: FONT_GP,
            style: STYLE_NORMAL,
            tt_height: -19,
            tt_width: 400,
            tt_face: Some("Arial".into()),
            gp_height: 13,
            gp_width: 8,
            gp_face: 10,
            charset: 0,
            agfa_size: -19,
            agfa_face: 4,
        }
    }
}

// ---------------------------------------------------------------------------------------------------------
// Line styling & text alignment property editing (Rectangle, Ellipse, Line, Polyline, Polygon, Arc, Text)
// ---------------------------------------------------------------------------------------------------------

/// Line stroke style (`LineStyle` in Vijeo-Designer 6.3 `public.xsd`, values `0..=5`, matching Win32 GDI `PS_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineStyle {
    #[default]
    Solid = 0,
    Dash = 1,
    Dot = 2,
    DashDot = 3,
    DashDotDot = 4,
    Invisible = 5,
}

impl LineStyle {
    pub fn from_u32(v: u32) -> Option<LineStyle> {
        Some(match v {
            0 => LineStyle::Solid,
            1 => LineStyle::Dash,
            2 => LineStyle::Dot,
            3 => LineStyle::DashDot,
            4 => LineStyle::DashDotDot,
            5 => LineStyle::Invisible,
            _ => return None,
        })
    }

    pub fn to_u32(self) -> u32 {
        self as u32
    }

    pub fn to_u16(self) -> u16 {
        self as u16
    }

    pub fn as_str(self) -> &'static str {
        match self {
            LineStyle::Solid => "Solid",
            LineStyle::Dash => "Dash",
            LineStyle::Dot => "Dot",
            LineStyle::DashDot => "DashDot",
            LineStyle::DashDotDot => "DashDotDot",
            LineStyle::Invisible => "Invisible",
        }
    }

    /// Parses a line style by name (`solid`, `dash`, `dot`, `dash_dot`, `dash_dot_dot`, `invisible`/`none`)
    /// or integer code (`0..=5`).
    pub fn parse_str(raw: &str) -> R<LineStyle> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "0" | "solid" => Ok(LineStyle::Solid),
            "1" | "dash" | "dashed" => Ok(LineStyle::Dash),
            "2" | "dot" | "dotted" => Ok(LineStyle::Dot),
            "3" | "dashdot" | "dash_dot" | "dash-dot" => Ok(LineStyle::DashDot),
            "4" | "dashdotdot" | "dash_dot_dot" | "dash-dot-dot" => Ok(LineStyle::DashDotDot),
            "5" | "invisible" | "none" | "null" => Ok(LineStyle::Invisible),
            other => Err(format!(
                "invalid line_style '{other}' (expected solid/0, dash/1, dot/2, dash_dot/3, dash_dot_dot/4, or invisible/5)"
            )),
        }
    }
}

/// Parses horizontal alignment (`left`/`0`, `center`/`middle`/`1`, `right`/`2`).
pub fn parse_h_align(raw: &str) -> R<u16> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "0" | "left" => Ok(H_LEFT),
        "1" | "center" | "centre" | "middle" => Ok(H_CENTER),
        "2" | "right" => Ok(H_RIGHT),
        other => Err(format!("invalid h_align '{other}' (expected left/0, center/1, or right/2)")),
    }
}

/// Parses vertical alignment (`top`/`0`, `middle`/`center`/`1`, `bottom`/`2`).
pub fn parse_v_align(raw: &str) -> R<u16> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "0" | "top" => Ok(V_TOP),
        "1" | "middle" | "center" | "centre" => Ok(V_MIDDLE),
        "2" | "bottom" => Ok(V_BOTTOM),
        other => Err(format!("invalid v_align '{other}' (expected top/0, middle/1, or bottom/2)")),
    }
}

/// Parses a `text_align` shorthand into `(h_align, v_align)`.
///
/// Accepts:
/// - Single horizontal token: `"left"`, `"center"`, `"right"` -> `(Some(h), None)`.
/// - Single vertical token: `"top"`, `"middle"`, `"bottom"` -> `(None, Some(v))`.
/// - Two-token combinations separated by whitespace, `,`, `-`, or `_` (e.g. `"left top"`, `"center,middle"`,
///   `"right_bottom"`, `"top-left"`).
pub fn parse_text_align(raw: &str) -> R<(Option<u16>, Option<u16>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("text_align cannot be empty".into());
    }
    let tokens: Vec<String> = trimmed
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '-' | '_' | '/'))
        .filter(|t| !t.is_empty())
        .map(|t| t.to_ascii_lowercase())
        .collect();
    if tokens.is_empty() || tokens.len() > 2 {
        return Err(format!(
            "invalid text_align '{trimmed}' (expected left/center/right, top/middle/bottom, or a pair like 'center middle')"
        ));
    }
    if tokens.len() == 1 {
        return match tokens[0].as_str() {
            "left" => Ok((Some(H_LEFT), None)),
            "center" | "centre" => Ok((Some(H_CENTER), None)),
            "right" => Ok((Some(H_RIGHT), None)),
            "top" => Ok((None, Some(V_TOP))),
            "middle" => Ok((None, Some(V_MIDDLE))),
            "bottom" => Ok((None, Some(V_BOTTOM))),
            other => Err(format!(
                "invalid text_align '{other}' (expected left/center/right or top/middle/bottom)"
            )),
        };
    }
    let mut h: Option<u16> = None;
    let mut v: Option<u16> = None;
    for tok in &tokens {
        match tok.as_str() {
            "left" if h.is_none() => h = Some(H_LEFT),
            "right" if h.is_none() => h = Some(H_RIGHT),
            "top" if v.is_none() => v = Some(V_TOP),
            "bottom" if v.is_none() => v = Some(V_BOTTOM),
            "center" | "centre" => {
                if h.is_none() {
                    h = Some(H_CENTER);
                } else if v.is_none() {
                    v = Some(V_MIDDLE);
                } else {
                    return Err(format!("duplicate alignment token '{tok}' in '{trimmed}'"));
                }
            }
            "middle" => {
                if v.is_none() {
                    v = Some(V_MIDDLE);
                } else if h.is_none() {
                    h = Some(H_CENTER);
                } else {
                    return Err(format!("duplicate alignment token '{tok}' in '{trimmed}'"));
                }
            }
            _ => {
                return Err(format!(
                    "invalid text_align '{trimmed}' (expected combination of left/center/right and top/middle/bottom)"
                ));
            }
        }
    }
    Ok((h, v))
}

/// Parses a shape `line_width` value in pixels (`1..=9`, matching Vijeo-Designer 6.3 `public.xsd`).
pub fn parse_line_width(raw: &str) -> R<f64> {
    let clean = raw.trim().trim_end_matches("px").trim();
    let v: f64 = clean
        .parse()
        .map_err(|_| format!("invalid line_width '{raw}' (expected number in 1..=9)"))?;
    if !v.is_finite() || !(1.0..=9.0).contains(&v) {
        return Err(format!("line_width {v} out of range (expected 1..=9)"));
    }
    Ok(v)
}

fn parse_arrows_str(raw: &str) -> R<Arrows> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "0" | "none" => Ok(Arrows::None),
        "1" | "start" => Ok(Arrows::Start),
        "2" | "end" => Ok(Arrows::End),
        "3" | "both" => Ok(Arrows::Both),
        other => Err(format!("invalid arrows '{other}' (expected none, start, end, or both)")),
    }
}

fn parse_rec_shape_str(raw: &str) -> R<RecShape> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "0" | "normal" | "square" => Ok(RecShape::Normal),
        "1" | "rounded" | "round" => Ok(RecShape::Rounded),
        "2" | "cut" | "chamfer" => Ok(RecShape::Cut),
        other => Err(format!("invalid corner_shape '{other}' (expected normal, rounded, or cut)")),
    }
}

/// Returns `true` if `key` is a shape/line styling or text layout property handled by
/// [`set_shape_properties`].
pub fn is_shape_property_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "line_width"
            | "linewidth"
            | "line_style"
            | "linestyle"
            | "pattern"
            | "arrows"
            | "corner_shape"
            | "rec_shape"
            | "recshape"
            | "line_spacing"
            | "linespacing"
            | "text_line_spacing"
            | "rotation"
            | "text_rotation"
            | "textrotation"
    )
}

/// Returns `true` if `key` is a text alignment or `word_wrap` property key.
pub fn is_text_layout_property_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "text_align"
            | "textalign"
            | "align"
            | "h_align"
            | "halign"
            | "horz_align"
            | "horzalign"
            | "horizontal_align"
            | "v_align"
            | "valign"
            | "vert_align"
            | "vertalign"
            | "vertical_align"
            | "word_wrap"
            | "wordwrap"
    )
}

/// Edits line styling (`line_width`, `line_style`, `pattern`, `arrows`, `corner_shape`) and `Text`
/// layout properties (`h_align`, `v_align`, `text_align`, `line_spacing`, `rotation`) on basic
/// graphical shapes (`Rectangle`, `Circle`, `Line`, `Polyline`, `Polygon`, `Arc`, `Text`).
pub fn set_shape_properties(
    node: &mut crate::objects::Node,
    props: &std::collections::BTreeMap<String, String>,
) -> R<Vec<String>> {
    if props.is_empty() {
        return Err("no properties specified".into());
    }
    let kind = node.kind();
    let name = node.name();
    let mut changes = Vec::new();
    match kind.as_str() {
        "Rectangle" => {
            let mut r = Rectangle::parse(node.class_data())?;
            for (k, v) in props {
                match k.to_ascii_lowercase().as_str() {
                    "line_width" | "linewidth" => {
                        let w = parse_line_width(v)?;
                        r.line_width = w;
                        changes.push(format!("line_width = {w}"));
                    }
                    "line_style" | "linestyle" => {
                        let ls = LineStyle::parse_str(v)?;
                        r.line_style = ls.to_u32();
                        changes.push(format!("line_style = {}", ls.as_str()));
                    }
                    "pattern" => {
                        let p: u16 = v
                            .trim()
                            .parse()
                            .map_err(|_| format!("invalid pattern '{v}' (expected integer 0..=255)"))?;
                        r.pattern = p;
                        changes.push(format!("pattern = {p}"));
                    }
                    "corner_shape" | "rec_shape" | "recshape" => {
                        let sh = parse_rec_shape_str(v)?;
                        r.shape = sh;
                        changes.push(format!("corner_shape = {}", sh.xml()));
                    }
                    _ => {
                        return Err(format!(
                            "Rectangle '{name}' does not support property '{k}' (supported: line_width, line_style, pattern, corner_shape)"
                        ));
                    }
                }
            }
            node.set_class_data(&r.write())?;
        }
        "Circle" => {
            let mut e = Ellipse::parse(node.class_data())?;
            for (k, v) in props {
                match k.to_ascii_lowercase().as_str() {
                    "line_width" | "linewidth" => {
                        let w = parse_line_width(v)?;
                        e.line_width = w;
                        changes.push(format!("line_width = {w}"));
                    }
                    "line_style" | "linestyle" => {
                        let ls = LineStyle::parse_str(v)?;
                        e.line_style = ls.to_u16();
                        changes.push(format!("line_style = {}", ls.as_str()));
                    }
                    "pattern" => {
                        let p: u16 = v
                            .trim()
                            .parse()
                            .map_err(|_| format!("invalid pattern '{v}' (expected integer 0..=255)"))?;
                        e.pattern = p;
                        changes.push(format!("pattern = {p}"));
                    }
                    _ => {
                        return Err(format!(
                            "Circle '{name}' does not support property '{k}' (supported: line_width, line_style, pattern)"
                        ));
                    }
                }
            }
            node.set_class_data(&e.write())?;
        }
        "Line" => {
            let mut l = Line::parse(node.class_data())?;
            for (k, v) in props {
                match k.to_ascii_lowercase().as_str() {
                    "line_width" | "linewidth" => {
                        let w = parse_line_width(v)?;
                        l.line_width = w;
                        changes.push(format!("line_width = {w}"));
                    }
                    "line_style" | "linestyle" => {
                        let ls = LineStyle::parse_str(v)?;
                        l.line_style = ls.to_u32();
                        changes.push(format!("line_style = {}", ls.as_str()));
                    }
                    "arrows" => {
                        let a = parse_arrows_str(v)?;
                        l.arrows = a;
                        changes.push(format!("arrows = {}", a.xml()));
                    }
                    _ => {
                        return Err(format!(
                            "Line '{name}' does not support property '{k}' (supported: line_width, line_style, arrows)"
                        ));
                    }
                }
            }
            node.set_class_data(&l.write())?;
        }
        "Polyline" => {
            let mut p = Polyline::parse(node.class_data())?;
            for (k, v) in props {
                match k.to_ascii_lowercase().as_str() {
                    "line_width" | "linewidth" => {
                        let w = parse_line_width(v)?;
                        p.line_width = w;
                        changes.push(format!("line_width = {w}"));
                    }
                    "line_style" | "linestyle" => {
                        let ls = LineStyle::parse_str(v)?;
                        p.line_style = ls.to_u32();
                        changes.push(format!("line_style = {}", ls.as_str()));
                    }
                    "arrows" => {
                        let a = parse_arrows_str(v)?;
                        p.arrows = a;
                        changes.push(format!("arrows = {}", a.xml()));
                    }
                    _ => {
                        return Err(format!(
                            "Polyline '{name}' does not support property '{k}' (supported: line_width, line_style, arrows)"
                        ));
                    }
                }
            }
            node.set_class_data(&p.write())?;
        }
        "Polygon" => {
            let mut p = Polygon::parse(node.class_data())?;
            for (k, v) in props {
                match k.to_ascii_lowercase().as_str() {
                    "line_width" | "linewidth" => {
                        let w = parse_line_width(v)?;
                        p.line_width = w;
                        changes.push(format!("line_width = {w}"));
                    }
                    "line_style" | "linestyle" => {
                        let ls = LineStyle::parse_str(v)?;
                        p.line_style = ls.to_u32();
                        changes.push(format!("line_style = {}", ls.as_str()));
                    }
                    "pattern" => {
                        let pat: u16 = v
                            .trim()
                            .parse()
                            .map_err(|_| format!("invalid pattern '{v}' (expected integer 0..=255)"))?;
                        p.pattern = pat;
                        changes.push(format!("pattern = {pat}"));
                    }
                    _ => {
                        return Err(format!(
                            "Polygon '{name}' does not support property '{k}' (supported: line_width, line_style, pattern)"
                        ));
                    }
                }
            }
            node.set_class_data(&p.write())?;
        }
        "Arc" => {
            let mut a = super::arc::Arc::parse(node.class_data())?;
            for (k, v) in props {
                match k.to_ascii_lowercase().as_str() {
                    "line_width" | "linewidth" => {
                        let w = parse_line_width(v)?;
                        a.line_width = w;
                        changes.push(format!("line_width = {w}"));
                    }
                    "line_style" | "linestyle" => {
                        let ls = LineStyle::parse_str(v)?;
                        a.line_style = ls.to_u32();
                        changes.push(format!("line_style = {}", ls.as_str()));
                    }
                    _ => {
                        return Err(format!(
                            "Arc '{name}' does not support property '{k}' (supported: line_width, line_style)"
                        ));
                    }
                }
            }
            node.set_class_data(&a.write())?;
        }
        "Text" => {
            let mut t = Text::parse(node.class_data())?;
            for (k, v) in props {
                match k.to_ascii_lowercase().as_str() {
                    "word_wrap" | "wordwrap" => {
                        return Err(format!(
                            "Text '{name}': Vijeo-Designer 6.3 does not support a binary word_wrap flag (insert explicit '\\n' line breaks in the text instead)"
                        ));
                    }
                    "text_align" | "textalign" | "align" => {
                        let (ha, va) = parse_text_align(v)?;
                        if let Some(h) = ha {
                            t.h_align = h;
                            changes.push(format!("h_align = {}", H_ALIGN_XML[h as usize]));
                        }
                        if let Some(va_code) = va {
                            t.v_align = va_code;
                            changes.push(format!("v_align = {}", V_ALIGN_XML[va_code as usize]));
                        }
                    }
                    "h_align" | "halign" | "horz_align" | "horzalign" | "horizontal_align" => {
                        let h = parse_h_align(v)?;
                        t.h_align = h;
                        changes.push(format!("h_align = {}", H_ALIGN_XML[h as usize]));
                    }
                    "v_align" | "valign" | "vert_align" | "vertalign" | "vertical_align" => {
                        let va_code = parse_v_align(v)?;
                        t.v_align = va_code;
                        changes.push(format!("v_align = {}", V_ALIGN_XML[va_code as usize]));
                    }
                    "line_width" | "linewidth" => {
                        let w = parse_line_width(v)?;
                        let wu = w.round() as u32;
                        t.line_width = wu;
                        changes.push(format!("line_width = {wu}"));
                    }
                    "line_style" | "linestyle" => {
                        let ls = LineStyle::parse_str(v)?;
                        t.line_style = ls.to_u32();
                        changes.push(format!("line_style = {}", ls.as_str()));
                    }
                    "line_spacing" | "linespacing" | "text_line_spacing" => {
                        let sp: u16 = v
                            .trim()
                            .parse()
                            .map_err(|_| format!("invalid line_spacing '{v}' (expected integer 0..=255)"))?;
                        if sp > 255 {
                            return Err(format!("line_spacing {sp} out of range (0..=255)"));
                        }
                        t.line_spacing = sp;
                        changes.push(format!("line_spacing = {sp}"));
                    }
                    "rotation" | "text_rotation" | "textrotation" => {
                        let q = match v.trim() {
                            "0" => 0u32,
                            "90" | "1" => 1,
                            "180" | "2" => 2,
                            "270" | "3" => 3,
                            other => return Err(format!("invalid rotation '{other}' (expected 0, 90, 180, or 270)")),
                        };
                        t.rotation = q;
                        changes.push(format!("rotation = {}deg", q * 90));
                    }
                    _ => {
                        return Err(format!(
                            "Text '{name}' does not support property '{k}' (supported: text_align, h_align, v_align, line_width, line_style, line_spacing, rotation)"
                        ));
                    }
                }
            }
            node.set_class_data(&t.write())?;
        }
        other => {
            return Err(format!(
                "'{name}' ({other}) does not support shape styling properties (supported on: Rectangle, Circle, Line, Polyline, Polygon, Arc, Text)"
            ));
        }
    }
    Ok(changes)
}

#[cfg(test)]
mod style_and_align_tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::objects::{guid_bytes, Node, EMPTY_EXTENSION};
    use crate::widgets::arc::{Arc, GUID_ARC};

    #[test]
    fn line_style_and_alignment_parsers_cover_all_values() {
        for (s, expected) in [
            ("solid", LineStyle::Solid),
            ("0", LineStyle::Solid),
            ("dash", LineStyle::Dash),
            ("dashed", LineStyle::Dash),
            ("dot", LineStyle::Dot),
            ("dotted", LineStyle::Dot),
            ("dash_dot", LineStyle::DashDot),
            ("dashdot", LineStyle::DashDot),
            ("dash_dot_dot", LineStyle::DashDotDot),
            ("invisible", LineStyle::Invisible),
            ("none", LineStyle::Invisible),
            ("5", LineStyle::Invisible),
        ] {
            assert_eq!(LineStyle::parse_str(s).unwrap(), expected);
        }
        assert!(LineStyle::parse_str("wavy").is_err());

        assert_eq!(parse_h_align("left").unwrap(), 0);
        assert_eq!(parse_h_align("center").unwrap(), 1);
        assert_eq!(parse_h_align("right").unwrap(), 2);
        assert!(parse_h_align("justify").is_err());

        assert_eq!(parse_v_align("top").unwrap(), 0);
        assert_eq!(parse_v_align("middle").unwrap(), 1);
        assert_eq!(parse_v_align("bottom").unwrap(), 2);
        assert!(parse_v_align("baseline").is_err());

        assert_eq!(parse_text_align("top_left").unwrap(), (Some(0), Some(0)));
        assert_eq!(parse_text_align("bottom-right").unwrap(), (Some(2), Some(2)));
        assert_eq!(parse_text_align("center").unwrap(), (Some(1), None));
        assert_eq!(parse_text_align("middle").unwrap(), (None, Some(1)));

        assert_eq!(parse_line_width("1").unwrap(), 1.0);
        assert_eq!(parse_line_width("9").unwrap(), 9.0);
        assert!(parse_line_width("0").is_err());
        assert!(parse_line_width("10").is_err());
    }

    #[test]
    fn set_shape_properties_all_seven_shape_classes() {
        // Rectangle
        let mut rect_node = Node::new_leaf(
            guid_bytes(GUID_RECTANGLE).unwrap(),
            "Rect01",
            [10, 20, 100, 50],
            &EMPTY_EXTENSION,
            &Rectangle::default_rectangle(100, 50).write(),
        )
        .unwrap();
        let props: BTreeMap<String, String> = [
            ("line_width".into(), "4".into()),
            ("line_style".into(), "dash_dot".into()),
            ("pattern".into(), "2".into()),
            ("corner_shape".into(), "rounded".into()),
        ]
        .into();
        let ch = set_shape_properties(&mut rect_node, &props).unwrap();
        assert_eq!(ch.len(), 4);
        let r = Rectangle::parse(rect_node.class_data()).unwrap();
        assert_eq!((r.line_width, r.line_style, r.pattern, r.shape), (4.0, 3, 2, RecShape::Rounded));

        // Circle / Ellipse
        let mut circ_node = Node::new_leaf(
            guid_bytes(GUID_ELLIPSE).unwrap(),
            "Circ01",
            [10, 20, 60, 60],
            &EMPTY_EXTENSION,
            &Ellipse::default_ellipse().write(),
        )
        .unwrap();
        let props: BTreeMap<String, String> = [
            ("line_width".into(), "3".into()),
            ("line_style".into(), "dot".into()),
            ("pattern".into(), "1".into()),
        ]
        .into();
        set_shape_properties(&mut circ_node, &props).unwrap();
        let e = Ellipse::parse(circ_node.class_data()).unwrap();
        assert_eq!((e.line_width, e.line_style, e.pattern), (3.0, 2, 1));

        // Line
        let mut line_node = Node::new_leaf(
            guid_bytes(GUID_LINE).unwrap(),
            "Line01",
            [0, 0, 100, 10],
            &EMPTY_EXTENSION,
            &Line::default_line(0, 0, 100, 10).write(),
        )
        .unwrap();
        let props: BTreeMap<String, String> = [
            ("line_width".into(), "5".into()),
            ("line_style".into(), "dash".into()),
            ("arrows".into(), "both".into()),
        ]
        .into();
        set_shape_properties(&mut line_node, &props).unwrap();
        let l = Line::parse(line_node.class_data()).unwrap();
        assert_eq!((l.line_width, l.line_style, l.arrows), (5.0, 1, Arrows::Both));

        // Polyline
        let mut pl = Polyline {
            version: 2,
            line_color: Color(0),
            back_color: Color(0),
            line_blink: Blink::None,
            back_blink: Blink::None,
            line_width: 1.0,
            line_style: 0,
            back_trans: 0,
            line_trans: 0,
            arrows: Arrows::None,
            points: vec![(0.0, 0.0), (50.0, 50.0), (100.0, 0.0)],
            reserved: 0,
            shading: Some(0),
        };
        let mut pl_node =
            Node::new_leaf(guid_bytes(GUID_POLYLINE).unwrap(), "Poly01", [0, 0, 101, 51], &EMPTY_EXTENSION, &pl.write())
                .unwrap();
        let props: BTreeMap<String, String> = [
            ("line_width".into(), "2".into()),
            ("line_style".into(), "dash_dot_dot".into()),
            ("arrows".into(), "end".into()),
        ]
        .into();
        set_shape_properties(&mut pl_node, &props).unwrap();
        pl = Polyline::parse(pl_node.class_data()).unwrap();
        assert_eq!((pl.line_width, pl.line_style, pl.arrows), (2.0, 4, Arrows::End));

        // Polygon
        let mut pg = Polygon {
            version: 2,
            fore_color: Color(0),
            line_color: Color(0),
            back_color: Color(0),
            fore_blink: Blink::None,
            line_blink: Blink::None,
            back_blink: Blink::None,
            line_width: 1.0,
            line_style: 0,
            pattern: 0,
            back_trans: 0,
            fore_trans: 0,
            line_trans: 0,
            points: vec![(0.0, 0.0), (50.0, 0.0), (25.0, 50.0), (0.0, 0.0)],
            reserved: 0,
            fore_gradient: None,
            line_gradient: None,
        };
        let mut pg_node =
            Node::new_leaf(guid_bytes(GUID_POLYGON).unwrap(), "Gon01", [0, 0, 51, 51], &EMPTY_EXTENSION, &pg.write())
                .unwrap();
        let props: BTreeMap<String, String> = [
            ("line_width".into(), "6".into()),
            ("line_style".into(), "invisible".into()),
        ]
        .into();
        set_shape_properties(&mut pg_node, &props).unwrap();
        pg = Polygon::parse(pg_node.class_data()).unwrap();
        assert_eq!((pg.line_width, pg.line_style), (6.0, 5));

        // Arc
        let arc = Arc::default_arc();
        let mut arc_node =
            Node::new_leaf(guid_bytes(GUID_ARC).unwrap(), "Arc01", [0, 0, 80, 80], &EMPTY_EXTENSION, &arc.write())
                .unwrap();
        let props: BTreeMap<String, String> = [
            ("line_width".into(), "7".into()),
            ("line_style".into(), "dash".into()),
        ]
        .into();
        set_shape_properties(&mut arc_node, &props).unwrap();
        let arc2 = Arc::parse(arc_node.class_data()).unwrap();
        assert_eq!((arc2.line_width, arc2.line_style), (7.0, 1));

        // Text: alignment + line styling + rotation + explicit word_wrap error.
        let mut txt_node = Node::new_leaf(
            guid_bytes(GUID_TEXT).unwrap(),
            "Txt01",
            [0, 0, 120, 40],
            &EMPTY_EXTENSION,
            &Text::default_text("Hello").write(),
        )
        .unwrap();
        let props: BTreeMap<String, String> = [
            ("text_align".into(), "bottom_right".into()),
            ("line_width".into(), "2".into()),
            ("line_style".into(), "solid".into()),
            ("line_spacing".into(), "4".into()),
            ("rotation".into(), "90".into()),
        ]
        .into();
        set_shape_properties(&mut txt_node, &props).unwrap();
        let t = Text::parse(txt_node.class_data()).unwrap();
        assert_eq!((t.h_align, t.v_align, t.line_width, t.line_style, t.line_spacing, t.rotation), (2, 2, 2, 0, 4, 1));

        let ww: BTreeMap<String, String> = [("word_wrap".into(), "true".into())].into();
        let err = set_shape_properties(&mut txt_node, &ww).unwrap_err();
        assert!(err.contains("word_wrap"), "{err}");
    }
}
