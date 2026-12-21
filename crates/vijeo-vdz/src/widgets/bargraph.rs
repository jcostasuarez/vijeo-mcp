//! Bar graph (`BarGraph.dll`, version 3, XML `<BarGraph>`): displays an analog variable as a
//! proportional bar between a min and max range (`Expr`), with growth direction, scale divisions, alarm
//! zones, labels (`LabelStorage`), color table (`ColorBlock`), and native style (`BarGraph_0001`, ...).
//!
//! Verified byte-for-byte against `docs/reference/vd-6.3/corpus/analogicalarm/analogicalarm.SwxCF`.
#![allow(dead_code)]

use std::collections::BTreeMap;

use super::anim;
use super::bin::{Reader, Writer, R};
use super::expr::{Expr, ValueKind};
use super::hmi::{ColorBlock, ImageInfo, LabelStorage, NativePart};
use crate::objects::Node;

/// Class GUID for BarGraph (`BarGraph.dll`).
pub const GUID_BAR_GRAPH: &str = "{1231AE6C-E4DB-415C-B71B-086B3BC2788B}";

const END_MARK: u32 = 0x1CED_50DA;

/// Color columns observed in the `ColorBlock` table of `BarGraph` / `Meter` (row 1 = Normal).
pub mod bar_col {
    pub const PLATE_COLOR: u32 = 0x100;
    pub const SCALE_COLOR: u32 = 0x101;
    pub const BACK_COLOR: u32 = 0x102;
    pub const FRAME_COLOR: u32 = 0x104;
    pub const BORDER_COLOR: u32 = 0x105;
    pub const TEXT_COLOR: u32 = 0x106;
    pub const BAR_COLOR: u32 = 0x107;
}

/// Bar growth direction / orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarDirection {
    Left,
    Right,
    Up,
    Down,
    BothFromCenter,
    OneFromCenter,
    Other(u16),
}

impl BarDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            BarDirection::Left => "Left",
            BarDirection::Right => "Right",
            BarDirection::Up => "Up",
            BarDirection::Down => "Down",
            BarDirection::BothFromCenter => "BothFromCenter",
            BarDirection::OneFromCenter => "OneFromCenter",
            BarDirection::Other(_) => "Other",
        }
    }
}

/// Numeric scale label formatting written by `BarGraph.dll` when `labels.kind` is `AUTO` (1)
/// or `FLOATING` (2) (`CLabelStorage::IsAutoOrFloating`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarLabelNumFormat {
    pub display_format: u8,
    pub sign_flags: u8,
    pub digits: u16,
    pub decimals: u16,
    pub scale_factor: u16,
}

impl BarLabelNumFormat {
    pub fn default_vijeo() -> Self {
        Self { display_format: 5, sign_flags: 3, digits: 0, decimals: 3, scale_factor: 0 }
    }
    pub fn parse(r: &mut Reader) -> R<Self> {
        Ok(Self {
            display_format: r.u8()?,
            sign_flags: r.u8()?,
            digits: r.u16()?,
            decimals: r.u16()?,
            scale_factor: r.u16()?,
        })
    }
    pub fn write(&self, w: &mut Writer) {
        w.u8(self.display_format);
        w.u8(self.sign_flags);
        w.u16(self.digits);
        w.u16(self.decimals);
        w.u16(self.scale_factor);
    }
}

/// Class data for a `BarGraph` (`BarGraph.dll`, version 3).
#[derive(Debug, Clone, PartialEq)]
pub struct BarGraph {
    pub version: u32,
    /// Save flags (0 in `.SwxCF`, bit 0 = embedded libraries/texts in clipboard).
    pub save_flags: u8,
    /// Header configuration/style flags:
    /// - bit 0 (`0x01`): auto range (omits `min_expr` and `max_expr`)
    /// - bit 1 (`0x02`): has `base_expr`
    /// - bit 2 (`0x04`): display major scale (`major_divisions`/`major_length_pct`/`major_width`/`scale_flags`)
    /// - bit 3 (`0x08`): display minor ticks (`minor_divisions`/`minor_length_pct`/`minor_width`)
    /// - bit 4 (`0x10`): horizontal orientation
    /// - bit 5 (`0x20`): has `bar_style`
    pub style_flags: u8,
    pub reserved_hdr: u16,
    /// Expression for the displayed analog variable.
    pub variable: Expr,
    /// Expression for the minimum range value (serialized when `style_flags & 0x01 == 0`).
    pub min_expr: Expr,
    /// Expression for the maximum range value (serialized when `style_flags & 0x01 == 0`).
    pub max_expr: Expr,
    /// Native StartPoint. Orientation is stored separately in `style_flags` bit 4.
    pub start_point: u16,
    /// Optional reference/base expression (serialized when `style_flags & 0x02 != 0`).
    pub base_expr: Option<Expr>,
    /// Bar type / style (serialized when `style_flags & 0x20 != 0`).
    pub bar_style: u16,
    pub display_mode: u16,
    /// Major scale divisions (default 10; serialized when `style_flags & 0x04 != 0`).
    pub major_divisions: u16,
    /// Length of the major tick marks (default 70%; serialized when `style_flags & 0x04 != 0`).
    pub major_length_pct: u16,
    /// Width of the major tick marks (serialized when `style_flags & 0x04 != 0`).
    pub major_width: u16,
    /// Scale tick flags (serialized when `style_flags & 0x04 != 0`).
    pub scale_flags: u8,
    /// Number of minor divisions (serialized when `style_flags & 0x08 != 0`).
    pub minor_divisions: u16,
    /// Length of the minor tick marks (default 50%; serialized when `style_flags & 0x08 != 0`).
    pub minor_length_pct: u16,
    /// Width of the minor tick marks (serialized when `style_flags & 0x08 != 0`).
    pub minor_width: u16,
    /// BarGraphIndicatorSize (default 50%).
    pub bar_width_pct: u16,
    /// Background/plate image info (`CImageInfo`).
    pub image: ImageInfo,
    /// Whether image transparency color is enabled.
    pub trans_color_enabled: u8,
    /// Transparent color (`COLORREF`, default `0x007B08FF`).
    pub trans_color: u32,
    /// Alarm threshold flags (bits 1..=4 gate `alarm_exprs[0..4]`).
    pub alarm_flags: u8,
    /// Optional alarm band expressions (LowLow, Low, High, HighHigh) gated by `alarm_flags` bits 1..=4.
    pub alarm_exprs: [Option<Expr>; 4],
    /// Scale label storage (`CLabelStorage`).
    pub labels: LabelStorage,
    /// Label position (4 = Bottom, 5 = Left; serialized when `labels.kind != 0`).
    pub label_location: Option<u8>,
    /// Numeric format for auto/floating labels (serialized when `labels.kind` is 1 or 2).
    pub label_num_format: Option<BarLabelNumFormat>,
    /// Display/auxiliary feature flags (bit 0 = title label, bit 2 = low limit, bit 3 = high limit, bit 4 = target).
    pub display_flags: u8,
    /// Auxiliary step/enable expression (default `"1"`).
    pub scale_expr: Expr,
    /// Optional title label + position (`display_flags & 0x01`).
    pub title_label: Option<(LabelStorage, u16)>,
    /// Optional low limit expression (`display_flags & 0x04`).
    pub low_limit_expr: Option<Expr>,
    /// Optional high limit expression + mode (`display_flags & 0x08`).
    pub high_limit_expr: Option<(Expr, u16)>,
    /// Optional target/setpoint expression (`display_flags & 0x10`).
    pub target_expr: Option<Expr>,
    /// Auxiliary string preceding the color block.
    pub aux_bstr: String,
    /// Color table for plate, frame, bar, and alarm bands (`CColorLibrary`, 7 rows).
    pub colors: ColorBlock,
    /// Security group (`SecurityGroup`).
    pub security_group: String,
    /// Native style name (e.g., `"BarGraph_0001"`).
    pub style_name: String,
    /// Optional clipboard native part trailer (present only if extra bytes follow `END_MARK`).
    pub native_part: Option<NativePart>,
}

fn expr_var_name(e: &Expr) -> Option<String> {
    if let Some(first) = e.referenced_vars().into_iter().next() {
        return Some(first);
    }
    let s = e.compiled.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(v) = s.strip_prefix("TagDB.") {
        let v = v.split('.').next().unwrap_or(v).trim();
        if !v.is_empty() {
            return Some(v.to_owned());
        }
    }
    None
}

impl BarGraph {
    pub fn parse(b: &[u8]) -> R<BarGraph> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version != 3 {
            return Err(format!("BarGraph: unsupported version {version} (expected 3)"));
        }
        let save_flags = r.u8()?;
        let style_flags = r.u8()?;
        let reserved_hdr = r.u16()?;
        let variable = Expr::parse(&mut r)?;
        let (min_expr, max_expr) = if style_flags & 0x01 == 0 {
            (Expr::parse(&mut r)?, Expr::parse(&mut r)?)
        } else {
            (Expr::constant("0", ""), Expr::constant("100", ""))
        };
        let start_point = r.u16()?;
        let base_expr = if style_flags & 0x02 != 0 { Some(Expr::parse(&mut r)?) } else { None };
        let bar_style = if style_flags & 0x20 != 0 { r.u16()? } else { 0 };
        let display_mode = r.u16()?;
        let (major_divisions, major_length_pct, major_width, scale_flags) = if style_flags & 0x04 != 0 {
            (r.u16()?, r.u16()?, r.u16()?, r.u8()?)
        } else {
            (0, 0, 0, 0)
        };
        let (minor_divisions, minor_length_pct, minor_width) = if style_flags & 0x08 != 0 {
            (r.u16()?, r.u16()?, r.u16()?)
        } else {
            (0, 0, 0)
        };
        let bar_width_pct = r.u16()?;
        let image = ImageInfo::parse(&mut r, save_flags as u32)?;
        let trans_color_enabled = r.u8()?;
        let trans_color = r.u32()?;
        let alarm_flags = r.u8()?;
        let alarm_exprs = [
            if alarm_flags & 0x02 != 0 { Some(Expr::parse(&mut r)?) } else { None },
            if alarm_flags & 0x04 != 0 { Some(Expr::parse(&mut r)?) } else { None },
            if alarm_flags & 0x08 != 0 { Some(Expr::parse(&mut r)?) } else { None },
            if alarm_flags & 0x10 != 0 { Some(Expr::parse(&mut r)?) } else { None },
        ];
        let labels = LabelStorage::parse(&mut r, save_flags as u32)?;
        let label_location = if labels.kind != 0 { Some(r.u8()?) } else { None };
        let label_num_format = if labels.kind == 1 || labels.kind == 2 {
            Some(BarLabelNumFormat::parse(&mut r)?)
        } else {
            None
        };
        let display_flags = r.u8()?;
        let scale_expr = Expr::parse(&mut r)?;
        let title_label = if display_flags & 0x01 != 0 {
            Some((LabelStorage::parse(&mut r, save_flags as u32)?, r.u16()?))
        } else {
            None
        };
        let low_limit_expr = if display_flags & 0x04 != 0 { Some(Expr::parse(&mut r)?) } else { None };
        let high_limit_expr = if display_flags & 0x08 != 0 { Some((Expr::parse(&mut r)?, r.u16()?)) } else { None };
        let target_expr = if display_flags & 0x10 != 0 { Some(Expr::parse(&mut r)?) } else { None };
        let aux_bstr = r.bstr()?;
        let colors = ColorBlock::parse(&mut r)?;
        let security_group = r.bstr()?;
        let style_name = r.bstr()?;
        r.expect_u32(END_MARK, "BarGraph END_MARK")?;
        let native_part = if r.left() > 0 { Some(NativePart::parse(&mut r)?) } else { None };
        if r.left() != 0 {
            return Err(format!("BarGraph: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(BarGraph {
            version,
            save_flags,
            style_flags,
            reserved_hdr,
            variable,
            min_expr,
            max_expr,
            start_point,
            base_expr,
            bar_style,
            display_mode,
            major_divisions,
            major_length_pct,
            major_width,
            scale_flags,
            minor_divisions,
            minor_length_pct,
            minor_width,
            bar_width_pct,
            image,
            trans_color_enabled,
            trans_color,
            alarm_flags,
            alarm_exprs,
            labels,
            label_location,
            label_num_format,
            display_flags,
            scale_expr,
            title_label,
            low_limit_expr,
            high_limit_expr,
            target_expr,
            aux_bstr,
            colors,
            security_group,
            style_name,
            native_part,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u8(self.save_flags);
        w.u8(self.style_flags);
        w.u16(self.reserved_hdr);
        self.variable.write(&mut w);
        if self.style_flags & 0x01 == 0 {
            self.min_expr.write(&mut w);
            self.max_expr.write(&mut w);
        }
        w.u16(self.start_point);
        if let Some(e) = &self.base_expr {
            if self.style_flags & 0x02 != 0 {
                e.write(&mut w);
            }
        }
        if self.style_flags & 0x20 != 0 {
            w.u16(self.bar_style);
        }
        w.u16(self.display_mode);
        if self.style_flags & 0x04 != 0 {
            w.u16(self.major_divisions);
            w.u16(self.major_length_pct);
            w.u16(self.major_width);
            w.u8(self.scale_flags);
        }
        if self.style_flags & 0x08 != 0 {
            w.u16(self.minor_divisions);
            w.u16(self.minor_length_pct);
            w.u16(self.minor_width);
        }
        w.u16(self.bar_width_pct);
        self.image.write(&mut w);
        w.u8(self.trans_color_enabled);
        w.u32(self.trans_color);
        w.u8(self.alarm_flags);
        for (bit, slot) in [(0x02, &self.alarm_exprs[0]), (0x04, &self.alarm_exprs[1]), (0x08, &self.alarm_exprs[2]), (0x10, &self.alarm_exprs[3])] {
            if self.alarm_flags & bit != 0 {
                if let Some(e) = slot {
                    e.write(&mut w);
                }
            }
        }
        self.labels.write(&mut w);
        if self.labels.kind != 0 {
            w.u8(self.label_location.unwrap_or(5));
        }
        if self.labels.kind == 1 || self.labels.kind == 2 {
            self.label_num_format.unwrap_or_else(BarLabelNumFormat::default_vijeo).write(&mut w);
        }
        w.u8(self.display_flags);
        self.scale_expr.write(&mut w);
        if self.display_flags & 0x01 != 0 {
            if let Some((lbl, pos)) = &self.title_label {
                lbl.write(&mut w);
                w.u16(*pos);
            }
        }
        if self.display_flags & 0x04 != 0 {
            if let Some(e) = &self.low_limit_expr {
                e.write(&mut w);
            }
        }
        if self.display_flags & 0x08 != 0 {
            if let Some((e, mode)) = &self.high_limit_expr {
                e.write(&mut w);
                w.u16(*mode);
            }
        }
        if self.display_flags & 0x10 != 0 {
            if let Some(e) = &self.target_expr {
                e.write(&mut w);
            }
        }
        w.bstr(&self.aux_bstr);
        self.colors.write(&mut w);
        w.bstr(&self.security_group);
        w.bstr(&self.style_name);
        w.u32(END_MARK);
        if let Some(np) = &self.native_part {
            np.write(&mut w);
        }
        w.o
    }

    /// Typed bar growth direction.
    pub fn bar_direction(&self) -> BarDirection {
        match (self.style_flags & 0x10 != 0, self.start_point) {
            (false, 2) => BarDirection::Up,
            (false, 1) => BarDirection::Down,
            (true, 2) => BarDirection::Left,
            (true, 1) => BarDirection::Right,
            (_, 3) => BarDirection::BothFromCenter,
            (_, 4) => BarDirection::OneFromCenter,
            (_, n) => BarDirection::Other(n),
        }
    }

    pub(crate) fn validate_editor(&self) -> Result<(), String> {
        if !(1..=4).contains(&self.start_point) {
            return Err(format!("BarGraph StartPoint {} is outside 1..=4.", self.start_point));
        }
        if self.bar_width_pct > 100 {
            return Err(format!("BarGraph bar_width_pct {} exceeds 100%.", self.bar_width_pct));
        }
        Ok(())
    }

    /// Clean name of the bar graph's primary variable (if bound).
    pub fn variable_name(&self) -> Option<String> {
        expr_var_name(&self.variable)
    }

    /// All variables referenced in the widget's expressions.
    pub fn variables(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut push = |e: &Expr| {
            if let Some(v) = expr_var_name(e) {
                if !out.contains(&v) {
                    out.push(v);
                }
            }
        };
        push(&self.variable);
        if self.style_flags & 0x01 == 0 {
            push(&self.min_expr);
            push(&self.max_expr);
        }
        if let Some(e) = &self.base_expr {
            push(e);
        }
        for slot in self.alarm_exprs.iter().flatten() {
            push(slot);
        }
        push(&self.scale_expr);
        if let Some(e) = &self.low_limit_expr {
            push(e);
        }
        if let Some((e, _)) = &self.high_limit_expr {
            push(e);
        }
        if let Some(e) = &self.target_expr {
            push(e);
        }
        out
    }

    /// Minimum scale value (text of `min_expr`).
    pub fn min_text(&self) -> &str {
        if !self.min_expr.raw.is_empty() {
            &self.min_expr.raw
        } else {
            &self.min_expr.compiled
        }
    }

    /// Maximum scale value (text of `max_expr`).
    pub fn max_text(&self) -> &str {
        if !self.max_expr.raw.is_empty() {
            &self.max_expr.raw
        } else {
            &self.max_expr.compiled
        }
    }

    /// Color of the Normal row (`row == 1`) for a column (`bar_col::*`).
    pub fn normal_color(&self, col: u32) -> Option<u32> {
        self.colors.library.as_ref()?.row(1)?.color(col)
    }

    pub fn bar_color(&self) -> Option<u32> {
        self.normal_color(bar_col::BAR_COLOR)
    }

    pub fn plate_color(&self) -> Option<u32> {
        self.normal_color(bar_col::PLATE_COLOR)
    }

    pub fn frame_color(&self) -> Option<u32> {
        self.normal_color(bar_col::FRAME_COLOR)
    }
}

/// Updates properties on a `BarGraph` node (`variable`, `min`, `max`, `security_group`, plus
/// animation-backed `interlock` and `visibility`). `var_is_float` lets offline callers supply
/// TagDb data types so REAL variables compile with `.getFloatValue(0)` and integer variables with
/// `.getIntValue(0)`. Returns `(changes, referenced_variables)`.
pub fn set_bargraph_properties_with(
    node: &mut Node,
    props: &BTreeMap<String, String>,
    var_is_float: impl Fn(&str) -> Option<bool>,
) -> R<(Vec<String>, Vec<String>)> {
    if node.kind() != "BarGraph" {
        return Err(format!("'{}' is a {}, not a BarGraph", node.name(), node.kind()));
    }
    if props.is_empty() {
        return Err("no properties specified".into());
    }
    let mut bg = BarGraph::parse(node.class_data())?;
    let mut changes = Vec::new();
    let mut vars = Vec::new();
    let mut anim_props = BTreeMap::new();
    let mut class_dirty = false;
    let mut add_vars = |e: &Expr| {
        for v in e.referenced_vars() {
            if !vars.contains(&v) {
                vars.push(v);
            }
        }
    };

    for (key, value) in props {
        let v = value.trim();
        match key.to_ascii_lowercase().as_str() {
            "variable" | "var" | "tag" => {
                if v.is_empty() {
                    return Err(format!("BarGraph '{}': 'variable' cannot be empty", node.name()));
                }
                let default_float = bg.variable.l24 == 0x80;
                let vk = match var_is_float(v) {
                    Some(true) => ValueKind::Float,
                    Some(false) => ValueKind::Int,
                    None => {
                        if default_float {
                            ValueKind::Float
                        } else {
                            ValueKind::Int
                        }
                    }
                };
                let l28 = if bg.variable.l28 != 0 { bg.variable.l28 } else { 0x1005 };
                let mut e = Expr::parse_value_with(v, vk, l28, |name| var_is_float(name).unwrap_or(vk == ValueKind::Float))?;
                if bg.variable.flags != 0 {
                    e.flags = bg.variable.flags;
                }
                add_vars(&e);
                let ui = e.ui_string();
                bg.variable = e;
                class_dirty = true;
                changes.push(format!("variable = {ui}"));
            }
            "min" | "min_expr" | "minimum" => {
                if v.is_empty() {
                    return Err(format!("BarGraph '{}': 'min' cannot be empty", node.name()));
                }
                let mut e = if v.parse::<f64>().is_ok() {
                    let mut c = Expr::constant(v, "");
                    if bg.min_expr.l28 != 0 {
                        c.l28 = bg.min_expr.l28;
                    }
                    c
                } else {
                    let vk = if var_is_float(v) == Some(true) || bg.min_expr.l24 == 0x80 {
                        ValueKind::Float
                    } else {
                        ValueKind::Int
                    };
                    let l28 = if bg.min_expr.l28 != 0 { bg.min_expr.l28 } else { 5 };
                    Expr::parse_value_with(v, vk, l28, |name| var_is_float(name).unwrap_or(vk == ValueKind::Float))?
                };
                if bg.min_expr.flags != 0 {
                    e.flags = bg.min_expr.flags;
                }
                add_vars(&e);
                let ui = e.ui_string();
                bg.min_expr = e;
                class_dirty = true;
                changes.push(format!("min = {ui}"));
            }
            "max" | "max_expr" | "maximum" => {
                if v.is_empty() {
                    return Err(format!("BarGraph '{}': 'max' cannot be empty", node.name()));
                }
                let mut e = if v.parse::<f64>().is_ok() {
                    let mut c = Expr::constant(v, "");
                    if bg.max_expr.l28 != 0 {
                        c.l28 = bg.max_expr.l28;
                    }
                    c
                } else {
                    let vk = if var_is_float(v) == Some(true) || bg.max_expr.l24 == 0x80 {
                        ValueKind::Float
                    } else {
                        ValueKind::Int
                    };
                    let l28 = if bg.max_expr.l28 != 0 { bg.max_expr.l28 } else { 5 };
                    Expr::parse_value_with(v, vk, l28, |name| var_is_float(name).unwrap_or(vk == ValueKind::Float))?
                };
                if bg.max_expr.flags != 0 {
                    e.flags = bg.max_expr.flags;
                }
                add_vars(&e);
                let ui = e.ui_string();
                bg.max_expr = e;
                class_dirty = true;
                changes.push(format!("max = {ui}"));
            }
            "security_group" | "securitygroup" => {
                bg.security_group = v.to_owned();
                class_dirty = true;
                changes.push(format!("security_group = {v}"));
            }
            "interlock" | "interlock_tag" | "interlocktag" | "visibility" | "visibility_control" | "visibilitycontrol" => {
                anim_props.insert(key.clone(), value.clone());
            }
            _ => {
                return Err(format!(
                    "BarGraph '{}' does not support property '{key}' (supported: variable, min, max, security_group, interlock, visibility)",
                    node.name()
                ));
            }
        }
    }

    if class_dirty {
        node.set_class_data(&bg.write())?;
    }
    if !anim_props.is_empty() {
        let (ach, avars) = anim::set_node_anim_properties(node, &anim_props)?;
        changes.extend(ach);
        for v in avars {
            if !vars.contains(&v) {
                vars.push(v);
            }
        }
    }
    Ok((changes, vars))
}

/// Updates properties on a `BarGraph` node without TagDb type metadata (clipboard/online mode).
pub fn set_bargraph_properties(node: &mut Node, props: &BTreeMap<String, String>) -> R<(Vec<String>, Vec<String>)> {
    set_bargraph_properties_with(node, props, |_| None)
}

/// Replaces `old` with `new` inside structured expressions of a `BarGraph`
/// (`variable`, `min_expr`, `max_expr`, `scale_expr`). Returns how many expressions were updated.
pub fn replace_bargraph_expressions(node: &mut Node, old: &str, new: &str) -> R<usize> {
    if node.kind() != "BarGraph" {
        return Ok(0);
    }
    let Ok(mut bg) = BarGraph::parse(node.class_data()) else {
        return Ok(0);
    };
    let mut hits = 0;
    for e in [&mut bg.variable, &mut bg.min_expr, &mut bg.max_expr, &mut bg.scale_expr] {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    if let Some(e) = &mut bg.base_expr {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    for e in bg.alarm_exprs.iter_mut().flatten() {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    if let Some(e) = &mut bg.low_limit_expr {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    if let Some((e, _)) = &mut bg.high_limit_expr {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    if let Some(e) = &mut bg.target_expr {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    if hits > 0 {
        node.set_class_data(&bg.write())?;
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::PanelObjects;
    use std::io::Read;

    #[test]
    fn roundtrip_corpus_analogicalarm_bargraph() {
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
        let (_, node) = panel.objects.iter().find(|(_, n)| n.kind() == "BarGraph").expect("BarGraph01");
        assert_eq!(node.guid(), GUID_BAR_GRAPH);
        let mut bg = BarGraph::parse(node.class_data()).unwrap();
        assert_eq!(bg.write(), node.class_data(), "BarGraph byte-for-byte roundtrip");
        assert_eq!(bg.version, 3);
        assert_eq!(bg.style_name, "BarGraph_0001");
        assert_eq!(bg.min_text(), "0");
        assert_eq!(bg.max_text(), "100");
        assert_eq!(bg.bar_direction(), BarDirection::Up);
        assert_eq!(bg.major_divisions, 10);
        assert_eq!(bg.major_length_pct, 70);
        assert_eq!(bg.minor_divisions, 2);
        assert_eq!(bg.bar_width_pct, 50);
        assert_eq!(bg.bar_color(), Some(0x00FF_0000));
        assert_eq!(bg.plate_color(), Some(0x00FF_FFFF));
        assert_eq!(bg.frame_color(), Some(0x0070_7070));
        assert_eq!(bg.variable_name(), None);

        // Bind a variable and verify roundtrip + extraction.
        bg.variable = Expr::int_value("Tank.Level");
        let re = BarGraph::parse(&bg.write()).unwrap();
        assert_eq!(re.variable_name().as_deref(), Some("Tank.Level"));
        assert_eq!(re.variables(), vec!["Tank.Level"]);

        // Exercise set_bargraph_properties_with + replace_bargraph_expressions on the real node.
        let mut bg_node = node.clone();
        let props: BTreeMap<String, String> = [
            ("variable".into(), "Tank.LevelReal".into()),
            ("min".into(), "10".into()),
            ("max".into(), "250".into()),
            ("visibility".into(), "Tank.Visible".into()),
        ]
        .into();
        let (ch, vars) = set_bargraph_properties_with(&mut bg_node, &props, |v| Some(v.contains("Real"))).unwrap();
        assert_eq!(ch.len(), 4);
        assert!(vars.contains(&"Tank.LevelReal".to_owned()));
        assert!(vars.contains(&"Tank.Visible".to_owned()));
        let edited = BarGraph::parse(bg_node.class_data()).unwrap();
        assert_eq!(edited.write(), bg_node.class_data());
        assert_eq!(edited.variable.compiled, "(TagDB.Tank.LevelReal.getFloatValue(0))");
        assert_eq!(edited.min_text(), "10");
        assert_eq!(edited.max_text(), "250");

        assert_eq!(replace_bargraph_expressions(&mut bg_node, "Tank.LevelReal", "Tank.LevelReal2").unwrap(), 1);
        let edited2 = BarGraph::parse(bg_node.class_data()).unwrap();
        assert_eq!(edited2.variable_name().as_deref(), Some("Tank.LevelReal2"));
        assert_eq!(edited2.variable.compiled, "(TagDB.Tank.LevelReal2.getFloatValue(0))");
    }
}
