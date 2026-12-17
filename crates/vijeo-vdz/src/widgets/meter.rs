//! Analog needle meter (`Meter.dll`, version 3, XML `<Meter>`): displays an analog variable on a
//! circular dial with start/end angles, pivot and radius (`f32`), major and minor divisions, needle,
//! labels (`LabelStorage`), color table (`ColorBlock`), and native style (`Meter_0002`, ...).
//!
//! Verified byte-for-byte against `docs/reference/vd-6.3/corpus/analogicalarm/analogicalarm.SwxCF`.
#![allow(dead_code)]

use std::collections::BTreeMap;

use super::anim;
use super::bargraph::bar_col;
use super::bin::{Reader, Writer, R};
use super::expr::{Expr, ValueKind};
use super::hmi::{ColorBlock, LabelStorage};
use crate::objects::Node;

/// Class GUID for Meter (`Meter.dll`).
pub const GUID_METER: &str = "{EA3D9D75-06D9-416C-B794-7E520FD73B7A}";

const END_MARK: u32 = 0x1CED_50DA;

/// Color columns for `Meter` (same layout as `BarGraph`: row 1 = Normal).
pub mod meter_col {
    pub use super::bar_col::{BACK_COLOR, BORDER_COLOR, FRAME_COLOR, PLATE_COLOR, SCALE_COLOR, TEXT_COLOR};
    /// Needle / pointer color (`0x107`).
    pub const NEEDLE_COLOR: u32 = super::bar_col::BAR_COLOR;
}

/// Class data for a `Meter` (`Meter.dll`, version 3).
#[derive(Debug, Clone, PartialEq)]
pub struct Meter {
    pub version: u32,
    /// Save flags (0 in `.SwxCF`, bit 0 = embedded texts/libraries in clipboard).
    pub save_flags: u8,
    pub header_flag: u8,
    /// Expression for the displayed analog variable.
    pub variable: Expr,
    /// Flag following `variable` (`0x0E` in the corpus).
    pub var_flag: u8,
    /// Expression for the minimum range value (default `"0"`).
    pub min_expr: Expr,
    /// Expression for the maximum range value (default `"100"`).
    pub max_expr: Expr,
    /// Dial display flags (`0x0F` in the corpus).
    pub meter_flags: u8,
    /// Sweep direction (0 = Counter-clockwise, 1 = Clockwise).
    pub direction: u8,
    /// Dial start angle in degrees (default 225°).
    pub start_angle: u16,
    /// Dial end angle in degrees (default 315°).
    pub end_angle: u16,
    /// Major scale divisions (default 10).
    pub major_divisions: u8,
    /// Length of the major tick marks (default 30%).
    pub major_length_pct: u8,
    /// Width of the major tick marks.
    pub major_width: u8,
    /// Minor divisions (default 2).
    pub minor_divisions: u8,
    /// Length of the minor tick marks (default 50%).
    pub minor_length_pct: u8,
    pub minor_width: u8,
    /// Scale arc radius in pixels (`f32`).
    pub radius: f32,
    /// Needle pivot X coordinate in panel coordinates (`f32`).
    pub center_x: f32,
    /// Needle pivot Y coordinate in panel coordinates (`f32`).
    pub center_y: f32,
    /// Intermediate scale/image block (19 bytes; includes transparent key `0x007B08FF`).
    pub scale_extra: [u8; 19],
    /// Scale label storage (`CLabelStorage`).
    pub labels: LabelStorage,
    /// Scale/tick parameters after `LabelStorage` (8 bytes).
    pub post_label: [u8; 8],
    /// Auxiliary step/enable expression (default `"1"`).
    pub scale_expr: Expr,
    /// Auxiliary string preceding the color block.
    pub aux_bstr: String,
    /// Color table for plate, frame, needle, and alarm bands (`CColorLibrary`, 7 rows).
    pub colors: ColorBlock,
    /// Security group (`SecurityGroup`).
    pub security_group: String,
    /// Native style name (e.g., `"Meter_0002"`).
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

impl Meter {
    pub(crate) fn validate_editor(&self) -> Result<(), String> {
        if !self.radius.is_finite() || self.radius <= 0.0
            || !self.center_x.is_finite() || !self.center_y.is_finite()
        {
            return Err("Meter requires a finite pivot and a finite, positive radius.".into());
        }
        Ok(())
    }

    pub fn parse(b: &[u8]) -> R<Meter> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version != 3 {
            return Err(format!("Meter: unsupported version {version} (expected 3)"));
        }
        let save_flags = r.u8()?;
        let header_flag = r.u8()?;
        let variable = Expr::parse(&mut r)?;
        let var_flag = r.u8()?;
        let min_expr = Expr::parse(&mut r)?;
        let max_expr = Expr::parse(&mut r)?;
        let meter_flags = r.u8()?;
        let direction = r.u8()?;
        let start_angle = r.u16()?;
        let end_angle = r.u16()?;
        let major_divisions = r.u8()?;
        let major_length_pct = r.u8()?;
        let major_width = r.u8()?;
        let minor_divisions = r.u8()?;
        let minor_length_pct = r.u8()?;
        let minor_width = r.u8()?;
        let radius = r.f32()?;
        let center_x = r.f32()?;
        let center_y = r.f32()?;
        let scale_extra: [u8; 19] = r.bytes(19)?.try_into().unwrap();
        let labels = LabelStorage::parse(&mut r, save_flags as u32)?;
        let post_label: [u8; 8] = r.bytes(8)?.try_into().unwrap();
        let scale_expr = Expr::parse(&mut r)?;
        let aux_bstr = r.bstr()?;
        let colors = ColorBlock::parse(&mut r)?;
        let security_group = r.bstr()?;
        let style_name = r.bstr()?;
        r.expect_u32(END_MARK, "Meter END_MARK")?;
        if r.left() != 0 {
            return Err(format!("Meter: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(Meter {
            version,
            save_flags,
            header_flag,
            variable,
            var_flag,
            min_expr,
            max_expr,
            meter_flags,
            direction,
            start_angle,
            end_angle,
            major_divisions,
            major_length_pct,
            major_width,
            minor_divisions,
            minor_length_pct,
            minor_width,
            radius,
            center_x,
            center_y,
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
        w.u8(self.header_flag);
        self.variable.write(&mut w);
        w.u8(self.var_flag);
        self.min_expr.write(&mut w);
        self.max_expr.write(&mut w);
        w.u8(self.meter_flags);
        w.u8(self.direction);
        w.u16(self.start_angle);
        w.u16(self.end_angle);
        w.u8(self.major_divisions);
        w.u8(self.major_length_pct);
        w.u8(self.major_width);
        w.u8(self.minor_divisions);
        w.u8(self.minor_length_pct);
        w.u8(self.minor_width);
        w.f32(self.radius);
        w.f32(self.center_x);
        w.f32(self.center_y);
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

    /// Clean name of the meter's primary variable (if bound).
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

    /// Color of the Normal row (`row == 1`) for a column (`meter_col::*`).
    pub fn normal_color(&self, col: u32) -> Option<u32> {
        self.colors.library.as_ref()?.row(1)?.color(col)
    }

    pub fn needle_color(&self) -> Option<u32> {
        self.normal_color(meter_col::NEEDLE_COLOR)
    }

    pub fn plate_color(&self) -> Option<u32> {
        self.normal_color(meter_col::PLATE_COLOR)
    }

    pub fn frame_color(&self) -> Option<u32> {
        self.normal_color(meter_col::FRAME_COLOR)
    }
}

/// Updates properties on a `Meter` node (`variable`, `min`, `max`, `security_group`, plus
/// animation-backed `interlock` and `visibility`). `var_is_float` lets offline callers supply
/// TagDb data types so REAL variables compile with `.getFloatValue(0)` and integer variables with
/// `.getIntValue(0)`. Returns `(changes, referenced_variables)`.
pub fn set_meter_properties_with(
    node: &mut Node,
    props: &BTreeMap<String, String>,
    var_is_float: impl Fn(&str) -> Option<bool>,
) -> R<(Vec<String>, Vec<String>)> {
    if node.kind() != "Meter" {
        return Err(format!("'{}' is a {}, not a Meter", node.name(), node.kind()));
    }
    if props.is_empty() {
        return Err("no properties specified".into());
    }
    let mut m = Meter::parse(node.class_data())?;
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
                    return Err(format!("Meter '{}': 'variable' cannot be empty", node.name()));
                }
                let default_float = m.variable.l24 == 0x80;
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
                let l28 = if m.variable.l28 != 0 { m.variable.l28 } else { 0x1005 };
                let mut e = Expr::parse_value_with(v, vk, l28, |name| var_is_float(name).unwrap_or(vk == ValueKind::Float))?;
                if m.variable.flags != 0 {
                    e.flags = m.variable.flags;
                }
                add_vars(&e);
                let ui = e.ui_string();
                m.variable = e;
                class_dirty = true;
                changes.push(format!("variable = {ui}"));
            }
            "min" | "min_expr" | "minimum" => {
                if v.is_empty() {
                    return Err(format!("Meter '{}': 'min' cannot be empty", node.name()));
                }
                let mut e = if v.parse::<f64>().is_ok() {
                    let mut c = Expr::constant(v, "");
                    if m.min_expr.l28 != 0 {
                        c.l28 = m.min_expr.l28;
                    }
                    c
                } else {
                    let vk = if var_is_float(v) == Some(true) || m.min_expr.l24 == 0x80 {
                        ValueKind::Float
                    } else {
                        ValueKind::Int
                    };
                    let l28 = if m.min_expr.l28 != 0 { m.min_expr.l28 } else { 5 };
                    Expr::parse_value_with(v, vk, l28, |name| var_is_float(name).unwrap_or(vk == ValueKind::Float))?
                };
                if m.min_expr.flags != 0 {
                    e.flags = m.min_expr.flags;
                }
                add_vars(&e);
                let ui = e.ui_string();
                m.min_expr = e;
                class_dirty = true;
                changes.push(format!("min = {ui}"));
            }
            "max" | "max_expr" | "maximum" => {
                if v.is_empty() {
                    return Err(format!("Meter '{}': 'max' cannot be empty", node.name()));
                }
                let mut e = if v.parse::<f64>().is_ok() {
                    let mut c = Expr::constant(v, "");
                    if m.max_expr.l28 != 0 {
                        c.l28 = m.max_expr.l28;
                    }
                    c
                } else {
                    let vk = if var_is_float(v) == Some(true) || m.max_expr.l24 == 0x80 {
                        ValueKind::Float
                    } else {
                        ValueKind::Int
                    };
                    let l28 = if m.max_expr.l28 != 0 { m.max_expr.l28 } else { 5 };
                    Expr::parse_value_with(v, vk, l28, |name| var_is_float(name).unwrap_or(vk == ValueKind::Float))?
                };
                if m.max_expr.flags != 0 {
                    e.flags = m.max_expr.flags;
                }
                add_vars(&e);
                let ui = e.ui_string();
                m.max_expr = e;
                class_dirty = true;
                changes.push(format!("max = {ui}"));
            }
            "security_group" | "securitygroup" => {
                m.security_group = v.to_owned();
                class_dirty = true;
                changes.push(format!("security_group = {v}"));
            }
            "interlock" | "interlock_tag" | "interlocktag" | "visibility" | "visibility_control" | "visibilitycontrol" => {
                anim_props.insert(key.clone(), value.clone());
            }
            _ => {
                return Err(format!(
                    "Meter '{}' does not support property '{key}' (supported: variable, min, max, security_group, interlock, visibility)",
                    node.name()
                ));
            }
        }
    }

    if class_dirty {
        node.set_class_data(&m.write())?;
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

/// Updates properties on a `Meter` node without TagDb type metadata (clipboard/online mode).
pub fn set_meter_properties(node: &mut Node, props: &BTreeMap<String, String>) -> R<(Vec<String>, Vec<String>)> {
    set_meter_properties_with(node, props, |_| None)
}

/// Replaces `old` with `new` inside structured expressions of a `Meter`
/// (`variable`, `min_expr`, `max_expr`, `scale_expr`). Returns how many expressions were updated.
pub fn replace_meter_expressions(node: &mut Node, old: &str, new: &str) -> R<usize> {
    if node.kind() != "Meter" {
        return Ok(0);
    }
    let Ok(mut m) = Meter::parse(node.class_data()) else {
        return Ok(0);
    };
    let mut hits = 0;
    for e in [&mut m.variable, &mut m.min_expr, &mut m.max_expr, &mut m.scale_expr] {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    if hits > 0 {
        node.set_class_data(&m.write())?;
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::PanelObjects;
    use std::io::Read;

    #[test]
    fn roundtrip_corpus_analogicalarm_meter() {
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
        let (_, node) = panel.objects.iter().find(|(_, n)| n.kind() == "Meter").expect("Meter01");
        assert_eq!(node.guid(), GUID_METER);
        let mut m = Meter::parse(node.class_data()).unwrap();
        assert_eq!(m.write(), node.class_data(), "Meter byte-for-byte roundtrip");
        assert_eq!(m.version, 3);
        assert_eq!(m.style_name, "Meter_0002");
        assert_eq!(m.min_text(), "0");
        assert_eq!(m.max_text(), "100");
        assert_eq!(m.start_angle, 225);
        assert_eq!(m.end_angle, 315);
        assert_eq!(m.major_divisions, 10);
        assert_eq!(m.major_length_pct, 30);
        assert_eq!(m.minor_divisions, 2);
        assert!((m.radius - 46.5).abs() < 1e-4);
        assert!((m.center_x - 519.5).abs() < 1e-4);
        assert_eq!(m.needle_color(), Some(0x00FF_0000));
        assert_eq!(m.plate_color(), Some(0x00FF_FFFF));
        assert_eq!(m.frame_color(), Some(0x0070_7070));
        assert_eq!(m.variable_name(), None);

        // Bind a variable and verify roundtrip + extraction.
        m.variable = Expr::float_value("Motor.Speed");
        let re = Meter::parse(&m.write()).unwrap();
        assert_eq!(re.variable_name().as_deref(), Some("Motor.Speed"));
        assert_eq!(re.variables(), vec!["Motor.Speed"]);

        // Exercise set_meter_properties_with + replace_meter_expressions on the real node.
        let mut m_node = node.clone();
        let props: BTreeMap<String, String> = [
            ("variable".into(), "Motor.SpeedReal".into()),
            ("min".into(), "0".into()),
            ("max".into(), "3000".into()),
        ]
        .into();
        let (ch, vars) = set_meter_properties_with(&mut m_node, &props, |v| Some(v.contains("Real"))).unwrap();
        assert_eq!(ch.len(), 3);
        assert_eq!(vars, vec!["Motor.SpeedReal"]);
        let edited = Meter::parse(m_node.class_data()).unwrap();
        assert_eq!(edited.write(), m_node.class_data());
        assert_eq!(edited.variable.compiled, "(TagDB.Motor.SpeedReal.getFloatValue(0))");
        assert_eq!(edited.max_text(), "3000");

        assert_eq!(replace_meter_expressions(&mut m_node, "Motor.SpeedReal", "Motor.SpeedReal2").unwrap(), 1);
        let edited2 = Meter::parse(m_node.class_data()).unwrap();
        assert_eq!(edited2.variable_name().as_deref(), Some("Motor.SpeedReal2"));
    }
}
