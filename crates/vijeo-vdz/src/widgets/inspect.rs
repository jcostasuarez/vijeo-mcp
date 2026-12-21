//! Structured widget inspection across all 25 Vijeo-Designer screen object classes.
//!
//! Exposes typed summaries (`WidgetSummary` / `WidgetDetail`) and human-readable metadata for
//! `Node::inspect` and `Node::strings` (`vdz_panel_objects`).

use crate::objects::Node;

use super::alarm_summary::AlarmSummary;
use super::anim;
use super::arc::Arc;
use super::bargraph::BarGraph;
use super::display::DataDisplay;
use super::geometry::{BezierCurve, Dot, Pie, Scale, SymPolygon};
use super::image::Image;
use super::media::{JpegSource, JpegViewer, TabletPart, Video, VideoPayload};
use super::meter::Meter;
use super::nativelist::NativeList;
use super::selector::Selector;
use super::shapes::{Polygon, Polyline};
use super::switch::{self, Switch};
use super::trend::TrendGraph;

/// Summary of an active `TrendGraph` channel.
#[derive(Debug, Clone, PartialEq)]
pub struct TrendChannelInfo {
    /// 1-based channel index (1..=8).
    pub index: usize,
    pub variable: Option<String>,
    pub line_color: u32,
    pub line_width: f64,
}

/// Widget-specific details supported by [`inspect_node`].
#[derive(Debug, Clone, PartialEq)]
pub enum WidgetDetail {
    Polyline {
        points: Vec<(f64, f64)>,
        line_color: u32,
        line_width: f64,
        line_style: u32,
        arrows: String,
    },
    Polygon {
        points: Vec<(f64, f64)>,
        fore_color: u32,
        line_color: u32,
        line_width: f64,
        pattern: u16,
    },
    Image {
        original_path: String,
        resource_name: String,
        format: &'static str,
        byte_len: usize,
        display_mode: &'static str,
        transparency: bool,
        transparent_color: u32,
        emf_transparent_color: u32,
    },
    NativeList {
        style_name: String,
        variable: Option<String>,
        num_states: u16,
        color_resource_id: String,
        text_resource_id: String,
        interlock: Option<String>,
        visibility: Option<String>,
        security_group: String,
    },
    TrendGraph {
        description: String,
        num_samples: u16,
        scroll: u16,
        value_range: (f64, f64),
        display_range: (f64, f64),
        active_channels: usize,
        channels: Vec<TrendChannelInfo>,
    },
    BarGraph {
        style_name: String,
        variable: Option<String>,
        min: String,
        max: String,
        direction: &'static str,
        major_divisions: u16,
        minor_divisions: u16,
        bar_width_pct: u16,
        bar_color: Option<u32>,
        plate_color: Option<u32>,
        security_group: String,
    },
    Meter {
        style_name: String,
        variable: Option<String>,
        min: String,
        max: String,
        start_angle: u16,
        end_angle: u16,
        major_divisions: u8,
        minor_divisions: u8,
        radius: f32,
        center: (f32, f32),
        needle_color: Option<u32>,
        plate_color: Option<u32>,
        security_group: String,
    },
    Arc {
        line_color: u32,
        back_color: u32,
        line_width: f64,
        line_style: u32,
        start_angle_deg: f64,
        end_angle_deg: f64,
        sweep_angle_deg: f64,
    },
    Switch {
        interlock: Option<String>,
        visibility: Option<String>,
        lamp: Option<String>,
        monitor: Option<String>,
        security_group: String,
        buzzer: bool,
    },
    DataDisplay {
        display_kind: &'static str,
        variable: Option<String>,
        numeric_type: Option<&'static str>,
        format: Option<&'static str>,
        whole_digits: Option<u16>,
        decimal_digits: Option<u16>,
        zero_suppress: Option<bool>,
        display_zero: Option<bool>,
        digit_grouping: Option<bool>,
        display_length: Option<u16>,
        input_enabled: bool,
        interlock: Option<String>,
        visibility: Option<String>,
        security_group: String,
    },
    AlarmSummary {
        alarm_group: String,
        alarm_list: &'static str,
        visible_columns: usize,
        column_widths: Vec<u16>,
        custom_buttons: usize,
        show_buttons: bool,
        double_line: bool,
    },
    Dot {
        x: f64,
        y: f64,
        color: u32,
        size: u32,
    },
    Pie {
        fill_color: u32,
        line_color: u32,
        line_width: f64,
        start_angle_deg: f64,
        end_angle_deg: f64,
    },
    SymPolygon {
        num_sides: f64,
        star: bool,
        angle_deg: f64,
        fill_color: u32,
        line_color: u32,
        line_width: f64,
    },
    BezierCurve {
        points: Vec<(f64, f64)>,
        line_color: u32,
        line_width: f64,
        line_style: u32,
    },
    Scale {
        num_divisions: u32,
        sub_divisions: f64,
        orientation: u32,
        start_angle_deg: f64,
        end_angle_deg: f64,
        line_color: u32,
        line_width: f64,
    },
    JpegViewer {
        image_name: String,
        source_mode: &'static str,
        use_control: bool,
    },
    Video {
        source_type: &'static str,
        file_alias: Option<String>,
        channel_param: Option<u16>,
    },
    TabletPart {
        name_or_id: String,
        style_primary: String,
        style_secondary: String,
    },
    Selector {
        selector_kind: &'static str,
        num_positions: u16,
        variable: Option<String>,
        action_count: usize,
        start_angle: u16,
        end_angle: u16,
        radius: f32,
        style_name: String,
        security_group: String,
    },
}

/// Structured summary of a screen object decoded from binary.
#[derive(Debug, Clone, PartialEq)]
pub struct WidgetSummary {
    pub kind: String,
    pub detail: WidgetDetail,
    /// Variables referenced by the widget (in its own class data and animations).
    pub variables: Vec<String>,
    /// Number of animations present in the header extension.
    pub animations: usize,
}

fn animation_info(node: &Node) -> (usize, Vec<String>) {
    let Some(ext) = node.extension() else {
        return (0, Vec::new());
    };
    let count = anim::parse_ext(ext).map(|a| a.len()).unwrap_or(0);
    let mut vars = Vec::new();
    for s in crate::objects::strings_in(ext, 0) {
        if let Some(v) = s.strip_prefix("TagDB.") {
            let v = v.trim();
            if !v.is_empty() && !vars.iter().any(|x| x == v) {
                vars.push(v.to_owned());
            }
        }
    }
    (count, vars)
}

/// Inspects a leaf [`Node`] if it belongs to one of the classes with a structured inspector
/// (`Polyline`, `Polygon`, `Image`, `NativeList`, `TrendGraph`, `BarGraph`, `Meter`, `Arc`).
pub fn inspect_node(node: &Node) -> Option<WidgetSummary> {
    if node.is_group() {
        return None;
    }
    let kind = node.kind();
    let data = node.class_data();
    let (animations, mut variables) = animation_info(node);

    let detail = match kind.as_str() {
        "Polyline" => {
            let p = Polyline::parse(data).ok()?;
            WidgetDetail::Polyline {
                points: p.points,
                line_color: p.line_color.0,
                line_width: p.line_width,
                line_style: p.line_style,
                arrows: p.arrows.xml(),
            }
        }
        "Polygon" => {
            let p = Polygon::parse(data).ok()?;
            WidgetDetail::Polygon {
                points: p.points,
                fore_color: p.fore_color.0,
                line_color: p.line_color.0,
                line_width: p.line_width,
                pattern: p.pattern,
            }
        }
        "Image" => {
            let img = Image::parse(data).ok()?;
            WidgetDetail::Image {
                resource_name: img.resource_name().to_owned(),
                original_path: img.original_path.clone(),
                format: img.payload.format_name(),
                byte_len: img.payload.byte_len(),
                display_mode: img.display_mode().as_str(),
                transparency: img.transparency_enabled(),
                transparent_color: img.transparent_color.0,
                emf_transparent_color: img.emf_transparent_color.0,
            }
        }
        "NativeList" => {
            let nl = NativeList::parse(data).ok()?;
            let var = nl.variable_name();
            if let Some(v) = &var {
                if !variables.contains(v) {
                    variables.push(v.clone());
                }
            }
            for e in [&nl.interlock, &nl.visibility].into_iter().flatten() {
                for v in e.referenced_vars() {
                    if !variables.contains(&v) {
                        variables.push(v);
                    }
                }
            }
            let non_empty_ui = |o: &Option<super::expr::Expr>| {
                o.as_ref().map(|e| e.ui_string()).filter(|s| !s.trim().is_empty())
            };
            WidgetDetail::NativeList {
                style_name: nl.part.style_name,
                variable: var,
                num_states: nl.num_states,
                color_resource_id: nl.color_resource_id,
                text_resource_id: nl.text_resource_id,
                interlock: non_empty_ui(&nl.interlock),
                visibility: non_empty_ui(&nl.visibility),
                security_group: nl.security_group,
            }
        }
        "TrendGraph" => {
            let tg = TrendGraph::parse(data).ok()?;
            for v in tg.variables() {
                if !variables.contains(&v) {
                    variables.push(v);
                }
            }
            let active_channels = tg.active_channels();
            let channels = tg
                .channels
                .iter()
                .enumerate()
                .filter(|(_, c)| c.is_enabled())
                .map(|(i, c)| TrendChannelInfo {
                    index: i + 1,
                    variable: c.variable_name(),
                    line_color: c.style.line_fore_color.0,
                    line_width: c.style.line_width,
                })
                .collect();
            WidgetDetail::TrendGraph {
                description: tg.description,
                num_samples: tg.num_samples,
                scroll: tg.scroll,
                value_range: (tg.value_range_from, tg.value_range_to),
                display_range: (tg.display_range_min, tg.display_range_max),
                active_channels,
                channels,
            }
        }
        "BarGraph" => {
            let bg = BarGraph::parse(data).ok()?;
            for v in bg.variables() {
                if !variables.contains(&v) {
                    variables.push(v);
                }
            }
            WidgetDetail::BarGraph {
                variable: bg.variable_name(),
                min: bg.min_text().to_owned(),
                max: bg.max_text().to_owned(),
                direction: bg.bar_direction().as_str(),
                major_divisions: bg.major_divisions,
                minor_divisions: bg.minor_divisions,
                bar_width_pct: bg.bar_width_pct,
                bar_color: bg.bar_color(),
                plate_color: bg.plate_color(),
                style_name: bg.style_name,
                security_group: bg.security_group,
            }
        }
        "Meter" => {
            let m = Meter::parse(data).ok()?;
            for v in m.variables() {
                if !variables.contains(&v) {
                    variables.push(v);
                }
            }
            WidgetDetail::Meter {
                variable: m.variable_name(),
                min: m.min_text().to_owned(),
                max: m.max_text().to_owned(),
                start_angle: m.start_angle,
                end_angle: m.end_angle,
                major_divisions: m.major_divisions,
                minor_divisions: m.minor_divisions,
                radius: m.radius,
                center: (m.center_x, m.center_y),
                needle_color: m.needle_color(),
                plate_color: m.plate_color(),
                style_name: m.style_name,
                security_group: m.security_group,
            }
        }
        "Arc" => {
            let a = Arc::parse(data).ok()?;
            WidgetDetail::Arc {
                line_color: a.line_color.0,
                back_color: a.back_color.0,
                line_width: a.line_width,
                line_style: a.line_style,
                start_angle_deg: a.start_angle_deg(),
                end_angle_deg: a.end_angle_deg(),
                sweep_angle_deg: a.sweep_angle_deg(),
            }
        }
        "Switch" => {
            let sw = Switch::parse(data).ok()?;
            for e in [&sw.interlock, &sw.visibility, &sw.lamp, &sw.monitor].into_iter().flatten() {
                for v in e.referenced_vars() {
                    if !variables.contains(&v) {
                        variables.push(v);
                    }
                }
            }
            let non_empty_ui = |o: &Option<super::expr::Expr>| {
                o.as_ref().map(|e| e.ui_string()).filter(|s| !s.trim().is_empty())
            };
            WidgetDetail::Switch {
                interlock: non_empty_ui(&sw.interlock),
                visibility: non_empty_ui(&sw.visibility),
                lamp: non_empty_ui(&sw.lamp),
                monitor: non_empty_ui(&sw.monitor),
                security_group: sw.security_group,
                buzzer: sw.mask & switch::mask::BUZZER != 0,
            }
        }
        "DataDisplay" => {
            let dd = DataDisplay::parse(data).ok()?;
            for e in [dd.variable.as_ref(), dd.interlock.expr.as_ref(), dd.visibility.expr.as_ref()].into_iter().flatten() {
                for v in e.referenced_vars() {
                    if !variables.contains(&v) {
                        variables.push(v);
                    }
                }
            }
            let non_empty_ui = |o: Option<&super::expr::Expr>| o.map(|e| e.ui_string()).filter(|s| !s.trim().is_empty());
            let display_kind = match dd.kind {
                super::display::kind::NUMERIC => "Numeric",
                super::display::kind::STRING => "String",
                super::display::kind::DATE => "Date",
                super::display::kind::TIME => "Time",
                _ => "Unknown",
            };
            let (numeric_type, format, whole_digits, decimal_digits, zero_suppress, display_zero, digit_grouping) =
                if let Some(num) = &dd.numeric {
                    let nt = if num.data_type == super::display::fmt::FLOAT { "Float" } else { "Integer" };
                    let fmt = if num.data_type == super::display::fmt::FLOAT {
                        match dd.format {
                            super::display::fmt::FIXED => "Fixed",
                            super::display::fmt::AUTO => "Auto",
                            super::display::fmt::SCIENTIFIC => "Scientific",
                            _ => "Fixed",
                        }
                    } else {
                        match dd.format {
                            super::display::fmt::DEC => "Dec",
                            super::display::fmt::HEX => "Hex",
                            super::display::fmt::OCT => "Oct",
                            super::display::fmt::BIN => "Bin",
                            _ => "Dec",
                        }
                    };
                    (
                        Some(nt),
                        Some(fmt),
                        Some(num.whole_digits),
                        Some(num.decimal_digits),
                        Some(num.zero_suppress != 0),
                        Some(num.display_zero != 0),
                        Some(num.digit_grouping != 0),
                    )
                } else {
                    (None, None, None, None, None, None, None)
                };
            WidgetDetail::DataDisplay {
                display_kind,
                variable: non_empty_ui(dd.variable.as_ref()),
                numeric_type,
                format,
                whole_digits,
                decimal_digits,
                zero_suppress,
                display_zero,
                digit_grouping,
                display_length: dd.display_length,
                input_enabled: dd.input_enabled != 0,
                interlock: (dd.interlock.enabled != 0).then(|| non_empty_ui(dd.interlock.expr.as_ref())).flatten(),
                visibility: (dd.visibility.enabled != 0).then(|| non_empty_ui(dd.visibility.expr.as_ref())).flatten(),
                security_group: dd.security_group,
            }
        }
        "AlarmSummary" => {
            let a = AlarmSummary::parse(data).ok()?;
            let mut visible: Vec<_> = a.columns.iter().filter(|c| c.visible != 0).collect();
            visible.sort_by_key(|c| c.order);
            WidgetDetail::AlarmSummary {
                alarm_group: a.alarm_group_name.clone(),
                alarm_list: a.alarm_list_kind(),
                visible_columns: visible.len(),
                column_widths: visible.iter().map(|c| c.width).collect(),
                custom_buttons: a.button_groups.iter().map(Vec::len).sum(),
                show_buttons: a.show_buttons != 0,
                double_line: a.display_mode != 0,
            }
        }
        "Dot" => {
            let d = Dot::parse(data).ok()?;
            WidgetDetail::Dot { x: d.x, y: d.y, color: d.color.0, size: d.size }
        }
        "Pie" => {
            let p = Pie::parse(data).ok()?;
            WidgetDetail::Pie {
                fill_color: p.fill_color.0,
                line_color: p.line_color.0,
                line_width: p.line_width,
                start_angle_deg: p.start_angle_deg(),
                end_angle_deg: p.end_angle_deg(),
            }
        }
        "SymPolygon" => {
            let sp = SymPolygon::parse(data).ok()?;
            WidgetDetail::SymPolygon {
                num_sides: sp.num_sides,
                star: sp.shape_flag != 0,
                angle_deg: sp.angle.to_degrees(),
                fill_color: sp.fill_color.0,
                line_color: sp.line_color.0,
                line_width: sp.line_width,
            }
        }
        "BezierCurve" => {
            let bz = BezierCurve::parse(data).ok()?;
            WidgetDetail::BezierCurve {
                points: bz.points,
                line_color: bz.line_color.0,
                line_width: bz.line_width,
                line_style: bz.line_style,
            }
        }
        "Scale" => {
            let sc = Scale::parse(data).ok()?;
            WidgetDetail::Scale {
                num_divisions: sc.num_divisions,
                sub_divisions: sc.sub_divisions,
                orientation: sc.orientation,
                start_angle_deg: sc.start_angle.to_degrees(),
                end_angle_deg: sc.end_angle.to_degrees(),
                line_color: sc.line_color.0,
                line_width: sc.line_width,
            }
        }
        "JpegViewer" => {
            let jv = JpegViewer::parse(data).ok()?;
            let source_mode = match &jv.source {
                JpegSource::Indexed(_) => "Indexed",
                JpegSource::Dynamic(e) => {
                    for v in e.referenced_vars() {
                        if !variables.contains(&v) {
                            variables.push(v);
                        }
                    }
                    "Dynamic"
                }
                JpegSource::Other(_) => "Other",
            };
            WidgetDetail::JpegViewer {
                image_name: jv.image_name,
                source_mode,
                use_control: jv.use_control != 0,
            }
        }
        "Video" => {
            let vd = Video::parse(data).ok()?;
            let (source_type, file_alias, channel_param) = match &vd.payload {
                VideoPayload::Movie { file_alias, source_expr, .. } => {
                    if let Some(e) = source_expr {
                        for v in e.referenced_vars() {
                            if !variables.contains(&v) {
                                variables.push(v);
                            }
                        }
                    }
                    ("Movie", file_alias.clone(), None)
                }
                VideoPayload::Live { channel_param, control_expr, capture, status_expr } => {
                    for e in [
                        control_expr.as_deref(),
                        capture.as_deref().map(|(e, _)| e),
                        status_expr.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        for v in e.referenced_vars() {
                            if !variables.contains(&v) {
                                variables.push(v);
                            }
                        }
                    }
                    ("Live", None, *channel_param)
                }
            };
            WidgetDetail::Video { source_type, file_alias, channel_param }
        }
        "TabletPart" => {
            let tp = TabletPart::parse(data).ok()?;
            WidgetDetail::TabletPart {
                name_or_id: tp.name_or_id,
                style_primary: tp.style_primary,
                style_secondary: tp.style_secondary,
            }
        }
        "Selector" => {
            let sel = Selector::parse(data).ok()?;
            for v in sel.variables() {
                if !variables.contains(&v) {
                    variables.push(v);
                }
            }
            WidgetDetail::Selector {
                selector_kind: sel.kind().as_str(),
                num_positions: sel.num_positions,
                variable: sel.variable_name(),
                action_count: sel.action_count(),
                start_angle: sel.start_angle,
                end_angle: sel.end_angle,
                radius: sel.radius,
                style_name: sel.style_name,
                security_group: sel.security_group,
            }
        }
        _ => return None,
    };

    Some(WidgetSummary { kind, detail, variables, animations })
}

/// Compact summary strings used to enrich `Node::strings()` (`vdz_panel_objects`).
pub fn summary_strings(node: &Node) -> Vec<String> {
    let mut out = match inspect_node(node).map(|info| info.detail) {
        Some(WidgetDetail::Polyline { points, line_color, line_width, .. }) => {
            vec![format!("points={}", points.len()), format!("line={line_color:06X} {line_width}px")]
        }
        Some(WidgetDetail::Polygon { points, fore_color, line_color, line_width, .. }) => {
            vec![
                format!("points={}", points.len()),
                format!("fill={fore_color:06X}"),
                format!("line={line_color:06X} {line_width}px"),
            ]
        }
        Some(WidgetDetail::Image { format, byte_len, display_mode, transparency, transparent_color, .. }) => {
            let mut v = vec![format!("format={format} ({byte_len} B)"), format!("mode={display_mode}")];
            if transparency {
                v.push(format!("transparent={transparent_color:06X}"));
            }
            v
        }
        Some(WidgetDetail::NativeList { num_states, interlock, visibility, .. }) => {
            let mut v = vec![format!("states={num_states}")];
            if let Some(il) = interlock {
                v.push(format!("interlock={il}"));
            }
            if let Some(vis) = visibility {
                v.push(format!("visibility={vis}"));
            }
            v
        }
        Some(WidgetDetail::TrendGraph { num_samples, value_range, active_channels, .. }) => {
            vec![
                format!("samples={num_samples}"),
                format!("range={}..{}", value_range.0, value_range.1),
                format!("channels={active_channels}/{}", super::trend::CHANNEL_COUNT),
            ]
        }
        Some(WidgetDetail::BarGraph { min, max, direction, major_divisions, bar_color, .. }) => {
            let mut v = vec![
                format!("range={min}..{max}"),
                format!("dir={direction}"),
                format!("div={major_divisions}"),
            ];
            if let Some(c) = bar_color {
                v.push(format!("bar={c:06X}"));
            }
            v
        }
        Some(WidgetDetail::Meter { min, max, start_angle, end_angle, major_divisions, needle_color, .. }) => {
            let mut v = vec![
                format!("range={min}..{max}"),
                format!("angles={start_angle}..{end_angle}deg"),
                format!("div={major_divisions}"),
            ];
            if let Some(c) = needle_color {
                v.push(format!("needle={c:06X}"));
            }
            v
        }
        Some(WidgetDetail::Arc { line_color, line_width, start_angle_deg, end_angle_deg, .. }) => {
            vec![
                format!("angles={start_angle_deg:.1}..{end_angle_deg:.1}deg"),
                format!("line={line_color:06X} {line_width}px"),
            ]
        }
        Some(WidgetDetail::Switch { interlock, visibility, lamp, monitor, .. }) => {
            let mut v = Vec::new();
            if let Some(il) = interlock {
                v.push(format!("interlock={il}"));
            }
            if let Some(vis) = visibility {
                v.push(format!("visibility={vis}"));
            }
            if let Some(l) = lamp {
                v.push(format!("lamp={l}"));
            }
            if let Some(m) = monitor {
                v.push(format!("monitor={m}"));
            }
            v
        }
        Some(WidgetDetail::DataDisplay {
            numeric_type,
            format,
            whole_digits,
            decimal_digits,
            zero_suppress,
            display_zero,
            digit_grouping,
            display_length,
            interlock,
            visibility,
            ..
        }) => {
            let mut v = Vec::new();
            if let (Some(nt), Some(fmt), Some(whole), Some(dec)) = (numeric_type, format, whole_digits, decimal_digits) {
                let mut s = format!("numeric={nt}/{fmt} whole={whole} decimals={dec}");
                if zero_suppress == Some(false) {
                    s.push_str(" zero_suppress=false");
                }
                if display_zero == Some(false) {
                    s.push_str(" display_zero=false");
                }
                if digit_grouping == Some(true) {
                    s.push_str(" digit_grouping=true");
                }
                v.push(s);
            } else if let Some(len) = display_length {
                v.push(format!("length={len}"));
            }
            if let Some(il) = interlock {
                v.push(format!("interlock={il}"));
            }
            if let Some(vis) = visibility {
                v.push(format!("visibility={vis}"));
            }
            v
        }
        Some(WidgetDetail::AlarmSummary { alarm_group, alarm_list, visible_columns, column_widths, .. }) => {
            let mut v = Vec::new();
            if !alarm_group.is_empty() {
                v.push(format!("alarm_group={alarm_group}"));
            }
            v.push(format!("list={alarm_list}"));
            v.push(format!("columns={visible_columns}"));
            let widths = column_widths.iter().map(u16::to_string).collect::<Vec<_>>().join(",");
            v.push(format!("column_widths={widths}"));
            v
        }
        Some(WidgetDetail::Dot { color, size, .. }) => {
            vec![format!("dot={color:06X} {size}px")]
        }
        Some(WidgetDetail::Pie { fill_color, start_angle_deg, end_angle_deg, .. }) => {
            vec![format!("angles={start_angle_deg:.1}..{end_angle_deg:.1}deg"), format!("fill={fill_color:06X}")]
        }
        Some(WidgetDetail::SymPolygon { num_sides, star, fill_color, .. }) => {
            let shape = if star { "star" } else { "regular" };
            vec![format!("sides={num_sides} ({shape})"), format!("fill={fill_color:06X}")]
        }
        Some(WidgetDetail::BezierCurve { points, line_color, line_width, .. }) => {
            vec![format!("points={}", points.len()), format!("line={line_color:06X} {line_width}px")]
        }
        Some(WidgetDetail::Scale { num_divisions, sub_divisions, orientation, .. }) => {
            vec![format!("div={num_divisions} sub={sub_divisions} orient={orientation}")]
        }
        Some(WidgetDetail::JpegViewer { image_name, source_mode, .. }) => {
            let mut v = vec![format!("mode={source_mode}")];
            if !image_name.is_empty() {
                v.push(format!("image={image_name}"));
            }
            v
        }
        Some(WidgetDetail::Video { source_type, file_alias, channel_param }) => {
            let mut v = vec![format!("source={source_type}")];
            if let Some(f) = file_alias.filter(|s| !s.is_empty()) {
                v.push(format!("file={f}"));
            }
            if let Some(ch) = channel_param {
                v.push(format!("ch={ch}"));
            }
            v
        }
        Some(WidgetDetail::TabletPart { name_or_id, style_primary, .. }) => {
            let mut v = Vec::new();
            if !name_or_id.is_empty() {
                v.push(format!("id={name_or_id}"));
            }
            if !style_primary.is_empty() {
                v.push(format!("style={style_primary}"));
            }
            v
        }
        Some(WidgetDetail::Selector { selector_kind, num_positions, action_count, style_name, .. }) => {
            let mut v = vec![
                format!("kind={selector_kind}"),
                format!("positions={num_positions}"),
                format!("actions={action_count}"),
            ];
            if !style_name.is_empty() {
                v.push(format!("style={style_name}"));
            }
            v
        }
        None => Vec::new(),
    };
    if let Some(num) = anim::value_numeric_summary(node) {
        if !out.contains(&num) {
            out.push(num);
        }
    }
    if let Some(il) = anim::value_interlock(node) {
        let s = format!("interlock={il}");
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::Clip;

    fn corpus_clip(name: &str) -> Option<Clip> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus/clips")
            .join(name);
        if !path.exists() {
            return None;
        }
        Some(Clip::from_bytes(&std::fs::read(&path).unwrap()).unwrap())
    }

    fn walk_nodes<'a>(nodes: &'a [Node], out: &mut Vec<&'a Node>) {
        for n in nodes {
            out.push(n);
            for (_, c) in n.children() {
                walk_nodes(std::slice::from_ref(c), out);
            }
        }
    }

    #[test]
    fn inspects_real_corpus_images() {
        let Some(pk_flow) = corpus_clip("PK_Flow.bin") else { return };
        let mut nodes = Vec::new();
        walk_nodes(&pk_flow.objects, &mut nodes);
        let img_node = nodes.iter().find(|n| n.kind() == "Image").expect("PK_Flow Image01");
        let img = Image::parse(img_node.class_data()).unwrap();
        assert_eq!(img.write(), img_node.class_data());
        let summary = img_node.inspect().expect("Image summary");
        match summary.detail {
            WidgetDetail::Image { resource_name, format, display_mode, transparency, .. } => {
                assert_eq!(resource_name, "PID Assistanant.bmp");
                assert_eq!(format, "BMP");
                assert_eq!(display_mode, "Stretch");
                assert!(!transparency);
            }
            other => panic!("unexpected detail: {other:?}"),
        }
        assert!(img_node.strings().iter().any(|s| s.starts_with("format=BMP")));

        let Some(start) = corpus_clip("Start.bin") else { return };
        let mut s_nodes = Vec::new();
        walk_nodes(&start.objects, &mut s_nodes);
        let emf_node = s_nodes.iter().find(|n| n.name() == "EStopLocalErr").expect("EStopLocalErr");
        let emf = Image::parse(emf_node.class_data()).unwrap();
        assert_eq!(emf.write(), emf_node.class_data());
        let summary = emf_node.inspect().expect("EMF summary");
        match summary.detail {
            WidgetDetail::Image { format, display_mode, transparency, transparent_color, emf_transparent_color, .. } => {
                assert_eq!(format, "EMF");
                assert_eq!(display_mode, "Stretch");
                assert!(transparency);
                assert_eq!(transparent_color, 0x007B_08FF);
                assert_eq!(emf_transparent_color, 0x08);
            }
            other => panic!("unexpected detail: {other:?}"),
        }
    }

    #[test]
    fn inspects_real_corpus_nativelists() {
        for (file, expected) in [
            ("LXM28.bin", vec![("PTOStatus", 8u16, "ColorPTOStatus", "TextPTOStatus"), ("BufferMode", 5, "ColorPTOBufferMode", "TextPTOBufferMode")]),
            ("PK_Parameters.bin", vec![("MessageDisplay01", 27, "ColorResource001", "PIDStates"), ("MessageDisplay02", 5, "ColorResource001", "PIDTypes")]),
        ] {
            let Some(clip) = corpus_clip(file) else { continue };
            let mut nodes = Vec::new();
            walk_nodes(&clip.objects, &mut nodes);
            for (name, states, color_res, text_res) in expected {
                let n = nodes.iter().find(|n| n.name() == name && n.kind() == "NativeList").unwrap_or_else(|| panic!("{file} missing {name}"));
                let nl = NativeList::parse(n.class_data()).unwrap();
                assert_eq!(nl.write(), n.class_data());
                let summary = n.inspect().expect("NativeList summary");
                assert!(!summary.variables.is_empty(), "{file} {name} should expose linked variable");
                match summary.detail {
                    WidgetDetail::NativeList { num_states, color_resource_id, text_resource_id, style_name, .. } => {
                        assert_eq!(num_states, states);
                        assert_eq!(color_resource_id, color_res);
                        assert_eq!(text_resource_id, text_res);
                        assert_eq!(style_name, "DD00001");
                    }
                    other => panic!("unexpected detail: {other:?}"),
                }
                assert!(n.strings().iter().any(|s| s == &format!("states={states}")));
            }
        }
    }

    #[test]
    fn inspects_real_corpus_trendgraph() {
        let Some(clip) = corpus_clip("PK_Trace.bin") else { return };
        let mut nodes = Vec::new();
        walk_nodes(&clip.objects, &mut nodes);
        let n = nodes.iter().find(|n| n.kind() == "TrendGraph").expect("PK_Trace TrendGraph01");
        let tg = TrendGraph::parse(n.class_data()).unwrap();
        assert_eq!(tg.write(), n.class_data());
        let summary = n.inspect().expect("TrendGraph summary");
        assert_eq!(summary.variables, vec!["iActTemperatureHMI", "wSetPointTempHMI", "wPIDAnalogOpPerHMI"]);
        match summary.detail {
            WidgetDetail::TrendGraph { num_samples, scroll, value_range, display_range, active_channels, channels, .. } => {
                assert_eq!(num_samples, 480);
                assert_eq!(scroll, 10);
                assert_eq!(value_range, (0.0, 180.0));
                assert_eq!(display_range, (0.0, 180.0));
                assert_eq!(active_channels, 3);
                assert_eq!(channels.len(), 3);
                assert_eq!(channels[0].index, 1);
                assert_eq!(channels[0].variable.as_deref(), Some("iActTemperatureHMI"));
                assert_eq!(channels[0].line_color, 0x00FF_6666);
            }
            other => panic!("unexpected detail: {other:?}"),
        }
        assert!(n.strings().iter().any(|s| s == "channels=3/8"));
    }

    #[test]
    fn inspects_real_corpus_polyline_and_polygon() {
        let Some(clip) = corpus_clip("TC_smart.bin") else { return };
        let mut nodes = Vec::new();
        walk_nodes(&clip.objects, &mut nodes);
        let pl = nodes.iter().find(|n| n.kind() == "Polyline").expect("TC_smart Polyline");
        let pl_s = pl.inspect().expect("Polyline summary");
        match pl_s.detail {
            WidgetDetail::Polyline { points, line_color, line_width, .. } => {
                assert_eq!(points.len(), 3);
                assert_eq!(line_color, 0x00FF_FFFF);
                assert_eq!(line_width, 1.0);
            }
            other => panic!("unexpected detail: {other:?}"),
        }
        let pg = nodes.iter().find(|n| n.kind() == "Polygon").expect("TC_smart Polygon");
        let pg_s = pg.inspect().expect("Polygon summary");
        match pg_s.detail {
            WidgetDetail::Polygon { points, pattern, .. } => {
                assert_eq!(points.len(), 4);
                assert_eq!(pattern, 1);
            }
            other => panic!("unexpected detail: {other:?}"),
        }
    }

    #[test]
    fn inspects_real_corpus_analogicalarm_widgets() {
        use std::io::Read;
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
        let panel = crate::objects::PanelObjects::parse(&go).unwrap();

        // BarGraph01
        let (_, bg_node) = panel.objects.iter().find(|(_, n)| n.kind() == "BarGraph").expect("BarGraph01");
        let bg_s = bg_node.inspect().expect("BarGraph summary");
        match bg_s.detail {
            WidgetDetail::BarGraph { style_name, min, max, direction, major_divisions, bar_width_pct, bar_color, .. } => {
                assert_eq!(style_name, "BarGraph_0001");
                assert_eq!(min, "0");
                assert_eq!(max, "100");
                assert_eq!(direction, "Up");
                assert_eq!(major_divisions, 10);
                assert_eq!(bar_width_pct, 50);
                assert_eq!(bar_color, Some(0x00FF_0000));
            }
            other => panic!("unexpected detail: {other:?}"),
        }
        let bg_strs = bg_node.strings();
        assert!(bg_strs.iter().any(|s| s == "range=0..100"));
        assert!(bg_strs.iter().any(|s| s == "dir=Up"));

        // Meter01
        let (_, m_node) = panel.objects.iter().find(|(_, n)| n.kind() == "Meter").expect("Meter01");
        let m_s = m_node.inspect().expect("Meter summary");
        match m_s.detail {
            WidgetDetail::Meter { style_name, min, max, start_angle, end_angle, major_divisions, minor_divisions, needle_color, .. } => {
                assert_eq!(style_name, "Meter_0002");
                assert_eq!(min, "0");
                assert_eq!(max, "100");
                assert_eq!(start_angle, 225);
                assert_eq!(end_angle, 315);
                assert_eq!(major_divisions, 10);
                assert_eq!(minor_divisions, 2);
                assert_eq!(needle_color, Some(0x00FF_0000));
            }
            other => panic!("unexpected detail: {other:?}"),
        }
        let m_strs = m_node.strings();
        assert!(m_strs.iter().any(|s| s == "angles=225..315deg"));

        // Arc01
        let (_, a_node) = panel.objects.iter().find(|(_, n)| n.kind() == "Arc").expect("Arc01");
        let a_s = a_node.inspect().expect("Arc summary");
        match a_s.detail {
            WidgetDetail::Arc { line_color, line_width, start_angle_deg, end_angle_deg, .. } => {
                assert_eq!(line_color, 0x00FF_FFFF);
                assert_eq!(line_width, 1.0);
                assert!((start_angle_deg - 62.978).abs() < 0.01);
                assert!((end_angle_deg - 258.297).abs() < 0.01);
            }
            other => panic!("unexpected detail: {other:?}"),
        }
        assert!(a_node.strings().iter().any(|s| s.starts_with("angles=63.0..258.3deg")));

        // Variable binding + Node::replace roundtrip on BarGraph
        let mut bg_copy = bg_node.clone();
        let mut bg = BarGraph::parse(bg_copy.class_data()).unwrap();
        bg.variable = super::super::expr::Expr::int_value("OldTag");
        bg_copy.set_class_data(&bg.write()).unwrap();
        assert_eq!(bg_copy.inspect().unwrap().variables, vec!["OldTag"]);
        assert!(bg_copy.replace("OldTag", "NewTag").unwrap() >= 1);
        assert_eq!(bg_copy.inspect().unwrap().variables, vec!["NewTag"]);
    }

    #[test]
    fn inspects_switch_display_and_alarm_summary_interlocks_and_groups() {
        use std::collections::BTreeMap;

        use crate::objects::{guid_bytes, EMPTY_EXTENSION};
        use crate::widgets::alarm_summary::GUID_ALARM_SUMMARY;
        use crate::widgets::build::GUID_SWITCH;
        use crate::widgets::display::{self, DisplaySpec};
        use crate::widgets::expr::set_data_display_properties;
        use crate::widgets::hmi::{ColorBlock, LanguageFont, StateColors};
        use crate::widgets::switch::{set_switch_properties, ButtonSpec};

        // Switch with composite interlock.
        let sw = Switch::button(&ButtonSpec {
            label: Some("Abrir"),
            font: None,
            on_touch: vec![],
            on_release: vec![],
            while_pressed: vec![],
            lamp: None,
            interlock: None,
            visibility: None,
            colors: ColorBlock::own(StateColors::standard(0x00FF00), StateColors::standard(0xC0C0C0)),
            style: "Square03",
            buzzer: true,
        });
        let mut sw_node = Node::new_leaf(guid_bytes(GUID_SWITCH).unwrap(), "Btn01", [0, 0, 60, 24], &EMPTY_EXTENSION, &sw.to_bytes()).unwrap();
        let props: BTreeMap<String, String> = [("interlock".into(), "HMI_Local_SET == 3".into())].into();
        set_switch_properties(&mut sw_node, &props).unwrap();
        let sw_info = sw_node.inspect().expect("Switch summary");
        assert!(sw_info.variables.contains(&"HMI_Local_SET".to_owned()));
        match sw_info.detail {
            WidgetDetail::Switch { interlock, buzzer, .. } => {
                assert_eq!(interlock.as_deref(), Some("HMI_Local_SET == 3"));
                assert!(buzzer);
            }
            other => panic!("unexpected detail: {other:?}"),
        }
        assert!(sw_node.strings().iter().any(|s| s == "interlock=HMI_Local_SET == 3"));

        // DataDisplay with composite interlock.
        let mut spec = DisplaySpec::new("LAB3_Val");
        spec.input = true;
        let dd = DataDisplay::numeric(&spec, false, 4, 0);
        let dd_guid = guid_bytes(&crate::objects::guid_str(&display::DD_CLSID)).unwrap();
        let mut dd_node = Node::new_leaf(dd_guid, "Disp01", [0, 0, 80, 24], &EMPTY_EXTENSION, &dd.to_bytes()).unwrap();
        set_data_display_properties(&mut dd_node, &props).unwrap();
        let dd_info = dd_node.inspect().expect("DataDisplay summary");
        assert!(dd_info.variables.contains(&"HMI_Local_SET".to_owned()));
        match dd_info.detail {
            WidgetDetail::DataDisplay { variable, input_enabled, interlock, .. } => {
                assert_eq!(variable.as_deref(), Some("LAB3_Val"));
                assert!(input_enabled);
                assert_eq!(interlock.as_deref(), Some("HMI_Local_SET == 3"));
            }
            other => panic!("unexpected detail: {other:?}"),
        }
        assert!(dd_node.strings().iter().any(|s| s == "interlock=HMI_Local_SET == 3"));
        assert!(dd_node.strings().iter().any(|s| s == "numeric=Integer/Dec whole=4 decimals=0"));

        // Update numeric format and verify summary_strings surfaces the new format + non-default flags.
        let fmt_props: BTreeMap<String, String> = [
            ("data_type".into(), "float".into()),
            ("format".into(), "fixed".into()),
            ("whole_digits".into(), "1".into()),
            ("decimal_digits".into(), "2".into()),
            ("digit_grouping".into(), "true".into()),
        ]
        .into();
        set_data_display_properties(&mut dd_node, &fmt_props).unwrap();
        match dd_node.inspect().unwrap().detail {
            WidgetDetail::DataDisplay {
                display_kind,
                numeric_type,
                format,
                whole_digits,
                decimal_digits,
                digit_grouping,
                ..
            } => {
                assert_eq!(display_kind, "Numeric");
                assert_eq!(numeric_type, Some("Float"));
                assert_eq!(format, Some("Fixed"));
                assert_eq!(whole_digits, Some(1));
                assert_eq!(decimal_digits, Some(2));
                assert_eq!(digit_grouping, Some(true));
            }
            other => panic!("unexpected detail: {other:?}"),
        }
        assert!(
            dd_node
                .strings()
                .iter()
                .any(|s| s == "numeric=Float/Fixed whole=1 decimals=2 digit_grouping=true")
        );

        // StringDisplay surfaces length=N.
        let sdd = DataDisplay::string(&DisplaySpec::new("LAB5_Msg"), 24);
        let sdd_node = Node::new_leaf(dd_guid, "Str01", [0, 0, 120, 24], &EMPTY_EXTENSION, &sdd.to_bytes()).unwrap();
        assert!(sdd_node.strings().iter().any(|s| s == "length=24"));

        // AlarmSummary with alarm group.
        let al = AlarmSummary::default_alarm_summary("Alarmas_LAB5", LanguageFont::modern_8x13());
        let al_node = Node::new_leaf(guid_bytes(GUID_ALARM_SUMMARY).unwrap(), "Al01", [0, 0, 400, 200], &EMPTY_EXTENSION, &al.write()).unwrap();
        let al_info = al_node.inspect().expect("AlarmSummary summary");
        match al_info.detail {
            WidgetDetail::AlarmSummary { alarm_group, alarm_list, visible_columns, .. } => {
                assert_eq!(alarm_group, "Alarmas_LAB5");
                assert_eq!(alarm_list, "Active");
                assert_eq!(visible_columns, 4);
            }
            other => panic!("unexpected detail: {other:?}"),
        }
        assert!(al_node.strings().iter().any(|s| s == "alarm_group=Alarmas_LAB5"));
        assert!(al_node.strings().iter().any(|s| s == "column_widths=200,100,80,55"));
    }
}
