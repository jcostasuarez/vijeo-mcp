//! Inspección estructurada de widgets (`Polyline`, `Polygon`, `Image`, `NativeList`, `TrendGraph`,
//! `BarGraph`, `Meter`, `Arc`).
//!
//! Expone resúmenes tipados (`WidgetSummary` / `WidgetDetail`) y metadatos legibles para
//! `Node::inspect` y `Node::strings` (`vdz_panel_objects`).

use crate::objects::Node;

use super::anim;
use super::arc::Arc;
use super::bargraph::BarGraph;
use super::image::Image;
use super::meter::Meter;
use super::nativelist::NativeList;
use super::shapes::{Polygon, Polyline};
use super::trend::TrendGraph;

/// Resumen de un canal activo de `TrendGraph`.
#[derive(Debug, Clone, PartialEq)]
pub struct TrendChannelInfo {
    /// Índice 1-based del canal (1..=8).
    pub index: usize,
    pub variable: Option<String>,
    pub line_color: u32,
    pub line_width: f64,
}

/// Detalles específicos por tipo de widget soportado por [`inspect_node`].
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
}

/// Resumen estructurado de un objeto de pantalla decodificado desde binario.
#[derive(Debug, Clone, PartialEq)]
pub struct WidgetSummary {
    pub kind: String,
    pub detail: WidgetDetail,
    /// Variables referenciadas por el widget (en sus propios datos y en sus animaciones).
    pub variables: Vec<String>,
    /// Número de animaciones presentes en la extensión de cabecera.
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

/// Inspecciona un [`Node`] hoja si pertenece a una de las clases con inspector estructurado
/// (`Polyline`, `Polygon`, `Image`, `NativeList`, `TrendGraph`).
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
            WidgetDetail::NativeList {
                style_name: nl.part.style_name,
                variable: var,
                num_states: nl.num_states,
                color_resource_id: nl.color_resource_id,
                text_resource_id: nl.text_resource_id,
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
        _ => return None,
    };

    Some(WidgetSummary { kind, detail, variables, animations })
}

/// Cadenas de resumen compacto para enriquecer `Node::strings()` (`vdz_panel_objects`).
pub fn summary_strings(node: &Node) -> Vec<String> {
    let Some(info) = inspect_node(node) else {
        return Vec::new();
    };
    match info.detail {
        WidgetDetail::Polyline { points, line_color, line_width, .. } => {
            vec![format!("points={}", points.len()), format!("line={line_color:06X} {line_width}px")]
        }
        WidgetDetail::Polygon { points, fore_color, line_color, line_width, .. } => {
            vec![
                format!("points={}", points.len()),
                format!("fill={fore_color:06X}"),
                format!("line={line_color:06X} {line_width}px"),
            ]
        }
        WidgetDetail::Image { format, byte_len, display_mode, transparency, transparent_color, .. } => {
            let mut out = vec![format!("format={format} ({byte_len} B)"), format!("mode={display_mode}")];
            if transparency {
                out.push(format!("transparent={transparent_color:06X}"));
            }
            out
        }
        WidgetDetail::NativeList { num_states, .. } => {
            vec![format!("states={num_states}")]
        }
        WidgetDetail::TrendGraph { num_samples, value_range, active_channels, .. } => {
            vec![
                format!("samples={num_samples}"),
                format!("range={}..{}", value_range.0, value_range.1),
                format!("channels={active_channels}/{}", super::trend::CHANNEL_COUNT),
            ]
        }
        WidgetDetail::BarGraph { min, max, direction, major_divisions, bar_color, .. } => {
            let mut out = vec![
                format!("range={min}..{max}"),
                format!("dir={direction}"),
                format!("div={major_divisions}"),
            ];
            if let Some(c) = bar_color {
                out.push(format!("bar={c:06X}"));
            }
            out
        }
        WidgetDetail::Meter { min, max, start_angle, end_angle, major_divisions, needle_color, .. } => {
            let mut out = vec![
                format!("range={min}..{max}"),
                format!("angles={start_angle}..{end_angle}deg"),
                format!("div={major_divisions}"),
            ];
            if let Some(c) = needle_color {
                out.push(format!("needle={c:06X}"));
            }
            out
        }
        WidgetDetail::Arc { line_color, line_width, start_angle_deg, end_angle_deg, .. } => {
            vec![
                format!("angles={start_angle_deg:.1}..{end_angle_deg:.1}deg"),
                format!("line={line_color:06X} {line_width}px"),
            ]
        }
    }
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
                assert_eq!(bar_width_pct, 70);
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
                assert_eq!(minor_divisions, 30);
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
}
