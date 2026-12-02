//! Offline SVG 1.1 panel renderer for Vijeo-Designer 6.3 (`.vdz` / `.SwxCF`).
//!
//! Renders panels directly from binary `GraphicalObject` streams without launching Vijeo-Designer,
//! resolving localized texts via `LangManagerData`, extracting widget colors/geometry/variables,
//! and detecting layout issues (out-of-bounds objects and significant overlaps between interactive
//! controls).

use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::Cursor;
use std::path::Path;

use cfb::CompoundFile;
use serde::{Deserialize, Serialize};
use vijeo_core::{VijeoError, VijeoResult};

use crate::catalog::Catalog;
use crate::langdb::LangTable;
use crate::objects::{Node, PanelObjects};
use crate::screens;
use crate::swx;
use crate::widgets::display::{self, DataDisplay};
use crate::widgets::hmi::{self, ColorBlock, LabelStorage};
use crate::widgets::inspect::{TrendChannelInfo, WidgetDetail};
use crate::widgets::lamp::{self, rm, Lamp};
use crate::widgets::shapes::{self, Arrows, Ellipse, Line, Polygon, Polyline, RecShape, Rectangle, Text};
use crate::widgets::smartobj;
use crate::widgets::switch::Switch;

fn default_true() -> bool {
    true
}

/// Options controlling offline SVG panel rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderOptions {
    /// Override canvas width in pixels (defaults to target resolution or inferred bounds).
    #[serde(default)]
    pub width: Option<u32>,
    /// Override canvas height in pixels (defaults to target resolution or inferred bounds).
    #[serde(default)]
    pub height: Option<u32>,
    /// Render text labels inside widgets and shapes.
    #[serde(default = "default_true")]
    pub show_labels: bool,
    /// Render bound variable names/badges on interactive widgets.
    #[serde(default = "default_true")]
    pub show_variables: bool,
    /// Overlay a subtle 20px / 100px alignment grid on the canvas.
    #[serde(default)]
    pub show_grid: bool,
    /// Detect out-of-bounds objects and overlapping interactive controls, populating
    /// `layout_issues` and drawing dashed red borders in the SVG.
    #[serde(default = "default_true")]
    pub highlight_issues: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            width: None,
            height: None,
            show_labels: true,
            show_variables: true,
            show_grid: false,
            highlight_issues: true,
        }
    }
}

/// A layout issue detected while rendering a panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutIssue {
    /// `"out_of_bounds"` or `"overlap"`.
    pub kind: String,
    /// Object path (`"Group/Name"` or `"Name"`).
    pub object: String,
    /// Human-readable description of the issue.
    pub detail: String,
}

/// Result of rendering a Vijeo-Designer panel to SVG 1.1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedPanel {
    pub target: String,
    pub group: String,
    pub panel: String,
    pub width: u32,
    pub height: u32,
    pub object_count: usize,
    pub svg: String,
    pub layout_issues: Vec<LayoutIssue>,
}

/// Renders a panel from an open `.SwxCF` compound file into a self-contained SVG 1.1 document.
pub fn render_panel_svg(
    cfb: &mut CompoundFile<Cursor<Vec<u8>>>,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    catalog: Option<&Catalog>,
    opts: &RenderOptions,
) -> Result<RenderedPanel, String> {
    let targets = swx::read_targets(cfb, None);
    let target_cfg = targets
        .get(target_index)
        .ok_or_else(|| format!("target #{target_index} does not exist (found {})", targets.len()))?;
    let target_name = target_cfg.name.clone();

    let all_screens = screens::list_screens(cfb, target_index, false);
    let screen = screens::find_screen(&all_screens, group, panel)?.clone();

    let lang = crate::langdb::load(cfb, target_index).and_then(|(_, r)| r.ok());
    let go_path = format!("{}/GraphicalObject", screen.dir);
    let nodes: Vec<Node> = match swx::stream(cfb, &go_path) {
        Some(bytes) if !bytes.is_empty() => PanelObjects::parse_fast(&bytes)?
            .objects
            .into_iter()
            .map(|(_, n)| n)
            .collect(),
        _ => Vec::new(),
    };

    let popup_size = screen.window_width.zip(screen.window_height);
    let (width, height) = resolve_canvas_size(
        opts,
        popup_size,
        target_cfg.resolution.as_deref(),
        target_cfg.model.as_deref(),
        catalog,
        &nodes,
    );

    let (svg, object_count, layout_issues) = render_nodes_to_svg(
        &nodes,
        lang.as_ref(),
        width,
        height,
        &screen.path(),
        opts,
    );

    Ok(RenderedPanel {
        target: target_name,
        group: screen.group.to_owned(),
        panel: screen.path(),
        width,
        height,
        object_count,
        svg,
        layout_issues,
    })
}

/// Opens a `.vdz` archive and renders the requested panel to SVG 1.1.
pub fn render_vdz_panel_svg(
    vdz: &Path,
    target: Option<&str>,
    group: Option<&str>,
    panel: &str,
    catalog: Option<&Catalog>,
    opts: &RenderOptions,
) -> VijeoResult<RenderedPanel> {
    let mut cfb = swx::open_vdz(vdz)?;
    let targets = swx::read_targets(&mut cfb, None);
    let target_index = match target {
        Some(want) => {
            let w = want.trim();
            targets
                .iter()
                .position(|t| t.name.eq_ignore_ascii_case(w) || t.storage.eq_ignore_ascii_case(w))
                .ok_or_else(|| VijeoError::TargetNotFound(want.to_owned()))?
        }
        None if targets.len() == 1 => 0,
        None if targets.is_empty() => {
            return Err(VijeoError::invalid("target", "project has no targets"));
        }
        None => {
            let names: Vec<&str> = targets.iter().map(|t| t.name.as_str()).collect();
            return Err(VijeoError::invalid(
                "target",
                format!("project has {} targets ({}): specify which one", targets.len(), names.join(", ")),
            ));
        }
    };
    render_panel_svg(&mut cfb, target_index, group, panel, catalog, opts)
        .map_err(|e| VijeoError::invalid("panel", e))
}

// -------------------------------------------------------------------------------------------------
// Canvas size resolution
// -------------------------------------------------------------------------------------------------

fn parse_resolution(s: &str) -> Option<(u32, u32)> {
    let clean = s.trim();
    let (w, h) = clean.split_once('x').or_else(|| clean.split_once('X'))?;
    let w: u32 = w.trim().parse().ok()?;
    let h: u32 = h.trim().parse().ok()?;
    if (64..=8192).contains(&w) && (64..=8192).contains(&h) {
        Some((w, h))
    } else {
        None
    }
}

fn catalog_resolution(catalog: &Catalog, model: &str) -> Option<(u32, u32)> {
    let m = catalog
        .models
        .iter()
        .find(|m| m.internal_name.eq_ignore_ascii_case(model.trim()))?;
    Some((m.screen_width?, m.screen_height?))
}

fn max_object_bounds(nodes: &[Node]) -> Option<(u32, u32)> {
    fn walk(n: &Node, max_x: &mut i32, max_y: &mut i32, any: &mut bool) {
        let r = n.rect();
        *max_x = (*max_x).max(r[2] + 1);
        *max_y = (*max_y).max(r[3] + 1);
        *any = true;
        for (_, c) in n.children() {
            walk(c, max_x, max_y, any);
        }
    }
    let (mut mx, mut my, mut any) = (0i32, 0i32, false);
    for n in nodes {
        walk(n, &mut mx, &mut my, &mut any);
    }
    if !any || mx <= 0 || my <= 0 {
        return None;
    }
    // Snap upward to common HMI resolutions if close, otherwise use bounds.
    const STANDARD: &[(u32, u32)] = &[
        (320, 240),
        (480, 272),
        (640, 480),
        (800, 480),
        (800, 600),
        (1024, 768),
        (1280, 800),
    ];
    let (ux, uy) = (mx as u32, my as u32);
    for &(sw, sh) in STANDARD {
        if ux <= sw && uy <= sh {
            return Some((sw, sh));
        }
    }
    Some((ux, uy))
}

fn resolve_canvas_size(
    opts: &RenderOptions,
    popup_size: Option<(u32, u32)>,
    target_resolution: Option<&str>,
    target_model: Option<&str>,
    catalog: Option<&Catalog>,
    nodes: &[Node],
) -> (u32, u32) {
    let inferred = popup_size
        .or_else(|| target_resolution.and_then(parse_resolution))
        .or_else(|| catalog.zip(target_model).and_then(|(c, m)| catalog_resolution(c, m)))
        .or_else(|| max_object_bounds(nodes))
        .unwrap_or((800, 480));
    let w = opts.width.unwrap_or(inferred.0).max(1);
    let h = opts.height.unwrap_or(inferred.1).max(1);
    (w, h)
}

// -------------------------------------------------------------------------------------------------
// Color, XML & formatting helpers
// -------------------------------------------------------------------------------------------------

/// Converts Windows COLORREF (`0x00BBGGRR`) to `#RRGGBB`.
fn color_hex(c: u32) -> String {
    let r = c & 0xFF;
    let g = (c >> 8) & 0xFF;
    let b = (c >> 16) & 0xFF;
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn is_transparent(c: u32, trans_flag: u32) -> bool {
    trans_flag != 0 || (c & shapes::TRANSPARENT_BIT) != 0
}

fn contrast_text(bg: u32) -> &'static str {
    let r = (bg & 0xFF) as f64;
    let g = ((bg >> 8) & 0xFF) as f64;
    let b = ((bg >> 16) & 0xFF) as f64;
    let luma = 0.299 * r + 0.587 * g + 0.114 * b;
    if luma > 140.0 { "#1A202C" } else { "#FFFFFF" }
}

fn stroke_dash_attr(style: u32) -> &'static str {
    match style {
        1 => r#" stroke-dasharray="6,3""#,
        2 => r#" stroke-dasharray="2,2""#,
        3 => r#" stroke-dasharray="6,2,2,2""#,
        4 => r#" stroke-dasharray="6,2,2,2,2,2""#,
        _ => "",
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_owned();
    }
    let take = max_chars.saturating_sub(1);
    let mut out: String = s.chars().take(take).collect();
    out.push('…');
    out
}

fn clean_var(v: &str) -> String {
    v.strip_prefix("TagDB.").unwrap_or(v).trim().to_owned()
}

fn extract_node_vars(node: &Node) -> Vec<String> {
    let mut vars = Vec::new();
    let mut push = |v: String| {
        let v = clean_var(&v);
        if !v.is_empty() && !vars.iter().any(|x| x == &v) {
            vars.push(v);
        }
    };
    if let Some(summary) = node.inspect() {
        for v in summary.variables {
            push(v);
        }
    }
    if node.kind() == "SmartObject" || smartobj::item_id(node).is_some() {
        if let Node::Group { tail, .. } = node {
            if let Some(ver_bytes) = node.class_data().get(..4) {
                let ver = u32::from_le_bytes(ver_bytes.try_into().unwrap());
                if let Ok(t) = smartobj::Tail::parse(ver, tail) {
                    for p in &t.props {
                        if let Some(v) = p.variable() {
                            push(v);
                        }
                    }
                }
            }
        }
    }
    for s in node.strings() {
        if let Some(v) = s.strip_prefix("TagDB.") {
            push(v.to_owned());
        }
    }
    vars
}

fn first_label_text(labels: &LabelStorage, lang: Option<&LangTable>) -> Option<String> {
    for l in &labels.labels {
        if let Some(list) = &l.texts {
            for item in &list.items {
                if !item.text.trim().is_empty() {
                    return Some(item.text.clone());
                }
            }
        } else if l.string_id != u32::MAX {
            if let Some(t) = lang.and_then(|lt| lt.text(l.string_id)) {
                if !t.trim().is_empty() {
                    return Some(t.to_owned());
                }
            }
        }
    }
    None
}

fn color_block_pick(colors: &ColorBlock, preferred_rows: &[u32]) -> (Option<u32>, Option<u32>, Option<u32>) {
    let Some(lib) = &colors.library else {
        return (None, None, None);
    };
    let row = preferred_rows
        .iter()
        .find_map(|&id| lib.row(id))
        .or_else(|| lib.states.first())
        .or_else(|| lib.rows.first());
    let Some(r) = row else {
        return (None, None, None);
    };
    (
        r.color(rm::COL_FORE),
        r.color(rm::COL_FRAME),
        r.color(rm::COL_TEXT),
    )
}

// -------------------------------------------------------------------------------------------------
// Layout issue detection
// -------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct TrackedObject {
    path: String,
    kind: String,
    rect: [i32; 4], // inclusive [left, top, right, bottom]
    interactive: bool,
    inside_smart: bool,
}

fn is_interactive_kind(kind: &str) -> bool {
    matches!(
        kind,
        "Switch" | "Lamp" | "DataDisplay" | "BarGraph" | "Meter" | "TrendGraph" | "NativeList" | "SmartObject"
    )
}

fn detect_layout_issues(
    tracked: &[TrackedObject],
    width: u32,
    height: u32,
) -> (Vec<LayoutIssue>, HashSet<String>) {
    let mut issues = Vec::new();
    let mut flagged = HashSet::new();
    let (w, h) = (width as i32, height as i32);

    // 1. Out-of-bounds check
    for obj in tracked {
        let [l, t, r, b] = obj.rect;
        if l < 0 || t < 0 || r >= w || b >= h {
            flagged.insert(obj.path.clone());
            issues.push(LayoutIssue {
                kind: "out_of_bounds".into(),
                object: obj.path.clone(),
                detail: format!("rect [{l}, {t}, {r}, {b}] extends outside panel {width}x{height}"),
            });
        }
    }

    // 2. Significant overlap check among interactive controls (skipping internal SmartObject children)
    const MAX_OVERLAP_ISSUES: usize = 100;
    let mut overlap_count = 0usize;
    let interactive: Vec<&TrackedObject> = tracked
        .iter()
        .filter(|o| o.interactive && !o.inside_smart)
        .collect();

    for i in 0..interactive.len() {
        if overlap_count >= MAX_OVERLAP_ISSUES {
            break;
        }
        let a = interactive[i];
        let area_a = ((a.rect[2] - a.rect[0] + 1).max(1) as i64) * ((a.rect[3] - a.rect[1] + 1).max(1) as i64);
        for b in &interactive[i + 1..] {
            if overlap_count >= MAX_OVERLAP_ISSUES {
                break;
            }
            // Skip ancestor-descendant pairs
            if a.path.starts_with(&format!("{}/", b.path)) || b.path.starts_with(&format!("{}/", a.path)) {
                continue;
            }
            let ix0 = a.rect[0].max(b.rect[0]);
            let iy0 = a.rect[1].max(b.rect[1]);
            let ix1 = a.rect[2].min(b.rect[2]);
            let iy1 = a.rect[3].min(b.rect[3]);
            if ix1 < ix0 || iy1 < iy0 {
                continue;
            }
            let iw = ix1 - ix0 + 1;
            let ih = iy1 - iy0 + 1;
            if iw < 4 || ih < 4 {
                continue;
            }
            let inter_area = (iw as i64) * (ih as i64);
            let area_b = ((b.rect[2] - b.rect[0] + 1).max(1) as i64) * ((b.rect[3] - b.rect[1] + 1).max(1) as i64);
            let min_area = area_a.min(area_b).max(1);
            let pct = (inter_area * 100) / min_area;
            if pct >= 20 {
                flagged.insert(a.path.clone());
                flagged.insert(b.path.clone());
                issues.push(LayoutIssue {
                    kind: "overlap".into(),
                    object: a.path.clone(),
                    detail: format!(
                        "{} overlaps with {} '{}' ({pct}% overlap, {iw}x{ih}px)",
                        a.kind, b.kind, b.path
                    ),
                });
                overlap_count += 1;
            }
        }
    }

    (issues, flagged)
}

// -------------------------------------------------------------------------------------------------
// SVG renderer core
// -------------------------------------------------------------------------------------------------

struct RenderCtx<'a> {
    svg: String,
    lang: Option<&'a LangTable>,
    opts: &'a RenderOptions,
    object_count: usize,
    tracked: Vec<TrackedObject>,
}

fn render_nodes_to_svg(
    nodes: &[Node],
    lang: Option<&LangTable>,
    width: u32,
    height: u32,
    panel_title: &str,
    opts: &RenderOptions,
) -> (String, usize, Vec<LayoutIssue>) {
    let mut ctx = RenderCtx {
        svg: String::with_capacity(8192 + nodes.len() * 256),
        lang,
        opts,
        object_count: 0,
        tracked: Vec::with_capacity(nodes.len() * 2),
    };

    let _ = writeln!(
        ctx.svg,
        r#"<?xml version="1.0" encoding="UTF-8"?>"#
    );
    let _ = writeln!(
        ctx.svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" version="1.1" width="{width}" height="{height}" viewBox="0 0 {width} {height}">"#
    );
    let _ = writeln!(ctx.svg, "  <title>{}</title>", xml_escape(panel_title));

    // Defs (grid pattern + reusable styles)
    ctx.svg.push_str("  <defs>\n");
    if opts.show_grid {
        ctx.svg.push_str(
            r##"    <pattern id="minor-grid" width="20" height="20" patternUnits="userSpaceOnUse">
      <path d="M 20 0 L 0 0 0 20" fill="none" stroke="#CBD5E0" stroke-width="0.5" stroke-opacity="0.45"/>
    </pattern>
    <pattern id="major-grid" width="100" height="100" patternUnits="userSpaceOnUse">
      <rect width="100" height="100" fill="url(#minor-grid)"/>
      <path d="M 100 0 L 0 0 0 100" fill="none" stroke="#94A3B8" stroke-width="0.8" stroke-opacity="0.55"/>
    </pattern>
"##,
        );
    }
    ctx.svg.push_str(
        r#"    <style type="text/css">
      text { font-family: "Segoe UI", Arial, Helvetica, sans-serif; user-select: none; }
      .var-tag { font-family: Consolas, "Courier New", monospace; font-size: 9px; }
    </style>
  </defs>
"#,
    );

    // Panel background
    let _ = writeln!(
        ctx.svg,
        r##"  <rect id="panel-bg" x="0" y="0" width="{width}" height="{height}" fill="#D8DCE0" stroke="#64748B" stroke-width="1"/>"##
    );
    if opts.show_grid {
        let _ = writeln!(
            ctx.svg,
            r#"  <rect id="panel-grid" x="0" y="0" width="{width}" height="{height}" fill="url(#major-grid)"/>"#
        );
    }

    // Objects layer
    ctx.svg.push_str("  <g id=\"panel-objects\">\n");
    for node in nodes {
        ctx.render_node(node, "", false);
    }
    ctx.svg.push_str("  </g>\n");

    // Layout issues overlay
    let layout_issues = if opts.highlight_issues {
        let (issues, flagged) = detect_layout_issues(&ctx.tracked, width, height);
        if !issues.is_empty() {
            ctx.svg.push_str("  <g id=\"layout-issues\">\n");
            for obj in &ctx.tracked {
                if !flagged.contains(&obj.path) {
                    continue;
                }
                let [l, t, r, b] = obj.rect;
                let w = (r - l + 1).max(1);
                let h = (b - t + 1).max(1);
                let details: Vec<&str> = issues
                    .iter()
                    .filter(|iss| iss.object == obj.path)
                    .map(|iss| iss.detail.as_str())
                    .collect();
                let tip = if details.is_empty() {
                    format!("Layout issue: {}", obj.path)
                } else {
                    format!("{}: {}", obj.path, details.join("; "))
                };
                let _ = writeln!(
                    ctx.svg,
                    r##"    <rect x="{l}" y="{t}" width="{w}" height="{h}" fill="#E53E3E" fill-opacity="0.12" stroke="#E53E3E" stroke-width="2" stroke-dasharray="5,3"><title>{}</title></rect>"##,
                    xml_escape(&tip)
                );
            }
            ctx.svg.push_str("  </g>\n");
        }
        issues
    } else {
        Vec::new()
    };

    ctx.svg.push_str("</svg>\n");
    (ctx.svg, ctx.object_count, layout_issues)
}

impl<'a> RenderCtx<'a> {
    fn render_node(&mut self, node: &Node, prefix: &str, inside_smart: bool) {
        self.object_count += 1;
        let name = node.name();
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let rect = node.rect();
        let [l, t, r, b] = rect;
        let w = (r - l + 1).max(1);
        let h = (b - t + 1).max(1);
        let kind = node.kind();
        let is_smart = kind == "SmartObject" || smartobj::item_id(node).is_some();
        let effective_kind = if is_smart { "SmartObject" } else { kind.as_str() };
        let vars = extract_node_vars(node);

        // Track leaf objects and SmartObjects for layout analysis (skip plain Group wrappers for overlap).
        if !node.is_group() || is_smart {
            self.tracked.push(TrackedObject {
                path: path.clone(),
                kind: effective_kind.to_owned(),
                rect,
                interactive: is_interactive_kind(effective_kind),
                inside_smart,
            });
        }

        let tooltip = if vars.is_empty() {
            format!("{path} ({effective_kind}) [{l},{t} {w}x{h}]")
        } else {
            format!("{path} ({effective_kind}) [{l},{t} {w}x{h}] vars: {}", vars.join(", "))
        };

        let _ = writeln!(
            self.svg,
            r#"    <g data-path="{}" data-kind="{}">"#,
            xml_escape(&path),
            xml_escape(effective_kind)
        );
        let _ = writeln!(self.svg, "      <title>{}</title>", xml_escape(&tooltip));

        match effective_kind {
            "Group" => {
                for (_, child) in node.children() {
                    self.render_node(child, &path, inside_smart);
                }
            }
            "SmartObject" => {
                if node.children().is_empty() {
                    self.draw_placeholder([l, t, w, h], "SmartObject", &name, &vars, "#0BC5EA");
                } else {
                    for (_, child) in node.children() {
                        self.render_node(child, &path, true);
                    }
                    let _ = writeln!(
                        self.svg,
                        r##"      <rect x="{l}" y="{t}" width="{w}" height="{h}" fill="none" stroke="#0891B2" stroke-width="1" stroke-dasharray="4,2" stroke-opacity="0.75"/>"##
                    );
                    if self.opts.show_variables && !vars.is_empty() && h >= 18 {
                        let badge = truncate_str(&vars[0], ((w / 6).max(4)) as usize);
                        let _ = writeln!(
                            self.svg,
                            r##"      <text x="{}" y="{}" class="var-tag" fill="#0E7490">{}</text>"##,
                            l + 3,
                            t + 10,
                            xml_escape(&badge)
                        );
                    }
                }
            }
            "Rectangle" => self.draw_rectangle(node, l, t, w, h),
            "Circle" => self.draw_ellipse(node, l, t, w, h),
            "Line" => self.draw_line(node, l, t, r, b),
            "Polyline" => self.draw_polyline(node, l, t, r, b),
            "Polygon" => self.draw_polygon(node, l, t, w, h),
            "Arc" => self.draw_arc(node, l, t, w, h),
            "Text" => self.draw_text(node, l, t, w, h),
            "Switch" => self.draw_switch(node, l, t, w, h, &vars),
            "Lamp" => self.draw_lamp(node, l, t, w, h, &vars),
            "DataDisplay" => self.draw_data_display(node, l, t, w, h, &vars),
            "BarGraph" => self.draw_bargraph(node, l, t, w, h, &vars),
            "Meter" => self.draw_meter(node, l, t, w, h, &vars),
            "TrendGraph" => self.draw_trendgraph(node, l, t, w, h, &vars),
            "Image" => self.draw_image(node, l, t, w, h),
            "NativeList" => self.draw_nativelist(node, l, t, w, h, &vars),
            other => self.draw_placeholder([l, t, w, h], other, &name, &vars, "#64748B"),
        }

        self.svg.push_str("    </g>\n");
    }

    fn draw_rectangle(&mut self, node: &Node, l: i32, t: i32, w: i32, h: i32) {
        if let Ok(rc) = Rectangle::parse(node.class_data()) {
            let fill = if rc.pattern == 0 || is_transparent(rc.fore_color.0, rc.fore_trans) {
                "none".to_owned()
            } else {
                color_hex(rc.fore_color.0)
            };
            let (stroke, sw) = if is_transparent(rc.line_color.0, rc.line_trans) || rc.line_width <= 0.0 {
                ("none".to_owned(), 0.0)
            } else {
                (color_hex(rc.line_color.0), rc.line_width)
            };
            let dash = stroke_dash_attr(rc.line_style);
            match rc.shape {
                RecShape::Cut => {
                    let c = rc.corner_px(w, h).clamp(0, (w.min(h) / 2).max(0));
                    let r = l + w;
                    let b = t + h;
                    let pts = format!(
                        "{},{t} {},{t} {r},{} {r},{} {},{b} {},{b} {l},{} {l},{}",
                        l + c,
                        r - c,
                        t + c,
                        b - c,
                        r - c,
                        l + c,
                        b - c,
                        t + c
                    );
                    let _ = writeln!(
                        self.svg,
                        r#"      <polygon points="{pts}" fill="{fill}" stroke="{stroke}" stroke-width="{sw:.1}"{dash}/>"#
                    );
                }
                RecShape::Rounded => {
                    let rx = rc.corner_px(w, h).max(0);
                    let _ = writeln!(
                        self.svg,
                        r#"      <rect x="{l}" y="{t}" width="{w}" height="{h}" rx="{rx}" ry="{rx}" fill="{fill}" stroke="{stroke}" stroke-width="{sw:.1}"{dash}/>"#
                    );
                }
                _ => {
                    let _ = writeln!(
                        self.svg,
                        r#"      <rect x="{l}" y="{t}" width="{w}" height="{h}" fill="{fill}" stroke="{stroke}" stroke-width="{sw:.1}"{dash}/>"#
                    );
                }
            }
        } else {
            let _ = writeln!(
                self.svg,
                r##"      <rect x="{l}" y="{t}" width="{w}" height="{h}" fill="#CBD5E1" stroke="#475569" stroke-width="1"/>"##
            );
        }
    }

    fn draw_ellipse(&mut self, node: &Node, l: i32, t: i32, w: i32, h: i32) {
        let cx = l as f64 + w as f64 / 2.0;
        let cy = t as f64 + h as f64 / 2.0;
        let rx = (w as f64 / 2.0).max(0.5);
        let ry = (h as f64 / 2.0).max(0.5);
        if let Ok(el) = Ellipse::parse(node.class_data()) {
            let fill = if el.pattern == 0 || is_transparent(el.fore_color.0, el.fore_trans) {
                "none".to_owned()
            } else {
                color_hex(el.fore_color.0)
            };
            let (stroke, sw) = if is_transparent(el.line_color.0, el.line_trans) || el.line_width <= 0.0 {
                ("none".to_owned(), 0.0)
            } else {
                (color_hex(el.line_color.0), el.line_width)
            };
            let dash = stroke_dash_attr(el.line_style as u32);
            let _ = writeln!(
                self.svg,
                r#"      <ellipse cx="{cx:.1}" cy="{cy:.1}" rx="{rx:.1}" ry="{ry:.1}" fill="{fill}" stroke="{stroke}" stroke-width="{sw:.1}"{dash}/>"#
            );
        } else {
            let _ = writeln!(
                self.svg,
                r##"      <ellipse cx="{cx:.1}" cy="{cy:.1}" rx="{rx:.1}" ry="{ry:.1}" fill="#CBD5E1" stroke="#475569" stroke-width="1"/>"##
            );
        }
    }

    fn draw_line(&mut self, node: &Node, l: i32, t: i32, r: i32, b: i32) {
        if let Ok(ln) = Line::parse(node.class_data()) {
            let stroke = if is_transparent(ln.line_color.0, ln.line_trans) {
                "none".to_owned()
            } else {
                color_hex(ln.line_color.0)
            };
            let sw = ln.line_width.max(1.0);
            let dash = stroke_dash_attr(ln.line_style);
            let _ = writeln!(
                self.svg,
                r#"      <line x1="{:.1}" y1="{:.1}" x2="{:.1}" y2="{:.1}" stroke="{stroke}" stroke-width="{sw:.1}" stroke-linecap="round"{dash}/>"#,
                ln.start.0, ln.start.1, ln.end.0, ln.end.1
            );
            if matches!(ln.arrows, Arrows::Start | Arrows::Both) {
                self.draw_arrowhead(ln.end, ln.start, &stroke, sw);
            }
            if matches!(ln.arrows, Arrows::End | Arrows::Both) {
                self.draw_arrowhead(ln.start, ln.end, &stroke, sw);
            }
        } else {
            let _ = writeln!(
                self.svg,
                r##"      <line x1="{l}" y1="{t}" x2="{r}" y2="{b}" stroke="#334155" stroke-width="1.5"/>"##
            );
        }
    }

    fn draw_arrowhead(&mut self, from: (f64, f64), to: (f64, f64), color: &str, sw: f64) {
        let dx = to.0 - from.0;
        let dy = to.1 - from.1;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1.0 || color == "none" {
            return;
        }
        let ux = dx / len;
        let uy = dy / len;
        let size = (5.0 + sw * 1.5).min(len * 0.4);
        let bx = to.0 - ux * size;
        let by = to.1 - uy * size;
        let px = -uy * size * 0.45;
        let py = ux * size * 0.45;
        let _ = writeln!(
            self.svg,
            r#"      <polygon points="{:.1},{:.1} {:.1},{:.1} {:.1},{:.1}" fill="{color}"/>"#,
            to.0,
            to.1,
            bx + px,
            by + py,
            bx - px,
            by - py
        );
    }

    fn draw_polyline(&mut self, node: &Node, l: i32, t: i32, r: i32, b: i32) {
        if let Ok(pl) = Polyline::parse(node.class_data()) {
            if pl.points.len() >= 2 {
                let stroke = if is_transparent(pl.line_color.0, pl.line_trans) {
                    "none".to_owned()
                } else {
                    color_hex(pl.line_color.0)
                };
                let sw = pl.line_width.max(1.0);
                let dash = stroke_dash_attr(pl.line_style);
                let mut pts = String::with_capacity(pl.points.len() * 14);
                for (i, &(x, y)) in pl.points.iter().enumerate() {
                    if i > 0 {
                        pts.push(' ');
                    }
                    let _ = write!(pts, "{x:.1},{y:.1}");
                }
                let _ = writeln!(
                    self.svg,
                    r#"      <polyline points="{pts}" fill="none" stroke="{stroke}" stroke-width="{sw:.1}" stroke-linejoin="round"{dash}/>"#
                );
                return;
            }
        }
        let _ = writeln!(
            self.svg,
            r##"      <line x1="{l}" y1="{t}" x2="{r}" y2="{b}" stroke="#334155" stroke-width="1.5"/>"##
        );
    }

    fn draw_polygon(&mut self, node: &Node, l: i32, t: i32, w: i32, h: i32) {
        if let Ok(pg) = Polygon::parse(node.class_data()) {
            if pg.points.len() >= 3 {
                let fill = if pg.pattern == 0 || is_transparent(pg.fore_color.0, pg.fore_trans) {
                    "none".to_owned()
                } else {
                    color_hex(pg.fore_color.0)
                };
                let (stroke, sw) = if is_transparent(pg.line_color.0, pg.line_trans) || pg.line_width <= 0.0 {
                    ("none".to_owned(), 0.0)
                } else {
                    (color_hex(pg.line_color.0), pg.line_width)
                };
                let dash = stroke_dash_attr(pg.line_style);
                let mut pts = String::with_capacity(pg.points.len() * 14);
                for (i, &(x, y)) in pg.points.iter().enumerate() {
                    if i > 0 {
                        pts.push(' ');
                    }
                    let _ = write!(pts, "{x:.1},{y:.1}");
                }
                let _ = writeln!(
                    self.svg,
                    r#"      <polygon points="{pts}" fill="{fill}" stroke="{stroke}" stroke-width="{sw:.1}" stroke-linejoin="round"{dash}/>"#
                );
                return;
            }
        }
        let _ = writeln!(
            self.svg,
            r##"      <rect x="{l}" y="{t}" width="{w}" height="{h}" fill="#CBD5E1" stroke="#475569" stroke-width="1"/>"##
        );
    }

    fn draw_arc(&mut self, node: &Node, l: i32, t: i32, w: i32, h: i32) {
        let cx = l as f64 + w as f64 / 2.0;
        let cy = t as f64 + h as f64 / 2.0;
        let rx = (w as f64 / 2.0).max(1.0);
        let ry = (h as f64 / 2.0).max(1.0);

        if let Some(summary) = node.inspect() {
            if let WidgetDetail::Arc {
                line_color,
                line_width,
                line_style,
                start_angle_deg,
                end_angle_deg,
                sweep_angle_deg,
                ..
            } = summary.detail
            {
                let stroke = color_hex(line_color);
                let sw = line_width.max(1.0);
                let dash = stroke_dash_attr(line_style);
                if sweep_angle_deg.abs() >= 359.5 {
                    let _ = writeln!(
                        self.svg,
                        r#"      <ellipse cx="{cx:.1}" cy="{cy:.1}" rx="{rx:.1}" ry="{ry:.1}" fill="none" stroke="{stroke}" stroke-width="{sw:.1}"{dash}/>"#
                    );
                } else {
                    // Vijeo angles are CCW from +X (standard math); SVG Y points down.
                    let a0 = start_angle_deg.to_radians();
                    let a1 = end_angle_deg.to_radians();
                    let x0 = cx + rx * a0.cos();
                    let y0 = cy - ry * a0.sin();
                    let x1 = cx + rx * a1.cos();
                    let y1 = cy - ry * a1.sin();
                    let large_arc = if sweep_angle_deg.abs() > 180.0 { 1 } else { 0 };
                    let sweep_flag = if sweep_angle_deg >= 0.0 { 0 } else { 1 };
                    let _ = writeln!(
                        self.svg,
                        r#"      <path d="M {x0:.1} {y0:.1} A {rx:.1} {ry:.1} 0 {large_arc} {sweep_flag} {x1:.1} {y1:.1}" fill="none" stroke="{stroke}" stroke-width="{sw:.1}"{dash}/>"#
                    );
                }
                return;
            }
        }
        let _ = writeln!(
            self.svg,
            r##"      <ellipse cx="{cx:.1}" cy="{cy:.1}" rx="{rx:.1}" ry="{ry:.1}" fill="none" stroke="#334155" stroke-width="1.5"/>"##
        );
    }

    fn draw_text(&mut self, node: &Node, l: i32, t: i32, w: i32, h: i32) {
        if let Ok(tx) = Text::parse(node.class_data()) {
            let has_bg = !is_transparent(tx.back_color.0, tx.back_trans);
            let has_border = !is_transparent(tx.line_color.0, tx.line_trans) && tx.line_width > 0;
            if has_bg || has_border {
                let fill = if has_bg { color_hex(tx.back_color.0) } else { "none".to_owned() };
                let stroke = if has_border { color_hex(tx.line_color.0) } else { "none".to_owned() };
                let sw = if has_border { tx.line_width } else { 0 };
                let dash = stroke_dash_attr(tx.line_style);
                let _ = writeln!(
                    self.svg,
                    r#"      <rect x="{l}" y="{t}" width="{w}" height="{h}" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"{dash}/>"#
                );
            }

            if !self.opts.show_labels || is_transparent(tx.text_color.0, tx.text_trans) {
                return;
            }

            let content = tx
                .text()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    (tx.string_id != u32::MAX)
                        .then(|| self.lang.and_then(|lt| lt.text(tx.string_id)).map(str::to_owned))
                        .flatten()
                })
                .unwrap_or_default();
            if content.trim().is_empty() {
                return;
            }

            let owned_lang_font = if tx.languages.is_none() && tx.string_id != u32::MAX {
                self.lang
                    .and_then(|lt| lt.font_of(tx.string_id).or_else(|| lt.language_font(0)))
                    .and_then(|b| shapes::Font::from_bytes(&b).ok())
            } else {
                None
            };
            let font = tx
                .languages
                .as_ref()
                .and_then(|ll| ll.entries.first())
                .and_then(|e| e.font.as_ref().or(Some(&e.language_font)))
                .or(owned_lang_font.as_ref());
            let font_size = font
                .map(|f| {
                    if f.font_type == shapes::FONT_TRUETYPE && f.tt_height != 0 {
                        f.tt_height.unsigned_abs()
                    } else if f.gp_height > 0 {
                        f.gp_height as u32
                    } else {
                        12
                    }
                })
                .unwrap_or(12)
                .clamp(8, 48);
            let bold = font.is_some_and(|f| f.style == shapes::STYLE_BOLD);
            let weight = if bold { r#" font-weight="bold""# } else { "" };
            let fill = color_hex(tx.text_color.0);

            let (anchor, ax) = match tx.h_align {
                shapes::H_CENTER => ("middle", l as f64 + w as f64 / 2.0),
                shapes::H_RIGHT => ("end", (l + w - 2) as f64),
                _ => ("start", (l + 2) as f64),
            };

            let lines: Vec<&str> = content.split('\n').collect();
            let line_h = font_size as f64 + tx.line_spacing as f64 + 2.0;
            let total_h = line_h * lines.len() as f64;
            let start_y = match tx.v_align {
                shapes::V_TOP => t as f64 + font_size as f64,
                shapes::V_BOTTOM => (t + h) as f64 - total_h + font_size as f64,
                _ => t as f64 + (h as f64 - total_h) / 2.0 + font_size as f64 * 0.85,
            };

            let rot_attr = if tx.rotation % 4 != 0 {
                let deg = (tx.rotation % 4) * 90;
                let cx = l as f64 + w as f64 / 2.0;
                let cy = t as f64 + h as f64 / 2.0;
                format!(r#" transform="rotate({deg} {cx:.1} {cy:.1})""#)
            } else {
                String::new()
            };

            let _ = write!(
                self.svg,
                r#"      <text x="{ax:.1}" y="{start_y:.1}" fill="{fill}" font-size="{font_size}" text-anchor="{anchor}"{weight}{rot_attr}>"#
            );
            if lines.len() == 1 {
                self.svg.push_str(&xml_escape(lines[0]));
            } else {
                for (i, line) in lines.iter().enumerate() {
                    if i == 0 {
                        let _ = write!(self.svg, r#"<tspan x="{ax:.1}">{}</tspan>"#, xml_escape(line));
                    } else {
                        let _ = write!(
                            self.svg,
                            r#"<tspan x="{ax:.1}" dy="{line_h:.1}">{}</tspan>"#,
                            xml_escape(line)
                        );
                    }
                }
            }
            self.svg.push_str("</text>\n");
        }
    }

    fn draw_switch(&mut self, node: &Node, l: i32, t: i32, w: i32, h: i32, vars: &[String]) {
        let (fore, frame, text_col, label) = match Switch::parse(node.class_data()) {
            Ok(sw) => {
                let (f, fr, tc) = color_block_pick(&sw.colors, &[hmi::row::OFF_UP, hmi::row::ON_UP]);
                let lbl = first_label_text(&sw.labels, self.lang);
                (
                    f.unwrap_or(0x00D3_CDC8),
                    fr.unwrap_or(0x0055_5555),
                    tc,
                    lbl,
                )
            }
            Err(_) => (0x00D3_CDC8, 0x0055_5555, None, None),
        };
        let fill_hex = color_hex(fore);
        let frame_hex = color_hex(frame);
        let text_hex = text_col.map(color_hex).unwrap_or_else(|| contrast_text(fore).to_owned());

        // Outer body + 3D bevel highlight/shadow
        let _ = writeln!(
            self.svg,
            r#"      <rect x="{l}" y="{t}" width="{w}" height="{h}" rx="3" ry="3" fill="{fill_hex}" stroke="{frame_hex}" stroke-width="1.5"/>"#
        );
        if w >= 6 && h >= 6 {
            let x2 = l + w - 2;
            let y2 = t + h - 2;
            let _ = writeln!(
                self.svg,
                r##"      <polyline points="{},{y2} {},{} {x2},{}" fill="none" stroke="#FFFFFF" stroke-width="1.5" stroke-opacity="0.6"/>"##,
                l + 2,
                l + 2,
                t + 2,
                t + 2
            );
            let _ = writeln!(
                self.svg,
                r##"      <polyline points="{x2},{} {x2},{y2} {},{y2}" fill="none" stroke="#000000" stroke-width="1.5" stroke-opacity="0.35"/>"##,
                t + 2,
                l + 2
            );
        }

        let cx = l as f64 + w as f64 / 2.0;
        let cy = t as f64 + h as f64 / 2.0;
        let max_chars = ((w - 6).max(6) / 6) as usize;
        if self.opts.show_labels {
            if let Some(lbl) = label {
                let first_line = lbl.lines().next().unwrap_or(&lbl);
                let shown = truncate_str(first_line, max_chars);
                let fs = (h / 3).clamp(9, 14);
                let ty = if self.opts.show_variables && !vars.is_empty() && h >= 32 {
                    cy - 2.0
                } else {
                    cy + fs as f64 * 0.35
                };
                let _ = writeln!(
                    self.svg,
                    r#"      <text x="{cx:.1}" y="{ty:.1}" fill="{text_hex}" font-size="{fs}" font-weight="600" text-anchor="middle">{}</text>"#,
                    xml_escape(&shown)
                );
            }
        }
        if self.opts.show_variables && !vars.is_empty() && h >= 18 {
            let v_txt = truncate_str(&vars[0], max_chars);
            let vy = if h >= 32 { (t + h - 5) as f64 } else { cy + 3.0 };
            let _ = writeln!(
                self.svg,
                r#"      <text x="{cx:.1}" y="{vy:.1}" class="var-tag" fill="{text_hex}" fill-opacity="0.8" text-anchor="middle">{}</text>"#,
                xml_escape(&v_txt)
            );
        }
    }

    fn draw_lamp(&mut self, node: &Node, l: i32, t: i32, w: i32, h: i32, vars: &[String]) {
        let (fore, frame, text_col, label, is_round) = match Lamp::parse(node.class_data()) {
            Ok(lp) => {
                let (f, fr, tc) = color_block_pick(&lp.colors, &[rm::ROW_OFF_UP, rm::ROW_ON_UP, rm::ROW_STATE]);
                let lbl = first_label_text(&lp.labels, self.lang);
                let style_name = match &lp.style {
                    lamp::Style::Native(p) => p.name.as_str(),
                    lamp::Style::Name(s) => s.as_str(),
                };
                let round = style_name.to_ascii_lowercase().contains("round")
                    || style_name.to_ascii_lowercase().contains("circle");
                (f.unwrap_or(0x004C_AF50), fr.unwrap_or(0x0044_4444), tc, lbl, round)
            }
            Err(_) => (0x004C_AF50, 0x0044_4444, None, None, false),
        };
        let fill_hex = color_hex(fore);
        let frame_hex = color_hex(frame);
        let text_hex = text_col.map(color_hex).unwrap_or_else(|| contrast_text(fore).to_owned());
        let cx = l as f64 + w as f64 / 2.0;
        let cy = t as f64 + h as f64 / 2.0;

        if is_round {
            let rx = (w as f64 / 2.0).max(2.0);
            let ry = (h as f64 / 2.0).max(2.0);
            let _ = writeln!(
                self.svg,
                r#"      <ellipse cx="{cx:.1}" cy="{cy:.1}" rx="{rx:.1}" ry="{ry:.1}" fill="{fill_hex}" stroke="{frame_hex}" stroke-width="1.5"/>"#
            );
            // Specular pilot-light dot
            let _ = writeln!(
                self.svg,
                r##"      <ellipse cx="{:.1}" cy="{:.1}" rx="{:.1}" ry="{:.1}" fill="#FFFFFF" fill-opacity="0.35"/>"##,
                cx - rx * 0.25,
                cy - ry * 0.25,
                (rx * 0.3).max(1.0),
                (ry * 0.25).max(1.0)
            );
        } else {
            let _ = writeln!(
                self.svg,
                r#"      <rect x="{l}" y="{t}" width="{w}" height="{h}" rx="3" ry="3" fill="{fill_hex}" stroke="{frame_hex}" stroke-width="1.5"/>"#
            );
        }

        let max_chars = ((w - 6).max(4) / 6) as usize;
        if self.opts.show_labels {
            if let Some(lbl) = label {
                let first_line = lbl.lines().next().unwrap_or(&lbl);
                let shown = truncate_str(first_line, max_chars);
                let fs = (h / 3).clamp(8, 13);
                let _ = writeln!(
                    self.svg,
                    r#"      <text x="{cx:.1}" y="{:.1}" fill="{text_hex}" font-size="{fs}" text-anchor="middle">{}</text>"#,
                    cy + fs as f64 * 0.35,
                    xml_escape(&shown)
                );
            } else if self.opts.show_variables && !vars.is_empty() && w >= 28 && h >= 16 {
                let v_txt = truncate_str(&vars[0], max_chars);
                let _ = writeln!(
                    self.svg,
                    r#"      <text x="{cx:.1}" y="{:.1}" class="var-tag" fill="{text_hex}" text-anchor="middle">{}</text>"#,
                    cy + 3.0,
                    xml_escape(&v_txt)
                );
            }
        }
    }

    fn draw_data_display(&mut self, node: &Node, l: i32, t: i32, w: i32, h: i32, vars: &[String]) {
        let (fore, frame, text_col, input_enabled, sample) = match DataDisplay::parse(node.class_data()) {
            Ok(dd) => {
                let (f, fr, tc) = color_block_pick(&dd.colors, &[rm::ROW_NORMAL]);
                let sample = match dd.kind {
                    display::kind::DATE => "2026-01-01".to_owned(),
                    display::kind::TIME => "12:00:00".to_owned(),
                    display::kind::STRING => {
                        if self.opts.show_variables && !vars.is_empty() {
                            vars[0].clone()
                        } else {
                            "ABC".to_owned()
                        }
                    }
                    _ => {
                        let unit = dd
                            .numeric
                            .as_ref()
                            .and_then(|n| {
                                n.unit_texts
                                    .as_ref()
                                    .and_then(|ut| ut.items.first().map(|i| i.text.clone()))
                                    .or_else(|| {
                                        (n.unit_id != u32::MAX)
                                            .then(|| self.lang.and_then(|lt| lt.text(n.unit_id)).map(str::to_owned))
                                            .flatten()
                                    })
                            })
                            .unwrap_or_default();
                        let digits = dd.numeric.as_ref().map(|n| {
                            let whole = "0".repeat((n.whole_digits as usize).clamp(1, 6));
                            if n.decimal_digits > 0 {
                                format!("{whole}.{}", "0".repeat((n.decimal_digits as usize).clamp(1, 3)))
                            } else {
                                whole
                            }
                        }).unwrap_or_else(|| "0".to_owned());
                        if self.opts.show_variables && !vars.is_empty() {
                            if unit.trim().is_empty() {
                                vars[0].clone()
                            } else {
                                format!("{} {}", vars[0], unit.trim())
                            }
                        } else if unit.trim().is_empty() {
                            digits
                        } else {
                            format!("{digits} {}", unit.trim())
                        }
                    }
                };
                (
                    f.unwrap_or(0x00FF_FFFF),
                    fr.unwrap_or(if dd.input_enabled != 0 { 0x00B0_6C2B } else { 0x0068_554A }),
                    tc,
                    dd.input_enabled != 0,
                    sample,
                )
            }
            Err(_) => (
                0x00FF_FFFF,
                0x0068_554A,
                None,
                false,
                vars.first().cloned().unwrap_or_else(|| "0.0".into()),
            ),
        };

        let fill_hex = color_hex(fore);
        let frame_hex = color_hex(frame);
        let text_hex = text_col.map(color_hex).unwrap_or_else(|| contrast_text(fore).to_owned());
        let sw = if input_enabled { "1.5" } else { "1" };

        // Sunken data box
        let _ = writeln!(
            self.svg,
            r#"      <rect x="{l}" y="{t}" width="{w}" height="{h}" rx="2" ry="2" fill="{fill_hex}" stroke="{frame_hex}" stroke-width="{sw}"/>"#
        );
        if w >= 6 && h >= 6 {
            let _ = writeln!(
                self.svg,
                r##"      <polyline points="{},{} {},{} {},{}" fill="none" stroke="#000000" stroke-width="1" stroke-opacity="0.22"/>"##,
                l + 1,
                t + h - 2,
                l + 1,
                t + 1,
                l + w - 2,
                t + 1
            );
        }

        if self.opts.show_labels || self.opts.show_variables {
            let max_chars = ((w - 8).max(4) / 6) as usize;
            let shown = truncate_str(&sample, max_chars);
            let fs = (h - 6).clamp(9, 14);
            let tx = (l + w - 4) as f64;
            let ty = t as f64 + h as f64 / 2.0 + fs as f64 * 0.35;
            let _ = writeln!(
                self.svg,
                r#"      <text x="{tx:.1}" y="{ty:.1}" fill="{text_hex}" font-size="{fs}" font-family="Consolas, monospace" text-anchor="end">{}</text>"#,
                xml_escape(&shown)
            );
        }
    }

    fn draw_bargraph(&mut self, node: &Node, l: i32, t: i32, w: i32, h: i32, vars: &[String]) {
        let (bar_col, plate_col, dir, divs, min_s, max_s, width_pct) = match node.inspect() {
            Some(s) => match s.detail {
                WidgetDetail::BarGraph {
                    bar_color,
                    plate_color,
                    direction,
                    major_divisions,
                    min,
                    max,
                    bar_width_pct,
                    ..
                } => (
                    bar_color.unwrap_or(0x0069_A138),
                    plate_color.unwrap_or(0x0048_372D),
                    direction,
                    major_divisions,
                    min,
                    max,
                    bar_width_pct.clamp(20, 100),
                ),
                _ => (0x0069_A138, 0x0048_372D, "Up", 5, "0".into(), "100".into(), 70),
            },
            None => (0x0069_A138, 0x0048_372D, "Up", 5, "0".into(), "100".into(), 70),
        };

        let plate_hex = color_hex(plate_col);
        let bar_hex = color_hex(bar_col);
        let tick_hex = contrast_text(plate_col);

        let _ = writeln!(
            self.svg,
            r##"      <rect x="{l}" y="{t}" width="{w}" height="{h}" rx="2" ry="2" fill="{plate_hex}" stroke="#475569" stroke-width="1"/>"##
        );

        let pad = 4;
        let iw = (w - pad * 2).max(2);
        let ih = (h - pad * 2).max(2);
        let horizontal = matches!(dir, "Left" | "Right");
        let fill_frac = 0.62_f64;

        if horizontal {
            let bh = ((ih as f64) * (width_pct as f64 / 100.0)).max(2.0);
            let by = t as f64 + pad as f64 + (ih as f64 - bh) / 2.0;
            let bw = (iw as f64 * fill_frac).max(2.0);
            let bx = if dir == "Left" {
                l as f64 + pad as f64 + iw as f64 - bw
            } else {
                l as f64 + pad as f64
            };
            let _ = writeln!(
                self.svg,
                r#"      <rect x="{bx:.1}" y="{by:.1}" width="{bw:.1}" height="{bh:.1}" fill="{bar_hex}"/>"#
            );
            let n = (divs as usize).clamp(2, 16);
            for i in 0..=n {
                let tx = l as f64 + pad as f64 + (iw as f64) * (i as f64 / n as f64);
                let _ = writeln!(
                    self.svg,
                    r#"      <line x1="{tx:.1}" y1="{}" x2="{tx:.1}" y2="{}" stroke="{tick_hex}" stroke-width="0.8" stroke-opacity="0.7"/>"#,
                    t + h - pad,
                    t + h - pad - 4
                );
            }
        } else {
            let bw = ((iw as f64) * (width_pct as f64 / 100.0)).max(2.0);
            let bx = l as f64 + pad as f64 + (iw as f64 - bw) / 2.0;
            let bh = (ih as f64 * fill_frac).max(2.0);
            let by = if dir == "Down" {
                t as f64 + pad as f64
            } else {
                t as f64 + pad as f64 + ih as f64 - bh
            };
            let _ = writeln!(
                self.svg,
                r#"      <rect x="{bx:.1}" y="{by:.1}" width="{bw:.1}" height="{bh:.1}" fill="{bar_hex}"/>"#
            );
            let n = (divs as usize).clamp(2, 16);
            for i in 0..=n {
                let ty = t as f64 + pad as f64 + (ih as f64) * (i as f64 / n as f64);
                let _ = writeln!(
                    self.svg,
                    r#"      <line x1="{}" y1="{ty:.1}" x2="{}" y2="{ty:.1}" stroke="{tick_hex}" stroke-width="0.8" stroke-opacity="0.7"/>"#,
                    l + pad,
                    l + pad + 4
                );
            }
        }

        if self.opts.show_labels && h >= 28 && w >= 24 {
            let _ = writeln!(
                self.svg,
                r#"      <text x="{}" y="{}" fill="{tick_hex}" font-size="8">{}</text>"#,
                l + 4,
                t + 10,
                xml_escape(&max_s)
            );
            let _ = writeln!(
                self.svg,
                r#"      <text x="{}" y="{}" fill="{tick_hex}" font-size="8">{}</text>"#,
                l + 4,
                t + h - 3,
                xml_escape(&min_s)
            );
        }
        if self.opts.show_variables && !vars.is_empty() && w >= 36 && h >= 20 {
            let max_chars = ((w - 8).max(4) / 6) as usize;
            let _ = writeln!(
                self.svg,
                r#"      <text x="{:.1}" y="{:.1}" class="var-tag" fill="{tick_hex}" text-anchor="middle">{}</text>"#,
                l as f64 + w as f64 / 2.0,
                t as f64 + h as f64 / 2.0 + 3.0,
                xml_escape(&truncate_str(&vars[0], max_chars))
            );
        }
    }

    fn draw_meter(&mut self, node: &Node, l: i32, t: i32, w: i32, h: i32, vars: &[String]) {
        let (needle_col, plate_col, start_deg, end_deg, divs, min_s, max_s) = match node.inspect() {
            Some(s) => match s.detail {
                WidgetDetail::Meter {
                    needle_color,
                    plate_color,
                    start_angle,
                    end_angle,
                    major_divisions,
                    min,
                    max,
                    ..
                } => (
                    needle_color.unwrap_or(0x003E_3EE5),
                    plate_color.unwrap_or(0x00F7_F2ED),
                    start_angle as f64,
                    end_angle as f64,
                    major_divisions,
                    min,
                    max,
                ),
                _ => (0x003E_3EE5, 0x00F7_F2ED, 225.0, 315.0, 10, "0".into(), "100".into()),
            },
            None => (0x003E_3EE5, 0x00F7_F2ED, 225.0, 315.0, 10, "0".into(), "100".into()),
        };

        let cx = l as f64 + w as f64 / 2.0;
        let cy = t as f64 + h as f64 / 2.0;
        let r = (w.min(h) as f64 / 2.0 - 2.0).max(4.0);
        let plate_hex = color_hex(plate_col);
        let needle_hex = color_hex(needle_col);
        let tick_hex = contrast_text(plate_col);

        // Dial face
        let _ = writeln!(
            self.svg,
            r##"      <circle cx="{cx:.1}" cy="{cy:.1}" r="{r:.1}" fill="{plate_hex}" stroke="#475569" stroke-width="1.5"/>"##
        );

        // Scale arc & ticks (CW from start_deg to end_deg)
        let mut sweep = start_deg - end_deg;
        if sweep <= 0.0 {
            sweep += 360.0;
        }
        let n_ticks = (divs as usize).clamp(2, 20);
        let r_outer = r * 0.88;
        let r_inner = r * 0.72;
        for i in 0..=n_ticks {
            let deg = start_deg - sweep * (i as f64 / n_ticks as f64);
            let rad = deg.to_radians();
            let x1 = cx + r_inner * rad.cos();
            let y1 = cy - r_inner * rad.sin();
            let x2 = cx + r_outer * rad.cos();
            let y2 = cy - r_outer * rad.sin();
            let _ = writeln!(
                self.svg,
                r#"      <line x1="{x1:.1}" y1="{y1:.1}" x2="{x2:.1}" y2="{y2:.1}" stroke="{tick_hex}" stroke-width="1"/>"#
            );
        }

        // Needle pointing at 60% of dial sweep
        let needle_rad = (start_deg - sweep * 0.6).to_radians();
        let nx = cx + r * 0.78 * needle_rad.cos();
        let ny = cy - r * 0.78 * needle_rad.sin();
        let _ = writeln!(
            self.svg,
            r#"      <line x1="{cx:.1}" y1="{cy:.1}" x2="{nx:.1}" y2="{ny:.1}" stroke="{needle_hex}" stroke-width="2" stroke-linecap="round"/>"#
        );
        let _ = writeln!(
            self.svg,
            r#"      <circle cx="{cx:.1}" cy="{cy:.1}" r="3" fill="{needle_hex}"/>"#
        );

        if self.opts.show_labels && r >= 22.0 {
            let _ = writeln!(
                self.svg,
                r#"      <text x="{cx:.1}" y="{:.1}" fill="{tick_hex}" font-size="8" text-anchor="middle">{}</text>"#,
                cy + r * 0.55,
                xml_escape(&format!("{min_s}..{max_s}"))
            );
        }
        if self.opts.show_variables && !vars.is_empty() && r >= 26.0 {
            let max_chars = ((w - 10).max(4) / 6) as usize;
            let _ = writeln!(
                self.svg,
                r#"      <text x="{cx:.1}" y="{:.1}" class="var-tag" fill="{tick_hex}" text-anchor="middle">{}</text>"#,
                cy + r * 0.80,
                xml_escape(&truncate_str(&vars[0], max_chars))
            );
        }
    }

    fn draw_trendgraph(&mut self, node: &Node, l: i32, t: i32, w: i32, h: i32, vars: &[String]) {
        let (value_range, channels): ((f64, f64), Vec<TrendChannelInfo>) = match node.inspect() {
            Some(s) => match s.detail {
                WidgetDetail::TrendGraph { value_range, channels, .. } => (value_range, channels),
                _ => ((0.0, 100.0), Vec::new()),
            },
            None => ((0.0, 100.0), Vec::new()),
        };

        // Dark chart area
        let _ = writeln!(
            self.svg,
            r##"      <rect x="{l}" y="{t}" width="{w}" height="{h}" fill="#1E293B" stroke="#475569" stroke-width="1"/>"##
        );

        let pl = (l + 18).min(l + w - 4);
        let pt = t + 6;
        let pw = (l + w - 6 - pl).max(4);
        let ph = (h - 16).max(4);

        // Subtle chart grid
        for i in 1..4 {
            let gy = pt as f64 + ph as f64 * (i as f64 / 4.0);
            let _ = writeln!(
                self.svg,
                r##"      <line x1="{pl}" y1="{gy:.1}" x2="{}" y2="{gy:.1}" stroke="#334155" stroke-width="0.7"/>"##,
                pl + pw
            );
        }
        // Axes
        let _ = writeln!(
            self.svg,
            r##"      <polyline points="{pl},{pt} {pl},{} {},{}" fill="none" stroke="#94A3B8" stroke-width="1"/>"##,
            pt + ph,
            pl + pw,
            pt + ph
        );

        // Preview curves per active channel
        let curve_specs: Vec<(String, f64)> = if channels.is_empty() {
            vec![("#22C55E".to_owned(), 1.5)]
        } else {
            channels
                .iter()
                .map(|c| (color_hex(c.line_color), c.line_width.clamp(1.0, 3.0)))
                .collect()
        };

        let samples = 16usize;
        for (ci, (col, sw)) in curve_specs.iter().enumerate() {
            let mut pts = String::with_capacity(samples * 12);
            let phase = ci as f64 * 1.1;
            let amp = 0.25 + (ci % 3) as f64 * 0.08;
            for i in 0..samples {
                let frac = i as f64 / (samples - 1) as f64;
                let x = pl as f64 + pw as f64 * frac;
                let norm_y = 0.5 + amp * (frac * std::f64::consts::TAU + phase).sin();
                let y = pt as f64 + ph as f64 * (1.0 - norm_y.clamp(0.08, 0.92));
                if i > 0 {
                    pts.push(' ');
                }
                let _ = write!(pts, "{x:.1},{y:.1}");
            }
            let _ = writeln!(
                self.svg,
                r#"      <polyline points="{pts}" fill="none" stroke="{col}" stroke-width="{sw:.1}"/>"#
            );
        }

        if self.opts.show_labels && h >= 28 {
            let _ = writeln!(
                self.svg,
                r##"      <text x="{}" y="{}" fill="#CBD5E1" font-size="8">{:.0}</text>"##,
                l + 2,
                pt + 7,
                value_range.1
            );
            let _ = writeln!(
                self.svg,
                r##"      <text x="{}" y="{}" fill="#CBD5E1" font-size="8">{:.0}</text>"##,
                l + 2,
                pt + ph,
                value_range.0
            );
        }
        if self.opts.show_variables && !vars.is_empty() && h >= 36 {
            let max_chars = ((pw - 4).max(6) / 6) as usize;
            let _ = writeln!(
                self.svg,
                r##"      <text x="{}" y="{}" class="var-tag" fill="#E2E8F0">{}</text>"##,
                pl + 4,
                pt + 10,
                xml_escape(&truncate_str(&vars.join(", "), max_chars))
            );
        }
    }

    fn draw_image(&mut self, node: &Node, l: i32, t: i32, w: i32, h: i32) {
        let label = match node.inspect() {
            Some(s) => match s.detail {
                WidgetDetail::Image { resource_name, format, .. } => {
                    if !resource_name.is_empty() {
                        resource_name
                    } else {
                        format!("IMG ({format})")
                    }
                }
                _ => node.name(),
            },
            None => node.name(),
        };
        let _ = writeln!(
            self.svg,
            r##"      <rect x="{l}" y="{t}" width="{w}" height="{h}" fill="#E2E8F0" stroke="#64748B" stroke-width="1" stroke-dasharray="3,2"/>"##
        );
        let _ = writeln!(
            self.svg,
            r##"      <line x1="{l}" y1="{t}" x2="{}" y2="{}" stroke="#94A3B8" stroke-width="0.7"/>"##,
            l + w,
            t + h
        );
        let _ = writeln!(
            self.svg,
            r##"      <line x1="{}" y1="{t}" x2="{l}" y2="{}" stroke="#94A3B8" stroke-width="0.7"/>"##,
            l + w,
            t + h
        );
        if self.opts.show_labels && w >= 24 && h >= 14 {
            let max_chars = ((w - 6).max(4) / 6) as usize;
            let _ = writeln!(
                self.svg,
                r##"      <text x="{:.1}" y="{:.1}" fill="#334155" font-size="9" text-anchor="middle">{}</text>"##,
                l as f64 + w as f64 / 2.0,
                t as f64 + h as f64 / 2.0 + 3.0,
                xml_escape(&truncate_str(&label, max_chars))
            );
        }
    }

    fn draw_nativelist(&mut self, node: &Node, l: i32, t: i32, w: i32, h: i32, vars: &[String]) {
        let caption = match node.inspect() {
            Some(s) => match s.detail {
                WidgetDetail::NativeList { text_resource_id, num_states, .. } => {
                    if !text_resource_id.is_empty() {
                        format!("{text_resource_id} ({num_states})")
                    } else {
                        format!("List ({num_states})")
                    }
                }
                _ => node.name(),
            },
            None => node.name(),
        };

        let _ = writeln!(
            self.svg,
            r##"      <rect x="{l}" y="{t}" width="{w}" height="{h}" rx="2" ry="2" fill="#F8FAFC" stroke="#475569" stroke-width="1"/>"##
        );
        // Subtle list row lines
        let step = 14;
        let mut y = t + step;
        while y < t + h - 4 {
            let _ = writeln!(
                self.svg,
                r##"      <line x1="{}" y1="{y}" x2="{}" y2="{y}" stroke="#CBD5E1" stroke-width="0.7"/>"##,
                l + 2,
                l + w - 2
            );
            y += step;
        }
        let max_chars = ((w - 8).max(4) / 6) as usize;
        if self.opts.show_labels && h >= 14 {
            let _ = writeln!(
                self.svg,
                r##"      <text x="{}" y="{}" fill="#1E293B" font-size="10">{}</text>"##,
                l + 4,
                t + 11,
                xml_escape(&truncate_str(&caption, max_chars))
            );
        }
        if self.opts.show_variables && !vars.is_empty() && h >= 26 {
            let _ = writeln!(
                self.svg,
                r##"      <text x="{}" y="{}" class="var-tag" fill="#475569">{}</text>"##,
                l + 4,
                t + h - 4,
                xml_escape(&truncate_str(&vars[0], max_chars))
            );
        }
    }

    fn draw_placeholder(
        &mut self,
        [l, t, w, h]: [i32; 4],
        kind: &str,
        name: &str,
        vars: &[String],
        accent: &str,
    ) {
        let _ = writeln!(
            self.svg,
            r##"      <rect x="{l}" y="{t}" width="{w}" height="{h}" rx="2" ry="2" fill="#F1F5F9" stroke="{accent}" stroke-width="1" stroke-dasharray="4,2"/>"##
        );
        if self.opts.show_labels && w >= 20 && h >= 14 {
            let max_chars = ((w - 6).max(4) / 6) as usize;
            let lbl = if name.is_empty() { kind } else { name };
            let _ = writeln!(
                self.svg,
                r##"      <text x="{:.1}" y="{:.1}" fill="#334155" font-size="9" text-anchor="middle">{}</text>"##,
                l as f64 + w as f64 / 2.0,
                t as f64 + h as f64 / 2.0 + 3.0,
                xml_escape(&truncate_str(lbl, max_chars))
            );
        }
        if self.opts.show_variables && !vars.is_empty() && h >= 28 {
            let max_chars = ((w - 6).max(4) / 6) as usize;
            let _ = writeln!(
                self.svg,
                r##"      <text x="{:.1}" y="{}" class="var-tag" fill="#475569" text-anchor="middle">{}</text>"##,
                l as f64 + w as f64 / 2.0,
                t + h - 4,
                xml_escape(&truncate_str(&vars[0], max_chars))
            );
        }
    }
}

// -------------------------------------------------------------------------------------------------
// Unit tests
// -------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Instant;

    const MODBUS_VDZ: &str =
        r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz";

    fn corpus_path(rel: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus")
            .join(rel)
    }

    fn assert_valid_svg(rendered: &RenderedPanel) {
        let doc = roxmltree::Document::parse(&rendered.svg)
            .unwrap_or_else(|e| panic!("invalid SVG XML for {}: {e}\n{}", rendered.panel, rendered.svg));
        let root = doc.root_element();
        assert_eq!(root.tag_name().name(), "svg");
        assert_eq!(root.attribute("width"), Some(rendered.width.to_string().as_str()));
        assert_eq!(root.attribute("height"), Some(rendered.height.to_string().as_str()));
        let obj_group = doc
            .descendants()
            .find(|n| n.attribute("id") == Some("panel-objects"))
            .expect("panel-objects group");
        if rendered.object_count > 0 {
            assert!(
                obj_group.children().any(|c| c.is_element()),
                "non-empty panel should contain rendered SVG elements"
            );
        }
    }

    #[test]
    fn renders_synthetic_panel_with_issues_and_grid() {
        let clip = crate::objects::Clip::parse(
            &crate::objects::tests_support::sample(),
            crate::objects::EMPTY_TAGS.to_vec(),
        )
        .unwrap();
        let opts = RenderOptions {
            width: Some(300),
            height: Some(200),
            show_labels: true,
            show_variables: true,
            show_grid: true,
            highlight_issues: true,
        };
        let (svg, count, issues) = render_nodes_to_svg(&clip.objects, None, 300, 200, "Synthetic", &opts);
        assert_eq!(count, 4); // Group + Rect + Text + Suelto
        // Rect03 [5,42,314,181] and Suelto [5,200,113,214] exceed 300x200 -> out_of_bounds
        assert!(issues.iter().any(|i| i.kind == "out_of_bounds" && i.object == "Suelto"));
        assert!(issues.iter().any(|i| i.kind == "out_of_bounds" && i.object == "Grupo01/Rect03"));
        let rp = RenderedPanel {
            target: "T1".into(),
            group: screens::BASE.into(),
            panel: "Synthetic".into(),
            width: 300,
            height: 200,
            object_count: count,
            svg,
            layout_issues: issues,
        };
        assert_valid_svg(&rp);
        assert!(rp.svg.contains(r#"id="panel-grid""#));
        assert!(rp.svg.contains(r#"id="layout-issues""#));
    }

    #[test]
    fn renders_compact_modbus_vdz_panels_fast() {
        let path = Path::new(MODBUS_VDZ);
        if !path.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(path).unwrap();
        let list = screens::list_screens(&mut cfb, 0, false);
        assert!(!list.is_empty());

        let opts = RenderOptions::default();
        let start = Instant::now();
        let mut rendered_any = 0usize;
        for scr in list.iter().take(5) {
            let r = render_panel_svg(&mut cfb, 0, Some(scr.group), &scr.path(), None, &opts).unwrap();
            assert_valid_svg(&r);
            assert!(r.width >= 100 && r.height >= 60, "unexpected size {}x{}", r.width, r.height);
            rendered_any += 1;
        }
        let elapsed_ms = start.elapsed().as_millis();
        assert!(rendered_any >= 1);
        // Also test render_vdz_panel_svg entry point
        let first = &list[0];
        let r_vdz = render_vdz_panel_svg(path, None, Some(first.group), &first.path(), None, &opts).unwrap();
        assert_valid_svg(&r_vdz);
        assert!(r_vdz.object_count > 0);
        eprintln!("Compact_Modbus: rendered {rendered_any} panels in {elapsed_ms} ms");
    }

    #[test]
    fn renders_mcp_alarmas_vdz() {
        let path = corpus_path("McpAlarmas.vdz");
        if !path.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&path).unwrap();
        let list = screens::list_screens(&mut cfb, 0, false);
        assert!(!list.is_empty());
        let opts = RenderOptions { show_grid: true, ..RenderOptions::default() };
        let r = render_vdz_panel_svg(&path, None, Some(list[0].group), &list[0].path(), None, &opts).unwrap();
        assert_valid_svg(&r);
        assert_eq!(r.group, list[0].group);
    }

    #[test]
    fn renders_analogicalarm_swxcf_widgets() {
        let path = corpus_path("analogicalarm/analogicalarm.SwxCF");
        if !path.is_file() {
            return;
        }
        let mut cfb = swx::open_swx(&path).unwrap();
        let list = screens::list_screens(&mut cfb, 0, false);
        assert!(!list.is_empty());
        let opts = RenderOptions::default();
        let r = render_panel_svg(&mut cfb, 0, Some(list[0].group), &list[0].path(), None, &opts).unwrap();
        assert_valid_svg(&r);
        assert!(r.object_count >= 3);
        // Verify BarGraph, Meter, and Arc are present in the rendered SVG
        assert!(r.svg.contains(r#"data-kind="BarGraph""#), "expected BarGraph in SVG");
        assert!(r.svg.contains(r#"data-kind="Meter""#), "expected Meter in SVG");
        assert!(r.svg.contains(r#"data-kind="Arc""#), "expected Arc in SVG");
    }

    #[test]
    fn detects_overlapping_interactive_controls() {
        let g = crate::objects::guid_bytes("{347CCED5-5E26-497A-A140-EA017D0272BA}").unwrap();
        let sw1 = Node::new_leaf(g, "Switch1", [20, 20, 80, 40], &crate::objects::EMPTY_EXTENSION, &[]).unwrap();
        let sw2 = Node::new_leaf(g, "Switch2", [50, 25, 80, 40], &crate::objects::EMPTY_EXTENSION, &[]).unwrap();
        let opts = RenderOptions::default();
        let (svg, count, issues) = render_nodes_to_svg(&[sw1, sw2], None, 320, 240, "OverlapTest", &opts);
        assert_eq!(count, 2);
        assert!(
            issues.iter().any(|i| i.kind == "overlap" && i.object == "Switch1" && i.detail.contains("Switch2")),
            "expected overlap issue, got: {issues:?}"
        );
        let rp = RenderedPanel {
            target: "T1".into(),
            group: screens::BASE.into(),
            panel: "OverlapTest".into(),
            width: 320,
            height: 240,
            object_count: count,
            svg,
            layout_issues: issues,
        };
        assert_valid_svg(&rp);
        assert!(rp.svg.contains(r#"id="layout-issues""#));
    }
}
