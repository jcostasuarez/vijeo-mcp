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
use super::hmi::{ColorBlock, LabelStorage};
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

/// Class data for a `BarGraph` (`BarGraph.dll`, version 3).
#[derive(Debug, Clone, PartialEq)]
pub struct BarGraph {
    pub version: u32,
    /// Save flags (0 in `.SwxCF`, bit 0 = embedded libraries/texts in clipboard).
    pub save_flags: u8,
    /// Header configuration/style flags (`0xEC` in the corpus).
    pub style_flags: u8,
    pub reserved_hdr: u16,
    /// Expression for the displayed analog variable.
    pub variable: Expr,
    /// Expression for the minimum range value (default `"0"`).
    pub min_expr: Expr,
    /// Expression for the maximum range value (default `"100"`).
    pub max_expr: Expr,
    /// Native StartPoint. Orientation is stored separately in style_flags.
    pub start_point: u16,
    /// Bar type / style (3 in the corpus).
    pub bar_style: u16,
    pub display_mode: u16,
    /// Major scale divisions (default 10).
    pub major_divisions: u16,
    /// Length of the major tick marks (default 70%).
    pub major_length_pct: u16,
    /// Width of the major tick marks.
    pub major_width: u16,
    pub scale_flags: u8,
    /// Number of minor divisions.
    pub minor_divisions: u16,
    /// Length of the minor tick marks (default 50%).
    pub minor_length_pct: u16,
    pub minor_width: u16,
    /// BarGraphIndicatorSize (default 50%).
    pub bar_width_pct: u16,
    pub indicator_flags: u16,
    /// Intermediate scale/image configuration block (18 bytes; includes transparent key `0x007B08FF`).
    pub scale_extra: [u8; 18],
    /// Scale label storage (`CLabelStorage`).
    pub labels: LabelStorage,
    /// Scale/tick parameters after `LabelStorage` (10 bytes).
    pub post_label: [u8; 10],
    /// Auxiliary step/enable expression (default `"1"`).
    pub scale_expr: Expr,
    /// Auxiliary string preceding the color block.
    pub aux_bstr: String,
    /// Color table for plate, frame, bar, and alarm bands (`CColorLibrary`, 7 rows).
    pub colors: ColorBlock,
    /// Security group (`SecurityGroup`).
    pub security_group: String,
    /// Native style name (e.g., `"BarGraph_0001"`).
    pub style_name: String,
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
        let min_expr = Expr::parse(&mut r)?;
        let max_expr = Expr::parse(&mut r)?;
        let start_point = r.u16()?;
        let bar_style = r.u16()?;
        let display_mode = r.u16()?;
        let major_divisions = r.u16()?;
        let major_length_pct = r.u16()?;
        let major_width = r.u16()?;
        let scale_flags = r.u8()?;
        let minor_divisions = r.u16()?;
        let minor_length_pct = r.u16()?;
        let minor_width = r.u16()?;
        let bar_width_pct = r.u16()?;
        let indicator_flags = r.u16()?;
        let scale_extra: [u8; 18] = r.bytes(18)?.try_into().unwrap();
        let labels = LabelStorage::parse(&mut r, save_flags as u32)?;
        let post_label: [u8; 10] = r.bytes(10)?.try_into().unwrap();
        let scale_expr = Expr::parse(&mut r)?;
        let aux_bstr = r.bstr()?;
        let colors = ColorBlock::parse(&mut r)?;
        let security_group = r.bstr()?;
        let style_name = r.bstr()?;
        r.expect_u32(END_MARK, "BarGraph END_MARK")?;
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
            indicator_flags,
            scale_extra,
            labels,
            post_label,
            scale_expr,
            aux_bstr,
            colors,
            security_group,
            style_name,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u8(self.save_flags);
        w.u8(self.style_flags);
        w.u16(self.reserved_hdr);
        self.variable.write(&mut w);
        self.min_expr.write(&mut w);
        self.max_expr.write(&mut w);
        w.u16(self.start_point);
        w.u16(self.bar_style);
        w.u16(self.display_mode);
        w.u16(self.major_divisions);
        w.u16(self.major_length_pct);
        w.u16(self.major_width);
        w.u8(self.scale_flags);
        w.u16(self.minor_divisions);
        w.u16(self.minor_length_pct);
        w.u16(self.minor_width);
        w.u16(self.bar_width_pct);
        w.u16(self.indicator_flags);
        w.bytes(&self.scale_extra);
        self.labels.write(&mut w);
        w.bytes(&self.post_label);
        self.scale_expr.write(&mut w);
        w.bstr(&self.aux_bstr);
        self.colors.write(&mut w);
        w.bstr(&self.security_group);
        w.bstr(&self.style_name);
        w.u32(END_MARK);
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

    /// All variables referenced in the widget's expressions (`variable`, `min_expr`, `max_expr`, `scale_expr`).
    pub fn variables(&self) -> Vec<String> {
        let mut out = Vec::new();
        for e in [&self.variable, &self.min_expr, &self.max_expr, &self.scale_expr] {
            if let Some(v) = expr_var_name(e) {
                if !out.contains(&v) {
                    out.push(v);
                }
            }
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
