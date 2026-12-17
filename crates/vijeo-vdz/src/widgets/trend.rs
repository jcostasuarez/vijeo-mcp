//! Trend graph (`TrendGraph.dll`, version 3, XML `<TrendGraph>`): axes configuration,
//! sampling, ranges, and the 8 channels with their variable expressions and line styles.
//!
//! Verified byte-for-byte against `docs/reference/vd-6.3/corpus/clips/PK_Trace.bin` and `Packaging_TempCtrl_HW_M221.vxml`.
#![allow(dead_code)]

use std::collections::BTreeMap;

use super::anim;
use super::bin::{Reader, Writer, R};
use super::expr::{is_valid_var_path, raw_ref, Expr};
use super::shapes::Color;
use crate::objects::Node;

/// Class GUID for TrendGraph (`TrendGraph.dll`).
pub const GUID_TREND_GRAPH: &str = "{7C30E94E-FE74-483D-A082-4E5636774390}";

/// Fixed number of channels serialized in `TrendGraph` v3.
pub const CHANNEL_COUNT: usize = 8;

/// Default line color palette (COLORREF `0x00BBGGRR`) for the 8 channels.
pub const DEFAULT_CHANNEL_COLORS: [u32; CHANNEL_COUNT] = [
    0x0000_00FF, // #FF0000 red
    0x0000_FF00, // #00FF00 green
    0x00FF_8000, // #0080FF blue
    0x0000_FFFF, // #FFFF00 yellow
    0x00FF_00FF, // #FF00FF magenta
    0x00FF_FF00, // #00FFFF cyan
    0x0000_80FF, // #FF8000 orange
    0x00FF_FFFF, // #FFFFFF white
];

/// Vijeo 6.3 data-axis layout/label block (`PK_Trace.bin`, 51 bytes).
const DEFAULT_AXIS_LABEL_BLOCK: [u8; 51] = [
    37, 0, 0, 0, // plot left (37 px)
    3, 0, 0, 0, // plot top (3 px)
    232, 1, 0, 0, // plot width (488 px for width=521)
    54, 1, 0, 0, // plot height (310 px for height=320)
    13, 0, 0, 0, // font height (GPFontModern8x13)
    9, 0, 0, 0, // font face
    8, 0, 0, 0, // embedded axis label version
    255, 255, // label enabled (0xFFFF)
    0, 0, 0, 0, // text color (black)
    0, 0, // decimals (0)
    1, 0, 0, 0, // spacing (1)
    3, 0, 104, 0, 0, 0, 1, 0, 0, 0, 0,
];

/// Line/fill style of a channel (`<Color LineForeColor BackColor LineBlink BackBlink LineWidth LineStyle FillPattern>`).
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelStyle {
    pub version: u32,
    pub flags: u16,
    pub line_fore_color: Color,
    pub back_color: Color,
    pub line_blink: u16,
    pub back_blink: u16,
    pub line_width: f64,
    pub line_style: u32,
    pub reserved1: u32,
    pub fill_pattern: u16,
    pub min_val: f64,
    pub max_val: f64,
}

impl ChannelStyle {
    fn parse(r: &mut Reader) -> R<ChannelStyle> {
        Ok(ChannelStyle {
            version: r.u32()?,
            flags: r.u16()?,
            line_fore_color: Color(r.u32()?),
            back_color: Color(r.u32()?),
            line_blink: r.u16()?,
            back_blink: r.u16()?,
            line_width: r.f64()?,
            line_style: r.u32()?,
            reserved1: r.u32()?,
            fill_pattern: r.u16()?,
            min_val: r.f64()?,
            max_val: r.f64()?,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.version);
        w.u16(self.flags);
        w.u32(self.line_fore_color.0);
        w.u32(self.back_color.0);
        w.u16(self.line_blink);
        w.u16(self.back_blink);
        w.f64(self.line_width);
        w.u32(self.line_style);
        w.u32(self.reserved1);
        w.u16(self.fill_pattern);
        w.f64(self.min_val);
        w.f64(self.max_val);
    }
}

/// A trend graph channel (XML `<Channel ChannelIndex="1..8">`).
#[derive(Debug, Clone, PartialEq)]
pub struct TrendChannel {
    pub version: u32,
    /// `0xFFFF` if the channel is enabled, `0` if inactive.
    pub enabled: u16,
    pub mark: u16,
    pub base_line: u16,
    /// 0 = Line, etc.
    pub display_format: u16,
    /// Channel variable expression.
    pub variable: Expr,
    pub pre_style: u32,
    /// Primary curve style.
    pub style: ChannelStyle,
    /// Secondary style (base line / mark).
    pub secondary_style: ChannelStyle,
    pub tail: u32,
}

impl TrendChannel {
    fn parse(r: &mut Reader) -> R<TrendChannel> {
        let version = r.u32()?;
        if version != 3 {
            return Err(format!("TrendChannel: unsupported version {version} at {:#x}", r.p - 4));
        }
        let enabled = r.u16()?;
        let mark = r.u16()?;
        let base_line = r.u16()?;
        let display_format = r.u16()?;
        let variable = Expr::parse(r)?;
        let pre_style = r.u32()?;
        let style = ChannelStyle::parse(r)?;
        let secondary_style = ChannelStyle::parse(r)?;
        let tail = r.u32()?;
        Ok(TrendChannel { version, enabled, mark, base_line, display_format, variable, pre_style, style, secondary_style, tail })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.version);
        w.u16(self.enabled);
        w.u16(self.mark);
        w.u16(self.base_line);
        w.u16(self.display_format);
        self.variable.write(w);
        w.u32(self.pre_style);
        self.style.write(w);
        self.secondary_style.write(w);
        w.u32(self.tail);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled != 0
    }

    /// Name of the variable configured on this channel (if enabled and has an expression).
    pub fn variable_name(&self) -> Option<String> {
        if !self.is_enabled() {
            return None;
        }
        if let Some(first) = self.variable.referenced_vars().into_iter().next() {
            return Some(first);
        }
        let s = self.variable.compiled.trim();
        if s.is_empty() {
            return None;
        }
        Some(s.strip_prefix("TagDB.").unwrap_or(s).to_owned())
    }
}

/// Axis scale or grid (`DataAxisScale`, `DataAxisGridLine`, `TimeAxisScale`, `TimeAxisGridLine`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxisStyle {
    pub version: u32,
    pub enabled: u16,
    pub divisions_or_count: u32,
    pub spacing: u32,
    pub line_color: Color,
    pub flags: u32,
}

impl AxisStyle {
    fn parse(r: &mut Reader) -> R<AxisStyle> {
        let version = r.u32()?;
        if version != 4 {
            return Err(format!("TrendGraph AxisStyle: unsupported version {version} at {:#x}", r.p - 4));
        }
        Ok(AxisStyle {
            version,
            enabled: r.u16()?,
            divisions_or_count: r.u32()?,
            spacing: r.u32()?,
            line_color: Color(r.u32()?),
            flags: r.u32()?,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.version);
        w.u16(self.enabled);
        w.u32(self.divisions_or_count);
        w.u32(self.spacing);
        w.u32(self.line_color.0);
        w.u32(self.flags);
    }
}

/// Class data for a `TrendGraph` (`TrendGraph.dll`, version 3).
#[derive(Debug, Clone, PartialEq)]
pub struct TrendGraph {
    pub version: u32,
    pub description: String,
    pub plate_color: Color,
    pub border_color: Color,
    pub graph_type: u16,
    pub reserved0: u16,
    pub reserved1: u16,
    /// Scroll direction (0 = Right, 1 = Left, ...).
    pub direction: u16,
    /// Data axis location (2 = Left, ...).
    pub data_location: u16,
    /// Time axis location (1 = Bottom, ...).
    pub time_location: u16,
    /// Number of samples (XML `NumOfSamples`).
    pub num_samples: u16,
    /// Step in pixels (XML `Pitch`).
    pub pitch: u16,
    /// Scroll step in samples (XML `Scroll`).
    pub scroll: u16,
    pub enable_trigger_clear: u16,
    pub trigger_clear: Expr,
    pub value_range_from: f64,
    pub value_range_to: f64,
    pub display_range_min: f64,
    pub display_range_max: f64,
    /// Axis layout and label. Embedded version 7 uses 47 bytes, version 8 uses 51.
    /// Four bytes of trailing padding in memory are omitted on write for v7.
    pub axis_label_block: [u8; 51],
    pub data_axis_scale: AxisStyle,
    pub data_axis_grid: AxisStyle,
    pub time_axis_scale: AxisStyle,
    pub time_axis_grid: AxisStyle,
    /// The 8 channels of the graph.
    pub channels: Vec<TrendChannel>,
}

impl TrendGraph {
    pub(crate) fn validate_node(&self, node: &Node) -> R<()> {
        let [left, _, right, _] = node.rect();
        self.validate_editor(right - left + 1)
    }

    /// Designer 6.3.1 TrendGraph.dll 0x61c24a00 and help section 13.3.2.
    pub(crate) fn validate_editor(&self, width: i32) -> R<()> {
        // Only the MCP's horizontal layout has a measured 38-pixel margin.
        // Custom labels, other directions and fonts have different limits.
        if self.direction == 0 && self.data_location == 2 && self.time_location == 1
            && self.axis_label_block[16..] == DEFAULT_AXIS_LABEL_BLOCK[16..]
            && self.num_samples > Self::default_sample_limit(width)
        {
            return Err(format!(
                "TrendGraph has {} samples. The default layout at width {width} allows at most {}.",
                self.num_samples, Self::default_sample_limit(width)
            ));
        }
        let length = self.description.encode_utf16().count();
        if length > 255 {
            return Err(format!("TrendGraph description has {length} UTF-16 units. Designer allows 255."));
        }
        if self.num_samples < 2 || self.scroll == 0 {
            return Err(format!("TrendGraph requires at least 2 samples and a positive scroll step (got {}, {}).", self.num_samples, self.scroll));
        }
        for (label, lo, hi) in [
            ("value", self.value_range_from, self.value_range_to),
            ("display", self.display_range_min, self.display_range_max),
        ] {
            if !lo.is_finite() || !hi.is_finite() || lo >= hi {
                return Err(format!("TrendGraph {label} range needs finite limits and min < max (got {lo}, {hi})."));
            }
        }
        Ok(())
    }

    pub fn parse(b: &[u8]) -> R<TrendGraph> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version != 3 {
            return Err(format!("TrendGraph: unsupported version {version} (expected 3)"));
        }
        let description = r.bstr()?;
        let plate_color = Color(r.u32()?);
        let border_color = Color(r.u32()?);
        let graph_type = r.u16()?;
        let reserved0 = r.u16()?;
        let reserved1 = r.u16()?;
        let direction = r.u16()?;
        let data_location = r.u16()?;
        let time_location = r.u16()?;
        let num_samples = r.u16()?;
        let pitch = r.u16()?;
        let scroll = r.u16()?;
        let enable_trigger_clear = r.u16()?;
        let trigger_clear = Expr::parse(&mut r)?;
        let value_range_from = r.f64()?;
        let value_range_to = r.f64()?;
        let display_range_min = r.f64()?;
        let display_range_max = r.f64()?;
        // TrendGraph.dll 6.3.1.32, 0x61be8500. The nested label starts at
        // +24 and only versions >=8 read the second DWORD before the final byte.
        let mut axis_label_block = [0u8; 51];
        axis_label_block[..28].copy_from_slice(r.bytes(28)?);
        let label_version = u32::from_le_bytes(axis_label_block[24..28].try_into().unwrap());
        let len = match label_version {
            7 => 47,
            8 => 51,
            _ => return Err(format!("TrendGraph: unsupported axis label version {label_version}")),
        };
        axis_label_block[28..len].copy_from_slice(r.bytes(len - 28)?);
        let data_axis_scale = AxisStyle::parse(&mut r)?;
        let data_axis_grid = AxisStyle::parse(&mut r)?;
        let time_axis_scale = AxisStyle::parse(&mut r)?;
        let time_axis_grid = AxisStyle::parse(&mut r)?;
        let mut channels = Vec::with_capacity(CHANNEL_COUNT);
        for _ in 0..CHANNEL_COUNT {
            channels.push(TrendChannel::parse(&mut r)?);
        }
        if r.left() != 0 {
            return Err(format!("TrendGraph: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(TrendGraph {
            version,
            description,
            plate_color,
            border_color,
            graph_type,
            reserved0,
            reserved1,
            direction,
            data_location,
            time_location,
            num_samples,
            pitch,
            scroll,
            enable_trigger_clear,
            trigger_clear,
            value_range_from,
            value_range_to,
            display_range_min,
            display_range_max,
            axis_label_block,
            data_axis_scale,
            data_axis_grid,
            time_axis_scale,
            time_axis_grid,
            channels,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.bstr(&self.description);
        w.u32(self.plate_color.0);
        w.u32(self.border_color.0);
        w.u16(self.graph_type);
        w.u16(self.reserved0);
        w.u16(self.reserved1);
        w.u16(self.direction);
        w.u16(self.data_location);
        w.u16(self.time_location);
        w.u16(self.num_samples);
        w.u16(self.pitch);
        w.u16(self.scroll);
        w.u16(self.enable_trigger_clear);
        self.trigger_clear.write(&mut w);
        w.f64(self.value_range_from);
        w.f64(self.value_range_to);
        w.f64(self.display_range_min);
        w.f64(self.display_range_max);
        let len = if self.axis_label_block[24..28] == 7u32.to_le_bytes() { 47 } else { 51 };
        w.bytes(&self.axis_label_block[..len]);
        self.data_axis_scale.write(&mut w);
        self.data_axis_grid.write(&mut w);
        self.time_axis_scale.write(&mut w);
        self.time_axis_grid.write(&mut w);
        for ch in &self.channels {
            ch.write(&mut w);
        }
        w.o
    }

    /// Variables configured on enabled channels (plus `trigger_clear` if enabled).
    pub fn variables(&self) -> Vec<String> {
        let mut vars: Vec<String> = self.channels.iter().filter_map(|c| c.variable_name()).collect();
        if self.enable_trigger_clear != 0 {
            let v = self
                .trigger_clear
                .referenced_vars()
                .into_iter()
                .next()
                .or_else(|| {
                    let s = self.trigger_clear.compiled.trim();
                    (!s.is_empty()).then(|| s.strip_prefix("TagDB.").unwrap_or(s).to_owned())
                });
            if let Some(v) = v {
                if !vars.contains(&v) {
                    vars.push(v);
                }
            }
        }
        vars
    }

    /// Number of enabled channels.
    pub fn active_channels(&self) -> usize {
        self.channels.iter().filter(|c| c.is_enabled()).count()
    }

    /// Empty `trigger_clear` expression as serialized by Vijeo 6.3.
    pub fn empty_trigger_clear() -> Expr {
        Expr {
            raw: String::new(),
            compiled: String::new(),
            compiled2: String::new(),
            kind: 0xFFFF,
            l24: 2,
            l28: 2,
            l2c: 0x20,
            lists: Default::default(),
            l30: 2,
            flags: 6,
            placeholders: Vec::new(),
        }
    }

    /// Variable expression for an active `TrendGraph` channel (`TagDB.Var`, Vijeo 6.3 attributes).
    pub fn channel_expr(variable: &str) -> Expr {
        let var = variable.trim();
        let tag = format!("TagDB.{var}");
        Expr {
            raw: raw_ref(var),
            compiled: tag.clone(),
            compiled2: tag.clone(),
            kind: 0,
            l24: 0x80,
            l28: 0x2002,
            l2c: 2,
            lists: [
                format!("{var}\n"),
                format!("{tag}\n"),
                String::new(),
                format!("{tag}\n"),
                String::new(),
                String::new(),
                String::new(),
            ],
            l30: 0x80,
            flags: 6,
            placeholders: Vec::new(),
        }
    }

    /// Empty expression for an inactive `TrendGraph` channel.
    pub fn empty_channel_expr() -> Expr {
        Expr {
            raw: String::new(),
            compiled: String::new(),
            compiled2: String::new(),
            kind: 0xFFFF,
            l24: 0x80,
            l28: 0x2002,
            l2c: 0x20,
            lists: Default::default(),
            l30: 0x20,
            flags: 6,
            placeholders: Vec::new(),
        }
    }

    /// Data-axis layout block scaled to the widget's `(width, height)`.
    pub fn default_axis_label_block(width: i32, height: i32) -> [u8; 51] {
        let mut blk = DEFAULT_AXIS_LABEL_BLOCK;
        let plot_w = (width - 33).max(20) as u32;
        let plot_h = (height - 10).max(20) as u32;
        blk[8..12].copy_from_slice(&plot_w.to_le_bytes());
        blk[12..16].copy_from_slice(&plot_h.to_le_bytes());
        blk
    }

    fn default_sample_limit(width: i32) -> u16 {
        width.saturating_sub(38).clamp(0, i32::from(u16::MAX)) as u16
    }

    /// Builds a Vijeo 6.3 default `TrendGraph` v3 with 8 inactive channels.
    pub fn default_trend(width: i32, height: i32) -> TrendGraph {
        TrendGraph {
            version: 3,
            description: String::new(),
            plate_color: Color::BLACK,
            border_color: Color::WHITE,
            graph_type: 0,
            reserved0: 0,
            reserved1: 0,
            direction: 0,
            data_location: 2,
            time_location: 1,
            num_samples: Self::default_sample_limit(width).clamp(2, 480),
            pitch: 1,
            scroll: 10,
            enable_trigger_clear: 0,
            trigger_clear: Self::empty_trigger_clear(),
            value_range_from: 0.0,
            value_range_to: 100.0,
            display_range_min: 0.0,
            display_range_max: 100.0,
            axis_label_block: Self::default_axis_label_block(width, height),
            data_axis_scale: AxisStyle {
                version: 4,
                enabled: 0xFFFF,
                divisions_or_count: 10,
                spacing: 1,
                line_color: Color(0x00FF_00FF),
                flags: 0,
            },
            data_axis_grid: AxisStyle {
                version: 4,
                enabled: 0xFFFF,
                divisions_or_count: 10,
                spacing: 1,
                line_color: Color(0x0099_9999),
                flags: 0,
            },
            time_axis_scale: AxisStyle {
                version: 4,
                enabled: 0xFFFF,
                divisions_or_count: 10,
                spacing: 1,
                line_color: Color(0x00FF_00FF),
                flags: 0x0001_0000,
            },
            time_axis_grid: AxisStyle {
                version: 4,
                enabled: 0xFFFF,
                divisions_or_count: 10,
                spacing: 1,
                line_color: Color(0x0099_9999),
                flags: 0,
            },
            channels: (0..CHANNEL_COUNT).map(|_| TrendChannel::inactive()).collect(),
        }
    }
}

impl TrendChannel {
    /// Creates an active `TrendGraph` v3 channel.
    pub fn active(variable: &str, line_color: Color, line_width: f64, min_val: f64, max_val: f64) -> TrendChannel {
        TrendChannel {
            version: 3,
            enabled: 0xFFFF,
            mark: 0,
            base_line: 0,
            display_format: 0,
            variable: TrendGraph::channel_expr(variable),
            pre_style: 0,
            style: ChannelStyle {
                version: 2,
                flags: 0xFFFF,
                line_fore_color: line_color,
                back_color: Color::BLACK,
                line_blink: 0,
                back_blink: 0,
                line_width,
                line_style: 0,
                reserved1: 0,
                fill_pattern: 1,
                min_val,
                max_val,
            },
            secondary_style: ChannelStyle {
                version: 2,
                flags: 0,
                line_fore_color: Color(0x0000_00FF),
                back_color: Color::BLACK,
                line_blink: 0,
                back_blink: 0,
                line_width: 1.0,
                line_style: 0,
                reserved1: 0,
                fill_pattern: 1,
                min_val: 0.0,
                max_val: 100.0,
            },
            tail: 0,
        }
    }

    /// Creates an inactive `TrendGraph` v3 channel (padding up to 8 channels).
    pub fn inactive() -> TrendChannel {
        TrendChannel {
            version: 3,
            enabled: 0,
            mark: 0,
            base_line: 0,
            display_format: 0,
            variable: TrendGraph::empty_channel_expr(),
            pre_style: 0,
            style: ChannelStyle {
                version: 2,
                flags: 0xFFFF,
                line_fore_color: Color::WHITE,
                back_color: Color::BLACK,
                line_blink: 0,
                back_blink: 0,
                line_width: 1.0,
                line_style: 0,
                reserved1: 0,
                fill_pattern: 1,
                min_val: 0.0,
                max_val: 100.0,
            },
            secondary_style: ChannelStyle {
                version: 2,
                flags: 0xFFFF,
                line_fore_color: Color(0x0000_00FF),
                back_color: Color::BLACK,
                line_blink: 0,
                back_blink: 0,
                line_width: 1.0,
                line_style: 0,
                reserved1: 0,
                fill_pattern: 1,
                min_val: 0.0,
                max_val: 100.0,
            },
            tail: 0,
        }
    }
}

fn parse_channel_index(key_lower: &str) -> Option<usize> {
    let rest = key_lower
        .strip_prefix("channel_")
        .or_else(|| key_lower.strip_prefix("channel"))
        .or_else(|| key_lower.strip_prefix("ch_"))
        .or_else(|| key_lower.strip_prefix("ch"))?;
    let idx: usize = rest.parse().ok()?;
    if (1..=CHANNEL_COUNT).contains(&idx) {
        Some(idx - 1)
    } else {
        None
    }
}

/// Updates properties on a `TrendGraph` node (`channel_1`..`channel_8`, `variable` when exactly
/// one channel is active, `trigger_clear`, `description`, plus animation-backed `interlock` and
/// `visibility`). Passing an empty string for `channel_N` disables that channel; passing an empty
/// string for `trigger_clear` clears the trigger.
/// Returns `(changes, referenced_variables)`.
pub fn set_trend_properties(node: &mut Node, props: &BTreeMap<String, String>) -> R<(Vec<String>, Vec<String>)> {
    if node.kind() != "TrendGraph" {
        return Err(format!("'{}' is a {}, not a TrendGraph", node.name(), node.kind()));
    }
    if props.is_empty() {
        return Err("no properties specified".into());
    }
    let mut tg = TrendGraph::parse(node.class_data())?;
    let mut changes = Vec::new();
    let mut vars = Vec::new();
    let mut anim_props = BTreeMap::new();
    let mut class_dirty = false;
    let mut add_var = |v: &str| {
        if !vars.iter().any(|x| x == v) {
            vars.push(v.to_owned());
        }
    };

    for (key, value) in props {
        let v = value.trim();
        let kl = key.to_ascii_lowercase();
        if let Some(ch_idx) = parse_channel_index(&kl) {
            let ch = &mut tg.channels[ch_idx];
            if v.is_empty() {
                ch.enabled = 0;
                ch.variable = TrendGraph::empty_channel_expr();
                class_dirty = true;
                changes.push(format!("channel_{} = (disabled)", ch_idx + 1));
            } else {
                if !is_valid_var_path(v) {
                    return Err(format!("TrendGraph '{}' channel_{}: invalid variable name '{v}'", node.name(), ch_idx + 1));
                }
                let old_flags = ch.variable.flags;
                let mut e = TrendGraph::channel_expr(v);
                if old_flags != 0 {
                    e.flags = old_flags;
                }
                ch.enabled = 0xFFFF;
                ch.variable = e;
                add_var(v);
                class_dirty = true;
                changes.push(format!("channel_{} = {v}", ch_idx + 1));
            }
            continue;
        }
        match kl.as_str() {
            "variable" | "var" | "tag" => {
                let active: Vec<usize> = tg
                    .channels
                    .iter()
                    .enumerate()
                    .filter_map(|(i, c)| c.is_enabled().then_some(i))
                    .collect();
                if active.is_empty() {
                    return Err(format!(
                        "TrendGraph '{}' has no active channels; specify channel_1..channel_8 to enable and bind a channel",
                        node.name()
                    ));
                }
                if active.len() > 1 {
                    return Err(format!(
                        "TrendGraph '{}' has {} active channels; specify channel_1..channel_8 explicitly",
                        node.name(),
                        active.len()
                    ));
                }
                if v.is_empty() {
                    return Err(format!(
                        "TrendGraph '{}': 'variable' cannot be empty (use channel_{} = \"\" to disable it)",
                        node.name(),
                        active[0] + 1
                    ));
                }
                if !is_valid_var_path(v) {
                    return Err(format!("TrendGraph '{}': invalid variable name '{v}'", node.name()));
                }
                let ch_idx = active[0];
                let ch = &mut tg.channels[ch_idx];
                let old_flags = ch.variable.flags;
                let mut e = TrendGraph::channel_expr(v);
                if old_flags != 0 {
                    e.flags = old_flags;
                }
                ch.variable = e;
                add_var(v);
                class_dirty = true;
                changes.push(format!("channel_{} = {v}", ch_idx + 1));
            }
            "trigger_clear" | "triggerclear" => {
                if v.is_empty() {
                    tg.enable_trigger_clear = 0;
                    tg.trigger_clear = TrendGraph::empty_trigger_clear();
                    class_dirty = true;
                    changes.push("trigger_clear = (cleared)".into());
                } else {
                    if !is_valid_var_path(v) {
                        return Err(format!("TrendGraph '{}' trigger_clear: invalid variable name '{v}'", node.name()));
                    }
                    let old_flags = tg.trigger_clear.flags;
                    let mut e = Expr::bit_dest(v);
                    if old_flags != 0 {
                        e.flags = old_flags;
                    }
                    tg.enable_trigger_clear = 0xFFFF;
                    tg.trigger_clear = e;
                    add_var(v);
                    class_dirty = true;
                    changes.push(format!("trigger_clear = {v}"));
                }
            }
            "description" => {
                tg.description = v.to_owned();
                class_dirty = true;
                changes.push(format!("description = {v}"));
            }
            "interlock" | "interlock_tag" | "interlocktag" | "visibility" | "visibility_control" | "visibilitycontrol" => {
                anim_props.insert(key.clone(), value.clone());
            }
            _ => {
                return Err(format!(
                    "TrendGraph '{}' does not support property '{key}' (supported: channel_1..channel_8, variable, trigger_clear, description, interlock, visibility)",
                    node.name()
                ));
            }
        }
    }

    if class_dirty {
        tg.validate_node(node).map_err(|e| format!("[MCP] Error 99012: {e}"))?;
        node.set_class_data(&tg.write())?;
    }
    if !anim_props.is_empty() {
        let (ach, avars) = anim::set_node_anim_properties(node, &anim_props)?;
        changes.extend(ach);
        for v in avars {
            add_var(&v);
        }
    }
    Ok((changes, vars))
}

/// Replaces `old` with `new` inside structured expressions of a `TrendGraph`
/// (enabled channels and `trigger_clear`). Returns how many expressions were updated.
pub fn replace_trend_expressions(node: &mut Node, old: &str, new: &str) -> R<usize> {
    if node.kind() != "TrendGraph" {
        return Ok(0);
    }
    let Ok(mut tg) = TrendGraph::parse(node.class_data()) else {
        return Ok(0);
    };
    let mut hits = 0;
    for ch in &mut tg.channels {
        if !ch.is_enabled() || ch.variable.raw.is_empty() {
            continue;
        }
        let ui = ch.variable.ui_string();
        if ui.contains(old) {
            let new_ui = ui.replace(old, new);
            if ch.variable.placeholders.is_empty() && is_valid_var_path(&new_ui) {
                let old_flags = ch.variable.flags;
                let mut rebuilt = TrendGraph::channel_expr(&new_ui);
                if old_flags != 0 {
                    rebuilt.flags = old_flags;
                }
                ch.variable = rebuilt;
                hits += 1;
            } else if ch.variable.replace_expr(old, new)? {
                hits += 1;
            }
        }
    }
    if tg.enable_trigger_clear != 0 && tg.trigger_clear.replace_expr(old, new)? {
        hits += 1;
    }
    if hits > 0 {
        tg.validate_node(node).map_err(|e| format!("[MCP] Error 99012: {e}"))?;
        node.set_class_data(&tg.write())?;
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trend_axis_label_v7_roundtrips_without_shifting_the_channels() {
        let mut tg = TrendGraph::default_trend(521, 320);
        let raw = tg.write();
        let start = raw.windows(51).position(|part| part == tg.axis_label_block).unwrap();
        let mut disk = raw;
        disk[start + 24] = 7;
        disk.drain(start + 46..start + 50);
        tg = TrendGraph::parse(&disk).unwrap();
        assert_eq!(tg.write(), disk);
        tg.description = "Updated".into();
        assert_eq!(TrendGraph::parse(&tg.write()).unwrap(), tg);
        disk[start + 24] = 9;
        assert!(TrendGraph::parse(&disk).is_err());
    }

    #[test]
    fn moving_a_trend_does_not_change_the_sample_limit() {
        let mut tg = TrendGraph::default_trend(180, 185);
        let mut node = Node::new_leaf(
            crate::objects::guid_bytes(GUID_TREND_GRAPH).unwrap(),
            "Test",
            [4, 4, 180, 185],
            &crate::objects::EMPTY_EXTENSION,
            &tg.write(),
        )
        .unwrap();
        tg.num_samples = 142;
        tg.validate_node(&node).unwrap();
        tg.num_samples = 143;
        assert!(tg.validate_node(&node).is_err());
        node.shift(100, 0).unwrap();
        assert!(tg.validate_node(&node).is_err());
    }

    #[test]
    fn default_trend_samples_follow_the_available_width() {
        for (width, limit) in [(160, 122), (180, 142), (220, 182), (240, 202), (300, 262), (400, 362), (521, 483)] {
            let mut tg = TrendGraph::default_trend(width, 200);
            assert_eq!(tg.num_samples, limit.min(480));
            tg.num_samples = limit;
            tg.validate_editor(width).unwrap();
            tg.num_samples += 1;
            assert!(tg.validate_editor(width).is_err());
        }
        assert!(TrendGraph::default_trend(39, 200).validate_editor(39).is_err());
    }

    #[test]
    fn trend_limits_use_utf16_and_non_empty_ranges() {
        let mut tg = TrendGraph::default_trend(400, 240);
        tg.num_samples = 2;
        tg.description = "x".repeat(253) + "\u{1f4c8}";
        tg.validate_editor(400).unwrap();
        tg.description.push('x');
        assert!(tg.validate_editor(400).is_err());
        tg.description.clear();
        tg.num_samples = 1;
        assert!(tg.validate_editor(400).is_err());
        tg.num_samples = 2;
        tg.scroll = 0;
        assert!(tg.validate_editor(400).is_err());
        tg.scroll = 1;
        tg.value_range_to = tg.value_range_from;
        assert!(tg.validate_editor(400).is_err());
    }

    #[test]
    fn roundtrips_built_trend_graph() {
        let mut tg = TrendGraph::default_trend(400, 240);
        tg.description = "Temp trend".into();
        tg.value_range_from = 0.0;
        tg.value_range_to = 200.0;
        tg.display_range_min = 0.0;
        tg.display_range_max = 200.0;
        tg.channels[0] = TrendChannel::active("Tank.Temp", Color(0x0000_00FF), 2.0, 0.0, 200.0);
        tg.channels[1] = TrendChannel::active("Tank.Setpoint", Color(0x0000_FF00), 1.5, 0.0, 200.0);

        let raw = tg.write();
        let parsed = TrendGraph::parse(&raw).unwrap();
        assert_eq!(parsed, tg);
        assert_eq!(parsed.write(), raw);
        assert_eq!(parsed.active_channels(), 2);
        assert_eq!(parsed.variables(), vec!["Tank.Temp", "Tank.Setpoint"]);
        assert_eq!(parsed.channels.len(), CHANNEL_COUNT);
        assert_eq!(parsed.channels[0].style.line_width, 2.0);
        assert_eq!(parsed.channels[0].style.max_val, 200.0);
        assert!(!parsed.channels[2].is_enabled());
    }

    #[test]
    fn default_axis_label_block_matches_pk_trace_corpus() {
        let path = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\clips\PK_Trace.bin"));
        if !path.is_file() {
            return;
        }
        let raw = std::fs::read(path).unwrap();
        let clip = crate::objects::Clip::from_bytes(&raw).unwrap();
        let node = clip.objects.iter().find(|n| n.kind() == "TrendGraph").expect("TrendGraph in PK_Trace.bin");
        let real = TrendGraph::parse(node.class_data()).unwrap();
        assert_eq!(TrendGraph::default_axis_label_block(521, 320), real.axis_label_block);
        assert_eq!(TrendGraph::empty_trigger_clear(), real.trigger_clear);
        assert_eq!(TrendChannel::inactive(), real.channels[3]);
    }

    #[test]
    fn set_and_replace_trend_properties_roundtrip() {
        let tg = TrendGraph::default_trend(400, 240);
        let mut node = Node::new_leaf(
            crate::objects::guid_bytes(GUID_TREND_GRAPH).unwrap(),
            "Trend01",
            [0, 0, 400, 240],
            &crate::objects::EMPTY_EXTENSION,
            &tg.write(),
        )
        .unwrap();

        // 0 active channels -> `variable` fails cleanly.
        assert!(set_trend_properties(&mut node, &[("variable".into(), "Tank.Temp".into())].into()).is_err());

        // Enable channel_1 + trigger_clear.
        let props: BTreeMap<String, String> = [
            ("channel_1".into(), "Tank.Temp".into()),
            ("trigger_clear".into(), "Tank.Clear".into()),
        ]
        .into();
        let (ch, vars) = set_trend_properties(&mut node, &props).unwrap();
        assert_eq!(ch.len(), 2);
        assert!(vars.contains(&"Tank.Temp".to_owned()));
        assert!(vars.contains(&"Tank.Clear".to_owned()));

        // Single active channel -> `variable` rebinds channel_1 cleanly.
        set_trend_properties(&mut node, &[("variable".into(), "Tank.Temp2".into())].into()).unwrap();
        let parsed = TrendGraph::parse(node.class_data()).unwrap();
        assert_eq!(parsed.write(), node.class_data());
        assert_eq!(parsed.channels[0].variable_name().as_deref(), Some("Tank.Temp2"));
        assert_eq!(parsed.variables(), vec!["Tank.Temp2", "Tank.Clear"]);

        // Two active channels -> `variable` errors as ambiguous; channel_2="" disables it.
        set_trend_properties(&mut node, &[("channel_2".into(), "Tank.Press".into())].into()).unwrap();
        assert!(set_trend_properties(&mut node, &[("variable".into(), "X".into())].into()).is_err());
        assert_eq!(replace_trend_expressions(&mut node, "Tank.Press", "Tank.Press2").unwrap(), 1);
        let parsed2 = TrendGraph::parse(node.class_data()).unwrap();
        assert_eq!(parsed2.channels[1].variable_name().as_deref(), Some("Tank.Press2"));

        set_trend_properties(&mut node, &[("channel_2".into(), "".into()), ("trigger_clear".into(), "".into())].into()).unwrap();
        let parsed3 = TrendGraph::parse(node.class_data()).unwrap();
        assert!(!parsed3.channels[1].is_enabled());
        assert_eq!(parsed3.enable_trigger_clear, 0);
    }
}
