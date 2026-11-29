//! De los tipos del dominio (`NewObject`, `AnimationSpec`, `SwitchAction`) a objetos de Vijeo: lo que usan
//! panel_insert (crear) y panel_edit (animaciones, acciones y colores).
//!
//! Los colores del dominio son `RRGGBB` (como en un editor de imágenes); Vijeo guarda COLORREF `0x00BBGGRR`.

use vijeo_core::{
    AnimationKind, AnimationSpec, Arrows, BarDirection as DomainBarDirection, ColorPart, FillDirection, FontSize, HAlign, LampShape, NewObject,
    SwitchAction,
};

use super::action::{Action, Op};
use super::alarm_summary::{self, AlarmSummary};
use super::anim::{self, Animation, Kind, Use};
use super::arc::{self, Arc};
use super::bargraph::{self, bar_col, BarGraph};
use super::display::{self, Bound, DataDisplay, DisplaySpec};
use super::expr::Expr;
use super::hmi::{col, label_kind, ColorBlock, ColorLibrary, LabelInfo, LabelStorage, LanguageData, LanguageDataList, LanguageFont, Row, StateColors, Widget};
use super::lamp::{self, rm, Lamp, LampColors, LampLabels, LampSpec};
use super::meter::{self, meter_col, Meter};
use super::shapes::{self, paint, Blink, Color, Ellipse, Gradient, Line, Polygon, Polyline, RecShape, Rectangle, Text};
use super::switch::{ButtonSpec, Style, Switch};
use super::trend::{self, TrendChannel, TrendGraph};
use crate::objects::{guid_bytes, Node, EMPTY_EXTENSION};

pub const GUID_SWITCH: &str = "{347CCED5-5E26-497A-A140-EA017D0272BA}";

/// Lo que las acciones necesitan sacar del proyecto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    /// Paneles base («cambiar de panel»): su PanelID.
    Base,
    /// Ventanas emergentes (abrir y cerrar popup): su PanelID.
    Popup,
    /// Script de acción: su Java compilado (`crate::script`), a partir de la fuente normalizada.
    Script,
}

/// Referencias de las acciones: PanelID de un panel como texto (`P2` → `2`, `P10001` → `10001`) a partir de su nombre o
/// ruta, o el Java compilado de un script a partir de su fuente.
pub type PanelLookup<'a> = &'a dyn Fn(RefKind, &str) -> Result<String, String>;

/// `RRGGBB` → COLORREF; `none` (o `transparent`) → `None`.
pub fn color(s: &str) -> Result<Option<u32>, String> {
    let t = s.trim().trim_start_matches('#');
    if t.eq_ignore_ascii_case("none") || t.eq_ignore_ascii_case("transparent") {
        return Ok(None);
    }
    if t.len() != 6 || !t.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("color no válido «{s}»: se espera RRGGBB en hexadecimal (p. ej. 00FF00) o `none`"));
    }
    let v = u32::from_str_radix(t, 16).unwrap();
    let (r, g, b) = (v >> 16, (v >> 8) & 0xFF, v & 0xFF);
    Ok(Some(r | g << 8 | b << 16))
}

/// Color obligatorio (sin `none`).
fn solid(s: &str) -> Result<u32, String> {
    color(s)?.ok_or_else(|| format!("«{s}»: aquí no vale un color transparente"))
}

fn solid_or(s: &Option<String>, default: u32) -> Result<u32, String> {
    s.as_deref().map(solid).transpose().map(|c| c.unwrap_or(default))
}

/// Cara GP, ancho y alto de cada tamaño de fuente.
fn gp(size: FontSize) -> (u32, i32, i32) {
    match size {
        FontSize::Small => (9, 6, 10),
        FontSize::Medium => (10, 8, 13),
        FontSize::Large => (12, 13, 23),
    }
}

/// Fuente de las etiquetas de botones, lámparas y displays.
fn label_font(size: FontSize, bold: bool) -> LanguageFont {
    match size {
        FontSize::Medium => lamp::font_8x13(bold),
        _ => {
            let (face, w, h) = gp(size);
            LanguageFont::gp(face, w, h, bold)
        }
    }
}

fn halign(a: Option<HAlign>, default: u32) -> u32 {
    match a {
        None => default,
        Some(HAlign::Left) => 0,
        Some(HAlign::Center) => 1,
        Some(HAlign::Right) => 2,
    }
}

fn check_var(field: &str, v: &str) -> Result<(), String> {
    let v = v.trim();
    if v.is_empty() || v.contains(|c: char| c.is_whitespace() || "(){}$\"'".contains(c)) {
        return Err(format!("{field}: «{v}» no es un nombre de variable (Carpeta.Variable)"));
    }
    Ok(())
}

/// Variables de una acción (para comprobar que existen).
pub fn action_variables(a: &SwitchAction) -> Vec<&str> {
    use SwitchAction::*;
    match a {
        Set { variable } | Reset { variable } | Toggle { variable } | MomentaryOn { variable } | MomentaryOff { variable } => vec![variable],
        WordSet { variable, value } | WordAdd { variable, value } | WordSubtract { variable, value } => {
            if value.trim().parse::<f64>().is_ok() {
                vec![variable]
            } else {
                vec![variable, value]
            }
        }
        // Las variables de un script las comprueba el compilador.
        ChangePanel { .. } | PreviousPanel | OpenPopup { .. } | ClosePopup { .. } | Script { .. } => vec![],
    }
}

/// ¿Alguna acción necesita buscar paneles (los ids salen del XML)?
pub fn uses_panels(l: &[SwitchAction]) -> bool {
    l.iter().any(|a| matches!(a, SwitchAction::ChangePanel { .. } | SwitchAction::OpenPopup { .. } | SwitchAction::ClosePopup { .. }))
}

/// Fuentes de los scripts de unas acciones, normalizadas como las guarda Vijeo (`\r\n`).
pub fn scripts(l: &[SwitchAction]) -> Vec<String> {
    l.iter().filter_map(|a| if let SwitchAction::Script { script } = a { Some(crate::script::normalize(script)) } else { None }).collect()
}

/// Coordenada de un popup: constante entera (`PopupPanelPosX="20"` en los ejemplos). Su `compiled2` en los ejemplos
/// es el contexto de la acción anterior; Vijeo lo acepta vacío.
fn popup_coord(v: i32) -> Expr {
    Expr::constant(&v.to_string(), "")
}

/// Variables que usa un objeto nuevo.
pub fn object_variables(o: &NewObject) -> Vec<&str> {
    let mut v: Vec<&str> = Vec::new();
    match o {
        NewObject::Switch { on_touch, on_release, while_pressed, lamp, interlock, .. } => {
            for a in on_touch.iter().chain(on_release).chain(while_pressed) {
                v.extend(action_variables(a));
            }
            v.extend(lamp.as_deref());
            v.extend(interlock.as_deref());
        }
        NewObject::Lamp { variable, .. } | NewObject::StringDisplay { variable, .. } => v.push(variable),
        NewObject::NumericDisplay { variable, min, max, .. }
        | NewObject::BarGraph { variable, min, max, .. }
        | NewObject::Meter { variable, min, max, .. } => {
            v.push(variable);
            for b in [min, max].into_iter().flatten() {
                if b.trim().parse::<f64>().is_err() {
                    v.push(b);
                }
            }
        }
        NewObject::TrendGraph { channels, .. } => {
            for ch in channels {
                v.push(&ch.variable);
            }
        }
        _ => {}
    }
    v
}

pub fn animation_variables(a: &AnimationSpec) -> &str {
    match a {
        AnimationSpec::Visibility { variable, .. }
        | AnimationSpec::Blink { variable, .. }
        | AnimationSpec::Color { variable, .. }
        | AnimationSpec::Fill { variable, .. }
        | AnimationSpec::Position { variable, .. } => variable,
    }
}

fn word_operand(dest: &str, value: &str) -> Expr {
    let v = value.trim();
    if v.parse::<f64>().is_ok() {
        Expr::constant(v, &format!("TagDB.{dest}"))
    } else {
        Expr::int_value(v)
    }
}

/// Acción del dominio → acción de Vijeo.
pub fn op(a: &SwitchAction, panels: PanelLookup) -> Result<Op, String> {
    use SwitchAction::*;
    for v in action_variables(a) {
        check_var("acción", v)?;
    }
    Ok(match a {
        Set { variable } => Op::BitSet(Expr::bit_dest(variable.trim())),
        Reset { variable } => Op::BitReset(Expr::bit_dest(variable.trim())),
        Toggle { variable } => Op::BitToggle(Expr::bit_dest(variable.trim())),
        MomentaryOn { variable } => Op::BitMomentaryOn(Expr::bit_dest(variable.trim())),
        MomentaryOff { variable } => Op::BitMomentaryOff(Expr::bit_dest(variable.trim())),
        WordSet { variable, value } => Op::WordSet { dest: Expr::word_dest(variable.trim()), value: word_operand(variable.trim(), value) },
        WordAdd { variable, value } => Op::WordAdd { dest: Expr::word_dest(variable.trim()), value: word_operand(variable.trim(), value) },
        WordSubtract { variable, value } => {
            Op::WordSubtract { dest: Expr::word_dest(variable.trim()), value: word_operand(variable.trim(), value) }
        }
        ChangePanel { panel } => Op::ChangePanel(panels(RefKind::Base, panel)?),
        PreviousPanel => Op::PreviousPanel,
        OpenPopup { popup, x, y } => {
            let target = panels(RefKind::Popup, popup)?;
            match (x, y) {
                (Some(x), Some(y)) => Op::PopupOpen { x: popup_coord(*x), y: popup_coord(*y), target },
                (None, None) => Op::PopupOpenCentered(target),
                _ => return Err("open_popup: indica `x` e `y` (las dos) o ninguna (centrado)".into()),
            }
        }
        // «-1» (cerrar el popup en el que está el botón) da el error 2010 en un panel base, que es donde trabajan
        // panel_insert y panel_edit: sólo se cierra un popup por su nombre.
        ClosePopup { popup } => Op::PopupClose(panels(RefKind::Popup, popup)?),
        Script { script } => {
            let source = crate::script::normalize(script);
            if source.trim().is_empty() {
                return Err("script: el script está vacío".into());
            }
            let compiled = panels(RefKind::Script, &source)?;
            Op::Script { source, compiled }
        }
    })
}

fn ops(l: &[SwitchAction], panels: PanelLookup) -> Result<Vec<Op>, String> {
    l.iter().map(|a| op(a, panels)).collect()
}

/// Tamaño por defecto de cada tipo (ancho, alto).
fn default_size(o: &NewObject) -> (i32, i32) {
    match o {
        NewObject::Switch { .. } => (58, 18),
        NewObject::Lamp { .. } => (40, 20),
        NewObject::NumericDisplay { .. } => (60, 20),
        NewObject::StringDisplay { .. } => (100, 20),
        NewObject::Text { text, font, .. } => {
            let (_, cw, ch) = gp(*font);
            let lines: Vec<&str> = text.split('\n').collect();
            let chars = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1).max(1) as i32;
            (chars * cw + 4, lines.len() as i32 * ch + 4)
        }
        NewObject::Rectangle { .. } => (60, 40),
        NewObject::Ellipse { .. } => (30, 30),
        NewObject::Line { .. } => (1, 1),
        NewObject::BarGraph { direction, .. } => match direction {
            DomainBarDirection::Left | DomainBarDirection::Right => (200, 60),
            DomainBarDirection::Up | DomainBarDirection::Down => (60, 160),
        },
        NewObject::Meter { .. } => (160, 160),
        NewObject::Arc { .. } => (80, 80),
        NewObject::Polyline { .. } | NewObject::Polygon { .. } => (1, 1),
        NewObject::TrendGraph { .. } => (400, 240),
        NewObject::AlarmSummary { .. } => (400, 200),
    }
}

fn leaf(guid: &str, name: &str, rect: [i32; 4], data: &[u8]) -> Result<Node, String> {
    Node::new_leaf(guid_bytes(guid)?, name, rect, &EMPTY_EXTENSION, data)
}

fn analog_range_expr(val: Option<&str>, default: &str, float: bool) -> Result<Expr, String> {
    let s = val.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(default);
    if s.parse::<f64>().is_ok() {
        Ok(Expr::constant(s, ""))
    } else {
        check_var("límite", s)?;
        Ok(if float { Expr::float_value(s) } else { Expr::int_value(s) })
    }
}

fn gauge_labels_clipboard() -> LabelStorage {
    LabelStorage {
        kind: label_kind::AUTO,
        numeric: 0,
        halign: 1,
        valign: 1,
        numeric_font: None,
        labels: vec![LabelInfo {
            string_id: 0,
            texts: Some(LanguageDataList {
                items: vec![LanguageData {
                    language: "Language1".into(),
                    text: String::new(),
                    text_null: true,
                    base_font: LanguageFont::modern_8x13(),
                    font: Some(LanguageFont::modern_6x10()),
                    tail_a: 1,
                    tail_b: 0,
                }],
            }),
        }],
        text_library: None,
        font_library: None,
    }
}

fn gauge_scale_expr() -> Expr {
    Expr {
        raw: "1".into(),
        compiled: String::new(),
        compiled2: String::new(),
        kind: 0xFFFF,
        l24: 0x40,
        l28: 5,
        l2c: 0x20,
        lists: Default::default(),
        l30: 0x20,
        flags: 6,
        placeholders: Vec::new(),
    }
}

fn gauge_colors(v28: u32, plate: u32, scale: u32, frame: u32, indicator: u32) -> ColorBlock {
    const BLINK_COL: u32 = 0x200;
    const ALARM_BG: u32 = 0x0000_80FF;
    let rows = vec![
        Row {
            row: 1,
            cells: vec![
                (BLINK_COL, Widget::Blink(0)),
                (bar_col::PLATE_COLOR, Widget::Color(plate)),
                (bar_col::SCALE_COLOR, Widget::Color(scale)),
                (bar_col::BACK_COLOR, Widget::Color(ALARM_BG)),
                (bar_col::FRAME_COLOR, Widget::Color(frame)),
                (bar_col::BORDER_COLOR, Widget::Color(0x00B0_B0B0)),
                (bar_col::TEXT_COLOR, Widget::Color(0x00FF_FFFF)),
                (bar_col::BAR_COLOR, Widget::Color(indicator)),
            ],
        },
        Row { row: 2, cells: vec![(BLINK_COL, Widget::Blink(0)), (bar_col::BACK_COLOR, Widget::Color(ALARM_BG))] },
        Row {
            row: 3,
            cells: vec![
                (BLINK_COL, Widget::Blink(0)),
                (bar_col::BACK_COLOR, Widget::Color(ALARM_BG)),
                (bar_col::BAR_COLOR, Widget::Color(0x00FF_00FF)),
            ],
        },
        Row {
            row: 4,
            cells: vec![
                (BLINK_COL, Widget::Blink(0)),
                (bar_col::BACK_COLOR, Widget::Color(ALARM_BG)),
                (bar_col::BAR_COLOR, Widget::Color(0x0080_0080)),
            ],
        },
        Row {
            row: 5,
            cells: vec![
                (BLINK_COL, Widget::Blink(0)),
                (bar_col::BACK_COLOR, Widget::Color(ALARM_BG)),
                (bar_col::BAR_COLOR, Widget::Color(0x0000_FFFF)),
            ],
        },
        Row {
            row: 6,
            cells: vec![
                (BLINK_COL, Widget::Blink(0)),
                (bar_col::BACK_COLOR, Widget::Color(ALARM_BG)),
                (bar_col::BAR_COLOR, Widget::Color(0x0000_FF00)),
            ],
        },
        Row { row: 7, cells: vec![(BLINK_COL, Widget::Blink(0)), (bar_col::BACK_COLOR, Widget::Color(ALARM_BG))] },
    ];
    ColorBlock {
        resource: String::new(),
        flag_c: 0,
        flag_d: 0,
        library: Some(ColorLibrary { name: String::new(), v28, rows, states: Vec::new() }),
    }
}

fn check_points(kind: &str, points: &[(f64, f64)], min_len: usize) -> Result<(), String> {
    if points.len() < min_len {
        return Err(format!("{kind}: se necesitan al menos {min_len} puntos (recibidos {})", points.len()));
    }
    if points.iter().any(|&(x, y)| !x.is_finite() || !y.is_finite()) {
        return Err(format!("{kind}: todos los puntos deben ser coordenadas finitas"));
    }
    Ok(())
}

fn map_arrows(arrows: Option<Arrows>) -> shapes::Arrows {
    match arrows {
        None | Some(Arrows::None) => shapes::Arrows::None,
        Some(Arrows::Start) => shapes::Arrows::Start,
        Some(Arrows::End) => shapes::Arrows::End,
        Some(Arrows::Both) => shapes::Arrows::Both,
    }
}

/// Objeto nuevo en (`x`, `y`). `name`: nombre del objeto (Vijeo cambia los repetidos). `visibility` va dentro del
/// botón; en el resto la pone quien llama como animación.
#[allow(clippy::too_many_arguments)]
pub fn new_object(
    o: &NewObject,
    name: &str,
    x: i32,
    y: i32,
    width: Option<i32>,
    height: Option<i32>,
    visibility: Option<&str>,
    panels: PanelLookup,
) -> Result<Node, String> {
    let (dw, dh) = default_size(o);
    let (w, h) = (width.unwrap_or(dw), height.unwrap_or(dh));
    if !matches!(o, NewObject::Line { .. } | NewObject::Polyline { .. } | NewObject::Polygon { .. }) && (w < 2 || h < 2) {
        return Err(format!("tamaño no válido: {w}×{h}"));
    }
    let rect = [x, y, w, h];
    match o {
        NewObject::Switch {
            label,
            on_touch,
            on_release,
            while_pressed,
            lamp,
            interlock,
            on_color,
            off_color,
            text_color,
            font,
            bold,
            style,
            buzzer,
        } => {
            for v in lamp.iter().chain(interlock).map(|s| s.as_str()).chain(visibility) {
                check_var("variable", v)?;
            }
            let text = solid_or(text_color, 0x696462)?;
            let on = StateColors { text, ..StateColors::standard(solid_or(on_color, 0x00FF00)?) };
            let off = StateColors { text, ..StateColors::standard(solid_or(off_color, 0xC0C0C0)?) };
            let style = style.as_deref().unwrap_or("Square03");
            if style.is_empty() || style.contains(['\\', '/', '.']) {
                return Err(format!("estilo no válido «{style}»"));
            }
            let spec = ButtonSpec {
                label: (!label.is_empty()).then_some(label.as_str()),
                font: Some(label_font(*font, *bold)),
                on_touch: ops(on_touch, panels)?,
                on_release: ops(on_release, panels)?,
                while_pressed: ops(while_pressed, panels)?,
                lamp: lamp.as_deref().map(str::trim),
                interlock: interlock.as_deref().map(str::trim),
                visibility: visibility.map(str::trim),
                colors: ColorBlock::own(on, off),
                style,
                buzzer: *buzzer,
            };
            leaf(GUID_SWITCH, name, rect, &Switch::button(&spec).to_bytes())
        }
        NewObject::Lamp { variable, label, on_label, off_label, on_color, off_color, text_color, font, bold, shape } => {
            check_var("variable", variable)?;
            let text = solid_or(text_color, 0)?;
            let st = |fore| LampColors { text, ..LampColors::fill(fore) };
            let labels = match (label, on_label, off_label) {
                (None, None, None) => LampLabels::None,
                (Some(t), None, None) => LampLabels::Static(t),
                (None, on, off) => LampLabels::PerState(vec![off.as_deref().unwrap_or(""), on.as_deref().unwrap_or("")]),
                _ => return Err("indica `label` o bien `on_label`/`off_label`, no los dos".into()),
            };
            let style = match shape {
                LampShape::BlankArea => lamp::STYLE_BLANK_AREA,
                LampShape::Square => lamp::STYLE_SQUARE70,
                LampShape::Round => lamp::STYLE_ROUND04,
            };
            if *shape == LampShape::Round && !matches!(labels, LampLabels::None) {
                return Err("la lámpara redonda no lleva texto".into());
            }
            let mut spec = LampSpec::bool(variable.trim());
            spec.states = vec![st(solid_or(off_color, 0xC0C0C0)?), st(solid_or(on_color, 0x00FF00)?)];
            spec.labels = labels;
            spec.font = label_font(*font, *bold);
            spec.style = style;
            let guid = crate::objects::guid_str(&lamp::LAMP_CLSID);
            leaf(&guid, name, rect, &Lamp::new_bool(&spec).to_bytes())
        }
        NewObject::NumericDisplay { variable, float, digits, decimals, input, min, max, plate_color, text_color, font, bold, align } => {
            check_var("variable", variable)?;
            let mut s = DisplaySpec::new(variable.trim());
            s.input = *input;
            fn bound(b: &str) -> Result<Bound<'_>, String> {
                let b = b.trim();
                if b.parse::<f64>().is_ok() {
                    Ok(Bound::Const(b))
                } else {
                    check_var("límite", b)?;
                    Ok(Bound::Var(b))
                }
            }
            s.range = match (min, max) {
                (None, None) => None,
                (Some(a), Some(b)) if *input => Some((bound(a)?, bound(b)?)),
                (Some(_), Some(_)) => return Err("`min` y `max` sólo valen con `input`".into()),
                _ => return Err("indica `min` y `max` juntos".into()),
            };
            display_style(&mut s, plate_color, text_color, *font, *bold, *align)?;
            let d = DataDisplay::numeric(&s, *float, digits.unwrap_or(5), decimals.unwrap_or(if *float { 2 } else { 0 }));
            leaf(&crate::objects::guid_str(&display::DD_CLSID), name, rect, &d.to_bytes())
        }
        NewObject::StringDisplay { variable, length, input, plate_color, text_color, font, bold, align } => {
            check_var("variable", variable)?;
            let mut s = DisplaySpec::new(variable.trim());
            s.input = *input;
            display_style(&mut s, plate_color, text_color, *font, *bold, *align)?;
            let n = length.unwrap_or(10);
            if !(1..=300).contains(&n) {
                return Err("`length` va de 1 a 300".into());
            }
            leaf(&crate::objects::guid_str(&display::DD_CLSID), name, rect, &DataDisplay::string(&s, n).to_bytes())
        }
        NewObject::Text { text, color: c, background, border, font, bold, align } => {
            if text.is_empty() {
                return Err("el texto está vacío".into());
            }
            let mut t = Text::default_text(text);
            t.text_color = Color(solid_or(c, 0)?);
            (t.back_color, t.back_trans) = paint(background.as_deref().map(color).transpose()?.flatten().map(Color));
            if let Some(b) = border.as_deref().map(color).transpose()?.flatten() {
                (t.line_color, t.line_trans) = (Color(b), 0);
            }
            t.h_align = halign(*align, 0) as u16;
            if let Some(f) = t.font_mut() {
                *f = shapes::Font::gp(gp(*font).0, *bold);
            }
            leaf(shapes::GUID_TEXT, name, rect, &t.write())
        }
        NewObject::Rectangle { fill, line, line_width, corner } => {
            let mut r = Rectangle::default_rectangle(w, h);
            set_fill_line(&mut r.fore_color, &mut r.fore_trans, fill)?;
            set_fill_line(&mut r.line_color, &mut r.line_trans, line)?;
            if let Some(lw) = line_width {
                r.line_width = *lw as f64;
            }
            match corner {
                Some(0) => r.shape = RecShape::Normal,
                Some(px) => r.set_corner_px(*px as i32, w, h),
                None => {}
            }
            leaf(shapes::GUID_RECTANGLE, name, rect, &r.write())
        }
        NewObject::Ellipse { fill, line, line_width } => {
            let mut e = Ellipse::default_ellipse();
            set_fill_line(&mut e.fore_color, &mut e.fore_trans, fill)?;
            set_fill_line(&mut e.line_color, &mut e.line_trans, line)?;
            if let Some(lw) = line_width {
                e.line_width = *lw as f64;
            }
            leaf(shapes::GUID_ELLIPSE, name, rect, &e.write())
        }
        NewObject::Line { end_x, end_y, color: c, width: lw, arrows } => {
            if width.is_some() || height.is_some() {
                return Err("una línea va de (x, y) a (end_x, end_y): sin `width` ni `height`".into());
            }
            let mut l = Line::default_line(x, y, *end_x, *end_y);
            l.line_color = Color(solid_or(c, 0x319400)?);
            if let Some(lw) = lw {
                l.line_width = *lw as f64;
            }
            l.arrows = map_arrows(*arrows);
            let b = l.bounds();
            leaf(shapes::GUID_LINE, name, [b[0], b[1], b[2] - b[0] + 1, b[3] - b[1] + 1], &l.write())
        }
        NewObject::BarGraph {
            variable,
            float,
            min,
            max,
            direction,
            fill_color,
            back_color,
            line_color,
            scale_color,
            major_divisions,
            minor_divisions,
            bar_width_pct,
            alarm_low,
            alarm_high,
            style_name,
        } => {
            check_var("variable", variable)?;
            let var_name = variable.trim();
            let var_expr = if *float { Expr::float_value(var_name) } else { Expr::int_value(var_name) };
            let min_expr = analog_range_expr(min.as_deref(), "0", *float)?;
            let max_expr = analog_range_expr(max.as_deref(), "100", *float)?;
            let dir = match direction {
                DomainBarDirection::Left => bargraph::BarDirection::Left.to_u16(),
                DomainBarDirection::Right => bargraph::BarDirection::Right.to_u16(),
                DomainBarDirection::Up => bargraph::BarDirection::Up.to_u16(),
                DomainBarDirection::Down => bargraph::BarDirection::Down.to_u16(),
            };
            let style = style_name.as_deref().unwrap_or("BarGraph_0001").trim();
            if style.is_empty() || style.contains(['\\', '/', '.']) {
                return Err(format!("estilo no válido «{style}»"));
            }
            let bar_c = solid_or(fill_color, 0x00FF_0000)?;
            let plate_c = solid_or(back_color, 0x00FF_FFFF)?;
            let frame_c = solid_or(line_color, 0x0070_7070)?;
            let scale_c = solid_or(scale_color, 0x0000_0000)?;
            let bg = BarGraph {
                version: 3,
                save_flags: 9,
                style_flags: 0xEC,
                reserved_hdr: 0,
                variable: var_expr,
                min_expr,
                max_expr,
                direction: dir,
                bar_style: 3,
                display_mode: 1,
                major_divisions: major_divisions.unwrap_or(10),
                bar_width_pct: bar_width_pct.unwrap_or(70),
                minor_divisions: minor_divisions.unwrap_or(1),
                scale_flags: 0,
                alarm_mode: 2,
                alarm_low: alarm_low.unwrap_or(50),
                alarm_low_flag: 1,
                alarm_high: alarm_high.unwrap_or(50),
                alarm_high_flag: 1,
                scale_extra: [0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0x08, 0x7B, 0, 0],
                labels: gauge_labels_clipboard(),
                post_label: [5, 5, 3, 0, 0, 3, 0, 0, 0, 2],
                scale_expr: gauge_scale_expr(),
                aux_bstr: String::new(),
                colors: gauge_colors(4, plate_c, scale_c, frame_c, bar_c),
                security_group: String::new(),
                style_name: style.to_owned(),
            };
            leaf(bargraph::GUID_BAR_GRAPH, name, rect, &bg.write())
        }
        NewObject::Meter {
            variable,
            float,
            min,
            max,
            start_angle,
            end_angle,
            major_divisions,
            minor_divisions,
            needle_color,
            scale_color,
            back_color,
            frame_color,
            style_name,
        } => {
            check_var("variable", variable)?;
            let var_name = variable.trim();
            let var_expr = if *float { Expr::float_value(var_name) } else { Expr::int_value(var_name) };
            let min_expr = analog_range_expr(min.as_deref(), "0", *float)?;
            let max_expr = analog_range_expr(max.as_deref(), "100", *float)?;
            let style = style_name.as_deref().unwrap_or("Meter_0002").trim();
            if style.is_empty() || style.contains(['\\', '/', '.']) {
                return Err(format!("estilo no válido «{style}»"));
            }
            let needle_c = solid_or(needle_color, 0x00FF_0000)?;
            let scale_c = solid_or(scale_color, 0x0000_0000)?;
            let plate_c = solid_or(back_color, 0x00FF_FFFF)?;
            let frame_c = solid_or(frame_color, 0x0070_7070)?;
            let center_x = x as f32 + (w as f32 - 1.0) / 2.0;
            let center_y = y as f32 + (h as f32 - 1.0) / 2.0;
            let radius = (w.min(h) as f32 * 0.30).max(8.0);
            let m = Meter {
                version: 3,
                save_flags: 9,
                header_flag: 0,
                variable: var_expr,
                var_flag: 0x0E,
                min_expr,
                max_expr,
                meter_flags: 0x0F,
                direction: 1,
                start_angle: start_angle.unwrap_or(225),
                end_angle: end_angle.unwrap_or(315),
                major_divisions: major_divisions.unwrap_or(10),
                minor_divisions: minor_divisions.unwrap_or(30),
                needle_style: 1,
                scale_style: 2,
                needle_length_pct: 50,
                needle_flags: 1,
                radius,
                center_x,
                center_y,
                scale_extra: [1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0x08, 0x7B, 0, 0],
                labels: gauge_labels_clipboard(),
                post_label: [1, 1, 5, 7, 0, 3, 0, 0],
                scale_expr: gauge_scale_expr(),
                aux_bstr: String::new(),
                colors: gauge_colors(2, plate_c, scale_c, frame_c, needle_c),
                security_group: String::new(),
                style_name: style.to_owned(),
            };
            let _ = meter_col::NEEDLE_COLOR;
            leaf(meter::GUID_METER, name, rect, &m.write())
        }
        NewObject::Arc { start_angle, end_angle, line_color, back_color, line_width, line_style } => {
            let mut a = Arc::default_arc();
            if let Some(deg) = start_angle {
                if !deg.is_finite() {
                    return Err("arc: `start_angle` debe ser finito".into());
                }
                a.start_angle = deg.to_radians();
            }
            if let Some(deg) = end_angle {
                if !deg.is_finite() {
                    return Err("arc: `end_angle` debe ser finito".into());
                }
                a.end_angle = deg.to_radians();
            }
            a.line_color = Color(solid_or(line_color, Color::WHITE.0)?);
            a.back_color = Color(solid_or(back_color, Color::BLACK.0)?);
            if let Some(lw) = line_width {
                if !lw.is_finite() || *lw < 0.0 {
                    return Err("arc: `line_width` debe ser un número finito ≥ 0".into());
                }
                a.line_width = *lw;
            }
            if let Some(ls) = line_style {
                a.line_style = *ls;
            }
            leaf(arc::GUID_ARC, name, rect, &a.write())
        }
        NewObject::Polyline { points, line_color, back_color, line_width, line_style, arrows } => {
            if width.is_some() || height.is_some() {
                return Err("una polilínea se define por `points`: sin `width` ni `height`".into());
            }
            check_points("polyline", points, 2)?;
            let lw = line_width.unwrap_or(2.0);
            if !lw.is_finite() || lw < 0.0 {
                return Err("polyline: `line_width` debe ser un número finito ≥ 0".into());
            }
            let p = Polyline {
                version: 3,
                line_color: Color(solid_or(line_color, 0x0031_9400)?),
                back_color: Color(solid_or(back_color, Color::BLACK.0)?),
                line_blink: Blink::None,
                back_blink: Blink::None,
                line_width: lw,
                line_style: line_style.unwrap_or(0),
                back_trans: 0,
                line_trans: 0,
                arrows: map_arrows(*arrows),
                points: points.clone(),
                reserved: 0,
                shading: Some(0),
            };
            let b = p.bounds().unwrap();
            leaf(shapes::GUID_POLYLINE, name, [b[0], b[1], (b[2] - b[0] + 1).max(1), (b[3] - b[1] + 1).max(1)], &p.write())
        }
        NewObject::Polygon { points, fill_color, line_color, back_color, line_width, line_style, pattern } => {
            if width.is_some() || height.is_some() {
                return Err("un polígono se define por `points`: sin `width` ni `height`".into());
            }
            check_points("polygon", points, 3)?;
            let lw = line_width.unwrap_or(2.0);
            if !lw.is_finite() || lw < 0.0 {
                return Err("polygon: `line_width` debe ser un número finito ≥ 0".into());
            }
            let mut p = Polygon {
                version: 3,
                fore_color: Color(0x00A4_A09F),
                line_color: Color(0x0030_9500),
                back_color: Color(solid_or(back_color, Color::BLACK.0)?),
                fore_blink: Blink::None,
                line_blink: Blink::None,
                back_blink: Blink::None,
                line_width: lw,
                line_style: line_style.unwrap_or(0),
                pattern: pattern.unwrap_or(1),
                back_trans: 0,
                fore_trans: 0,
                line_trans: 0,
                points: points.clone(),
                reserved: 0,
                fore_gradient: Some(Gradient::plain(0x02FF_0000)),
                line_gradient: Some(Gradient::plain(0x02FF_FFFF)),
            };
            set_fill_line(&mut p.fore_color, &mut p.fore_trans, fill_color)?;
            set_fill_line(&mut p.line_color, &mut p.line_trans, line_color)?;
            let b = p.bounds().unwrap();
            leaf(shapes::GUID_POLYGON, name, [b[0], b[1], (b[2] - b[0] + 1).max(1), (b[3] - b[1] + 1).max(1)], &p.write())
        }
        NewObject::TrendGraph { channels, min, max, num_samples, scroll, plate_color, border_color, description } => {
            if channels.is_empty() || channels.len() > trend::CHANNEL_COUNT {
                return Err(format!(
                    "trend_graph: indica entre 1 y {} canales (recibidos {})",
                    trend::CHANNEL_COUNT,
                    channels.len()
                ));
            }
            let range_min = min.unwrap_or(0.0);
            let range_max = max.unwrap_or(100.0);
            if !range_min.is_finite() || !range_max.is_finite() || range_min >= range_max {
                return Err("trend_graph: `min` y `max` deben ser finitos con `min < max`".into());
            }
            let samples = num_samples.unwrap_or(480);
            if samples < 2 {
                return Err("trend_graph: `num_samples` debe ser al menos 2".into());
            }
            let scr = scroll.unwrap_or(10);
            if scr < 1 {
                return Err("trend_graph: `scroll` debe ser al menos 1".into());
            }
            let mut tg = TrendGraph::default_trend(w, h);
            if let Some(desc) = description {
                tg.description = desc.clone();
            }
            tg.plate_color = Color(solid_or(plate_color, Color::BLACK.0)?);
            tg.border_color = Color(solid_or(border_color, Color::WHITE.0)?);
            tg.num_samples = samples;
            tg.scroll = scr;
            tg.value_range_from = range_min;
            tg.value_range_to = range_max;
            tg.display_range_min = range_min;
            tg.display_range_max = range_max;
            for (i, ch) in channels.iter().enumerate() {
                check_var(&format!("channels[{i}].variable"), &ch.variable)?;
                let line_c = solid_or(&ch.color, trend::DEFAULT_CHANNEL_COLORS[i])?;
                let lw = ch.line_width.unwrap_or(1.0);
                if !lw.is_finite() || lw < 0.0 {
                    return Err(format!("trend_graph: channels[{i}].line_width debe ser un número finito ≥ 0"));
                }
                let ch_min = ch.min.unwrap_or(range_min);
                let ch_max = ch.max.unwrap_or(range_max);
                if !ch_min.is_finite() || !ch_max.is_finite() || ch_min >= ch_max {
                    return Err(format!("trend_graph: channels[{i}] `min` y `max` deben ser finitos con `min < max`"));
                }
                tg.channels[i] = TrendChannel::active(ch.variable.trim(), Color(line_c), lw, ch_min, ch_max);
            }
            leaf(trend::GUID_TREND_GRAPH, name, rect, &tg.write())
        }
        NewObject::AlarmSummary {
            alarm_group,
            show_buttons,
            show_column_titles,
            double_line,
            back_color,
            title_text_color,
            title_back_color,
            active_back_color,
            unack_back_color,
            font,
            bold,
        } => {
            let grp = alarm_group.as_deref().map(str::trim).unwrap_or("");
            let mut a = AlarmSummary::default_alarm_summary(grp, label_font(*font, *bold));
            a.show_buttons = u16::from(*show_buttons);
            a.column_title.show = u32::from(*show_column_titles);
            a.display_mode = u32::from(*double_line);
            a.back_color = Color(solid_or(back_color, Color::WHITE.0)?);
            a.column_title.text_color = Color(solid_or(title_text_color, Color::WHITE.0)?);
            a.column_title.back_color = Color(solid_or(title_back_color, Color::BLACK.0)?);
            a.active_color.back_color = Color(solid_or(active_back_color, 0x00C0_C0C0)?);
            a.unack_color.back_color = Color(solid_or(unack_back_color, 0x0001_FF01)?);
            leaf(alarm_summary::GUID_ALARM_SUMMARY, name, rect, &a.write())
        }
    }
}

fn display_style(
    s: &mut DisplaySpec,
    plate: &Option<String>,
    text: &Option<String>,
    font: FontSize,
    bold: bool,
    align: Option<HAlign>,
) -> Result<(), String> {
    s.colors.plate = solid_or(plate, s.colors.plate)?;
    s.colors.text = solid_or(text, s.colors.text)?;
    s.font = label_font(font, bold);
    s.halign = halign(align, 1);
    Ok(())
}

fn set_fill_line(c: &mut Color, trans: &mut u32, v: &Option<String>) -> Result<(), String> {
    if let Some(v) = v {
        (*c, *trans) = paint(color(v)?.map(Color));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// Animaciones
// ---------------------------------------------------------------------------------------------------------

fn kind_of(k: AnimationKind) -> Kind {
    match k {
        AnimationKind::Visibility => Kind::Visibility,
        AnimationKind::Color => Kind::Color,
        AnimationKind::Fill => Kind::Fill,
        AnimationKind::Position => Kind::Position,
        AnimationKind::Size => Kind::Size,
        AnimationKind::Rotate => Kind::Rotate,
        AnimationKind::Value => Kind::Value,
    }
}

/// Animaciones actuales de un objeto (vacías si no tiene extensión).
pub fn animations_of(n: &Node) -> Result<Vec<Animation>, String> {
    match n.extension() {
        Some(e) => anim::parse_ext(e),
        None => Ok(Vec::new()),
    }
}

/// Aplica `specs` sobre las animaciones del objeto: cada una sustituye a la de su clase; `visibility` y `blink`
/// cambian cada una su parte de la animación de visibilidad.
pub fn animate(n: &mut Node, specs: &[AnimationSpec]) -> Result<Vec<String>, String> {
    if n.is_group() {
        return Err("los grupos no se animan: anima sus objetos".into());
    }
    let mut list = animations_of(n)?;
    let mut done = Vec::new();
    for s in specs {
        let var = animation_variables(s).trim();
        check_var("animación", var)?;
        match s {
            AnimationSpec::Visibility { invert, .. } | AnimationSpec::Blink { fast: invert, .. } => {
                let mut v = match list.iter().find_map(|a| if let Animation::Visibility(v) = a { Some(v.clone()) } else { None }) {
                    Some(v) => v,
                    None => {
                        let mut v = anim::Visibility::when(anim::Expr::unused_cond());
                        v.visible = false;
                        v
                    }
                };
                if matches!(s, AnimationSpec::Visibility { .. }) {
                    let w = anim::Visibility::by_var(var, *invert);
                    (v.visible, v.visible_expr) = (w.visible, w.visible_expr);
                    done.push(format!("visible con {}{var}", if *invert { "!" } else { "" }));
                } else {
                    v = v.with_blink(anim::Expr::var(var, Use::Cond), *invert);
                    done.push(format!("parpadea con {var}"));
                }
                anim::set(&mut list, Animation::Visibility(v));
            }
            AnimationSpec::Color { on_color, off_color, part, .. } => {
                let t = anim::ColorTarget::discrete(var, color(off_color)?, color(on_color)?);
                let c = match part {
                    ColorPart::Fill => anim::Color::new(Some(t), None, None),
                    ColorPart::Background => anim::Color::new(None, Some(t), None),
                    ColorPart::Line => anim::Color::new(None, None, Some(t)),
                };
                anim::set(&mut list, Animation::Color(c));
                done.push(format!("color según {var}"));
            }
            AnimationSpec::Fill { min, max, direction, .. } => {
                if min == max {
                    return Err("relleno: `min` y `max` no pueden ser iguales".into());
                }
                let f = anim::Fill::by_var(anim::Expr::var(var, Use::Int), *direction == FillDirection::Up, *min, *max);
                anim::set(&mut list, Animation::Fill(f));
                done.push(format!("relleno según {var}"));
            }
            AnimationSpec::Position { min, max, dx, dy, .. } => {
                if min == max || (*dx == 0 && *dy == 0) {
                    return Err("posición: hace falta `min` ≠ `max` y algún desplazamiento (`dx`, `dy`)".into());
                }
                let axis = |d: i32| {
                    if d == 0 {
                        anim::PosAxis::off()
                    } else {
                        anim::PosAxis::by_var(anim::Expr::var(var, Use::Int), *min, *max, 0.0, d as f64)
                    }
                };
                anim::set(&mut list, Animation::Position(anim::Position::new(axis(*dy), axis(*dx))));
                done.push(format!("posición según {var}"));
            }
        }
    }
    n.set_extension(&anim::write_ext(&list)?)?;
    Ok(done)
}

/// Quita animaciones (todas sin `kinds`). Devuelve cuántas quitó.
pub fn remove_animations(n: &mut Node, kinds: &[AnimationKind]) -> Result<usize, String> {
    let mut list = animations_of(n)?;
    let before = list.len();
    if kinds.is_empty() {
        list.retain(|a| matches!(a.kind(), Some(Kind::Touch | Kind::SmartObject)));
    } else {
        for k in kinds {
            anim::remove(&mut list, kind_of(*k));
        }
    }
    let removed = before - list.len();
    if removed > 0 || n.extension().is_none() {
        n.set_extension(&anim::write_ext(&list)?)?;
    }
    Ok(removed)
}

// ---------------------------------------------------------------------------------------------------------
// Acciones y colores de objetos existentes
// ---------------------------------------------------------------------------------------------------------

/// Sustituye las listas de acciones indicadas de un botón (y lo que su estilo repite de ellas).
pub fn set_actions(
    n: &mut Node,
    on_touch: Option<&[SwitchAction]>,
    on_release: Option<&[SwitchAction]>,
    while_pressed: Option<&[SwitchAction]>,
    panels: PanelLookup,
) -> Result<(), String> {
    if n.kind() != "Switch" {
        return Err(format!("es un {}: las acciones son de los botones (Switch)", n.kind()));
    }
    let mut s = Switch::parse(n.class_data())?;
    let lists = [(&mut s.on_touch, on_touch), (&mut s.on_release, on_release), (&mut s.while_pressed, while_pressed)];
    for (dst, src) in lists {
        if let Some(src) = src {
            *dst = ops(src, panels)?.into_iter().map(|o| Action::new(o, 0)).collect();
        }
    }
    // InternalID 1, 2… en el orden del XML (al tocar, al soltar, mientras se pulsa), como los botones nuevos.
    let mut id = 1;
    for l in [&mut s.on_touch, &mut s.on_release, &mut s.while_pressed] {
        for a in l.iter_mut() {
            a.internal_id = id;
            id += 1;
        }
    }
    if let Style::Part(p) = &mut s.style {
        if let super::hmi::PartBody::Switch { actions, .. } = &mut p.body {
            let kinds = |l: &[Action]| l.iter().map(|a| a.op.kind()).collect::<Vec<u32>>();
            *actions = vec![kinds(&s.on_touch), kinds(&s.while_pressed), kinds(&s.on_release)];
        }
    }
    n.set_class_data(&s.to_bytes())
}

/// Pone `c` en la celda `col` de las filas `rows` de la biblioteca de colores del objeto, que pasa a ser
/// propia (sin depender de una biblioteca del proyecto).
fn set_cells(b: &mut ColorBlock, rows: &[u32], col: u32, c: u32) -> Result<(), String> {
    let lib = b.library.as_mut().ok_or("el objeto no lleva sus colores")?;
    let mut n = 0;
    for r in lib.rows.iter_mut().filter(|r| rows.contains(&r.row)) {
        if let Some((_, w)) = r.cells.iter_mut().find(|(k, _)| *k == col) {
            *w = Widget::Color(c);
            n += 1;
        }
    }
    if n == 0 {
        return Err("el objeto no tiene ese color".into());
    }
    b.resource.clear();
    b.flag_c = 0;
    lib.name.clear();
    Ok(())
}

pub struct ColorChange<'a> {
    pub fill: Option<&'a str>,
    pub line: Option<&'a str>,
    pub text: Option<&'a str>,
    pub on: Option<&'a str>,
    pub off: Option<&'a str>,
}

/// Cambia los colores de un objeto según su tipo.
pub fn set_colors(n: &mut Node, c: &ColorChange) -> Result<(), String> {
    let kind = n.kind();
    let not = |what: &str| Err(format!("un {kind} no tiene color `{what}`"));
    let given: Vec<(&str, &str)> =
        [("fill", c.fill), ("line", c.line), ("text", c.text), ("on", c.on), ("off", c.off)].into_iter().filter_map(|(k, v)| v.map(|v| (k, v))).collect();
    if given.is_empty() {
        return Err("no se indicó ningún color".into());
    }
    let data = n.class_data().to_vec();
    let out = match kind.as_str() {
        "Switch" => {
            let mut s = Switch::parse(&data)?;
            for (k, v) in given {
                let (rows, column) = match k {
                    "on" => (&[super::hmi::row::ON_UP][..], col::FORE_COLOR),
                    "off" => (&[super::hmi::row::OFF_UP][..], col::FORE_COLOR),
                    "text" => (&[super::hmi::row::ON_UP, super::hmi::row::OFF_UP][..], col::TEXT_COLOR),
                    _ => return not(k),
                };
                set_cells(&mut s.colors, rows, column, solid(v)?)?;
            }
            s.to_bytes()
        }
        "Lamp" => {
            let mut l = Lamp::parse(&data)?;
            for (k, v) in given {
                let (rows, column) = match k {
                    "on" => (&[rm::ROW_ON_UP][..], rm::COL_FORE),
                    "off" => (&[rm::ROW_OFF_UP][..], rm::COL_FORE),
                    "text" => (&[rm::ROW_ON_UP, rm::ROW_OFF_UP][..], rm::COL_TEXT),
                    _ => return not(k),
                };
                set_cells(&mut l.colors, rows, column, solid(v)?)?;
            }
            l.to_bytes()
        }
        "DataDisplay" => {
            let mut d = DataDisplay::parse(&data)?;
            for (k, v) in given {
                let column = match k {
                    "fill" => rm::COL_PLATE,
                    "text" => rm::COL_TEXT,
                    _ => return not(k),
                };
                set_cells(&mut d.colors, &[rm::ROW_NORMAL], column, solid(v)?)?;
            }
            d.to_bytes()
        }
        "Text" => {
            let mut t = Text::parse(&data)?;
            for (k, v) in given {
                match k {
                    "text" => t.text_color = Color(solid(v)?),
                    "fill" => (t.back_color, t.back_trans) = paint(color(v)?.map(Color)),
                    "line" => (t.line_color, t.line_trans) = paint(color(v)?.map(Color)),
                    _ => return not(k),
                }
            }
            t.write()
        }
        "Rectangle" => {
            let mut r = Rectangle::parse(&data)?;
            for (k, v) in given {
                match k {
                    "fill" => (r.fore_color, r.fore_trans) = paint(color(v)?.map(Color)),
                    "line" => (r.line_color, r.line_trans) = paint(color(v)?.map(Color)),
                    _ => return not(k),
                }
            }
            r.write()
        }
        "Circle" => {
            let mut e = Ellipse::parse(&data)?;
            for (k, v) in given {
                match k {
                    "fill" => (e.fore_color, e.fore_trans) = paint(color(v)?.map(Color)),
                    "line" => (e.line_color, e.line_trans) = paint(color(v)?.map(Color)),
                    _ => return not(k),
                }
            }
            e.write()
        }
        "Line" => {
            let mut l = Line::parse(&data)?;
            for (k, v) in given {
                match k {
                    "line" => l.line_color = Color(solid(v)?),
                    _ => return not(k),
                }
            }
            l.write()
        }
        _ => return Err(format!("los colores de un {kind} no se pueden cambiar todavía")),
    };
    n.set_class_data(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panels(k: RefKind, p: &str) -> Result<String, String> {
        match (k, p) {
            (RefKind::Base, "Cabinet") => Ok("2".into()),
            (RefKind::Popup, "Errores") => Ok("10001".into()),
            (RefKind::Script, src) => Ok(format!("end:{{{src}}}")),
            _ => Err(format!("no hay panel {p}")),
        }
    }

    fn obj(v: serde_json::Value) -> NewObject {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn colors_are_rrggbb() {
        assert_eq!(color("00FF00").unwrap(), Some(0x00FF00));
        assert_eq!(color("#FF0000").unwrap(), Some(0x0000FF));
        assert_eq!(color("626469").unwrap(), Some(0x696462));
        assert_eq!(color("none").unwrap(), None);
        assert!(color("F00").is_err());
    }

    #[test]
    fn creates_every_kind_and_reads_it_back() {
        let all = [
            serde_json::json!({"type": "switch", "label": "Marcha", "on_touch": [{"op": "momentary_on", "variable": "A.xCmd"}],
                "on_release": [{"op": "change_panel", "panel": "Cabinet"}], "lamp": "A.xStat", "on_color": "FF0000"}),
            serde_json::json!({"type": "lamp", "variable": "A.xStat", "on_label": "ON", "off_label": "OFF"}),
            serde_json::json!({"type": "lamp", "variable": "A.xStat", "shape": "round"}),
            serde_json::json!({"type": "numeric_display", "variable": "A.rTemp", "float": true, "input": true, "min": "0", "max": "A.rMax"}),
            serde_json::json!({"type": "string_display", "variable": "A.sName", "length": 20}),
            serde_json::json!({"type": "text", "text": "Hola\nmundo", "font": "medium", "bold": true, "background": "FFFFFF"}),
            serde_json::json!({"type": "rectangle", "fill": "none", "corner": 0}),
            serde_json::json!({"type": "ellipse", "fill": "00FF00"}),
            serde_json::json!({"type": "line", "end_x": 5, "end_y": 80, "arrows": "end"}),
            serde_json::json!({"type": "bar_graph", "variable": "A.iLevel", "min": "0", "max": "A.iMax", "direction": "right", "fill_color": "00FF00", "alarm_low": 20, "alarm_high": 80}),
            serde_json::json!({"type": "meter", "variable": "A.rSpeed", "float": true, "start_angle": 200, "end_angle": 340, "needle_color": "FF0000"}),
            serde_json::json!({"type": "arc", "start_angle": 30.0, "end_angle": 210.0, "line_color": "00FFFF", "line_width": 2.5}),
            serde_json::json!({"type": "polyline", "points": [[10.0, 20.0], [50.0, 60.0], [90.0, 20.0]], "line_color": "FF0000", "arrows": "both"}),
            serde_json::json!({"type": "polygon", "points": [[10.0, 20.0], [90.0, 20.0], [50.0, 80.0]], "fill_color": "00FF00", "line_color": "none"}),
            serde_json::json!({"type": "trend_graph", "channels": [
                {"variable": "A.rTemp", "color": "FF0000", "min": 0.0, "max": 200.0, "line_width": 2.0},
                {"variable": "A.rSetpoint", "color": "00FF00"}
            ], "min": 0.0, "max": 200.0, "num_samples": 300, "scroll": 5}),
            serde_json::json!({"type": "alarm_summary", "alarm_group": "AlarmGroup1", "show_buttons": true, "show_column_titles": true, "back_color": "F0F0F0"}),
        ];
        for (i, v) in all.into_iter().enumerate() {
            let o = obj(v);
            let n = new_object(&o, &format!("Obj{i}"), 100, 50, None, None, None, &panels).unwrap();
            let data = n.class_data();
            let back = match n.kind().as_str() {
                "Switch" => Switch::parse(data).map(|s| s.to_bytes()),
                "Lamp" => Lamp::parse(data).map(|s| s.to_bytes()),
                "DataDisplay" => DataDisplay::parse(data).map(|s| s.to_bytes()),
                "Text" => Text::parse(data).map(|s| s.write()),
                "Rectangle" => Rectangle::parse(data).map(|s| s.write()),
                "Circle" => Ellipse::parse(data).map(|s| s.write()),
                "Line" => Line::parse(data).map(|s| s.write()),
                "BarGraph" => BarGraph::parse(data).map(|b| b.write()),
                "Meter" => Meter::parse(data).map(|m| m.write()),
                "Arc" => Arc::parse(data).map(|a| a.write()),
                "Polyline" => Polyline::parse(data).map(|p| p.write()),
                "Polygon" => Polygon::parse(data).map(|p| p.write()),
                "TrendGraph" => TrendGraph::parse(data).map(|t| t.write()),
                "AlarmSummary" => AlarmSummary::parse(data).map(|a| a.write()),
                k => panic!("tipo {k}"),
            }
            .unwrap();
            assert_eq!(back, data, "{}", n.kind());
            assert_eq!(n.name(), format!("Obj{i}"));
            let r = n.rect();
            match n.kind().as_str() {
                "Line" => assert_eq!(r, [5, 50, 100, 80]),
                "Polyline" => assert_eq!(r, [10, 20, 90, 60]),
                "Polygon" => assert_eq!(r, [10, 20, 90, 80]),
                _ => assert_eq!((r[0], r[1]), (100, 50)),
            }
        }
    }

    #[test]
    fn rejects_bad_objects() {
        let bad = [
            serde_json::json!({"type": "switch", "label": "X", "on_touch": [{"op": "change_panel", "panel": "Nada"}]}),
            serde_json::json!({"type": "switch", "label": "X", "on_touch": [{"op": "set", "variable": "mal nombre"}]}),
            serde_json::json!({"type": "lamp", "variable": "A.x", "shape": "round", "label": "no"}),
            serde_json::json!({"type": "numeric_display", "variable": "A.x", "min": "0", "max": "10"}),
            serde_json::json!({"type": "rectangle", "fill": "verde"}),
            serde_json::json!({"type": "bar_graph", "variable": "mal nombre"}),
            serde_json::json!({"type": "meter", "variable": ""}),
            serde_json::json!({"type": "arc", "line_width": -1.0}),
            serde_json::json!({"type": "polyline", "points": [[10.0, 20.0]]}),
            serde_json::json!({"type": "polygon", "points": [[10.0, 20.0], [30.0, 40.0]]}),
            serde_json::json!({"type": "trend_graph", "channels": []}),
            serde_json::json!({"type": "trend_graph", "channels": [
                {"variable": "V1"}, {"variable": "V2"}, {"variable": "V3"}, {"variable": "V4"},
                {"variable": "V5"}, {"variable": "V6"}, {"variable": "V7"}, {"variable": "V8"},
                {"variable": "V9"}
            ]}),
            serde_json::json!({"type": "trend_graph", "channels": [{"variable": "A.x"}], "min": 100.0, "max": 50.0}),
            serde_json::json!({"type": "trend_graph", "channels": [{"variable": "A.x", "line_width": -1.0}]}),
        ];
        for v in bad {
            assert!(new_object(&obj(v.clone()), "X", 0, 0, None, None, None, &panels).is_err(), "{v}");
        }
    }

    #[test]
    fn script_action() {
        let json = serde_json::json!([{"op": "script", "script": "Sys.beep();\nA.x.write(1);"}]);
        let a: Vec<SwitchAction> = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(scripts(&a), ["Sys.beep();\r\nA.x.write(1);"]);
        let o = obj(serde_json::json!({"type": "switch", "label": "S", "on_touch": json}));
        let n = new_object(&o, "B", 0, 0, None, None, None, &panels).unwrap();
        let s = Switch::parse(n.class_data()).unwrap();
        assert_eq!(s.to_bytes(), n.class_data());
        assert_eq!(
            s.on_touch[0].op,
            Op::Script { source: "Sys.beep();\r\nA.x.write(1);".into(), compiled: "end:{Sys.beep();\r\nA.x.write(1);}".into() }
        );
        let empty = obj(serde_json::json!({"type": "switch", "label": "S", "on_touch": [{"op": "script", "script": "  \n"}]}));
        assert!(new_object(&empty, "B", 0, 0, None, None, None, &panels).is_err());
    }

    #[test]
    fn popup_actions() {
        let o = obj(serde_json::json!({"type": "switch", "label": "Pop",
            "on_touch": [{"op": "open_popup", "popup": "Errores", "x": 30, "y": 25}, {"op": "open_popup", "popup": "Errores"}],
            "on_release": [{"op": "close_popup", "popup": "Errores"}]}));
        let n = new_object(&o, "B", 0, 0, None, None, None, &panels).unwrap();
        let s = Switch::parse(n.class_data()).unwrap();
        assert_eq!(s.to_bytes(), n.class_data());
        let touch: Vec<&Op> = s.on_touch.iter().map(|a| &a.op).collect();
        match touch[..] {
            [Op::PopupOpen { x, y, target }, Op::PopupOpenCentered(c)] => {
                assert_eq!((x.raw.as_str(), y.raw.as_str(), target.as_str(), c.as_str()), ("30", "25", "10001", "10001"));
                assert_eq!((x.l24, x.l28, x.l2c, x.l30), (0x40, 5, 1, 0x40));
            }
            _ => panic!("{touch:?}"),
        }
        assert_eq!(s.on_release[0].op, Op::PopupClose("10001".into()));
        assert_eq!(s.on_touch.iter().chain(&s.on_release).map(|a| a.internal_id).collect::<Vec<_>>(), [1, 2, 3]);
        let bad = [
            serde_json::json!({"op": "open_popup", "popup": "Errores", "x": 30}),
            serde_json::json!({"op": "open_popup", "popup": "Cabinet"}),
            serde_json::json!({"op": "close_popup"}),
        ];
        for a in bad {
            let o = serde_json::from_value::<NewObject>(serde_json::json!({"type": "switch", "label": "X", "on_touch": [a.clone()]}));
            assert!(o.map_err(|e| e.to_string()).and_then(|o| new_object(&o, "X", 0, 0, None, None, None, &panels).map(|_| ())).is_err(), "{a}");
        }
    }

    #[test]
    fn animations_merge_and_remove() {
        let o = obj(serde_json::json!({"type": "rectangle"}));
        let mut n = new_object(&o, "R", 0, 0, None, None, None, &panels).unwrap();
        let specs: Vec<AnimationSpec> = serde_json::from_value(serde_json::json!([
            {"type": "visibility", "variable": "A.xVis"},
            {"type": "blink", "variable": "A.xAlarm", "fast": true},
            {"type": "color", "variable": "A.xRun", "on_color": "00FF00", "off_color": "none"},
            {"type": "fill", "variable": "A.iLevel", "min": 0, "max": 100},
            {"type": "position", "variable": "A.iPos", "min": 0, "max": 1000, "dx": 200}
        ]))
        .unwrap();
        assert_eq!(animate(&mut n, &specs).unwrap().len(), 5);
        let list = animations_of(&n).unwrap();
        let kinds: Vec<Kind> = list.iter().filter_map(|a| a.kind()).collect();
        assert_eq!(kinds, [Kind::Color, Kind::Fill, Kind::Position, Kind::Visibility]);
        let Animation::Visibility(v) = &list[3] else { panic!() };
        assert!(v.visible && v.blink && v.blink_speed == 0);
        assert!(n.strings().iter().any(|s| s.contains("A.xAlarm")));
        // Se vuelve a leer igual (lo que Vijeo carga sin colocarse con el tamaño).
        assert_eq!(anim::write_ext(&list).unwrap(), n.extension().unwrap());
        assert_eq!(remove_animations(&mut n, &[AnimationKind::Fill]).unwrap(), 1);
        assert_eq!(remove_animations(&mut n, &[]).unwrap(), 3);
        assert_eq!(n.extension().unwrap(), EMPTY_EXTENSION);
    }

    #[test]
    fn edits_actions_and_colors() {
        let o = obj(serde_json::json!({"type": "switch", "label": "X", "on_touch": [{"op": "set", "variable": "A.x"}]}));
        let mut n = new_object(&o, "B", 0, 0, None, None, None, &panels).unwrap();
        let rel: Vec<SwitchAction> = serde_json::from_value(serde_json::json!([{"op": "word_add", "variable": "A.i", "value": "5"}])).unwrap();
        set_actions(&mut n, None, Some(&rel), None, &panels).unwrap();
        let s = Switch::parse(n.class_data()).unwrap();
        assert_eq!((s.on_touch.len(), s.on_release.len()), (1, 1));
        assert_eq!(s.on_release[0].internal_id, 2);
        // Igual que si se hubiera creado con esas acciones.
        let o2 = obj(serde_json::json!({"type": "switch", "label": "X", "on_touch": [{"op": "set", "variable": "A.x"}],
            "on_release": [{"op": "word_add", "variable": "A.i", "value": "5"}]}));
        let n2 = new_object(&o2, "B", 0, 0, None, None, None, &panels).unwrap();
        assert_eq!(n.class_data(), n2.class_data());
        set_colors(&mut n, &ColorChange { fill: None, line: None, text: Some("FFFFFF"), on: Some("0000FF"), off: None }).unwrap();
        let s = Switch::parse(n.class_data()).unwrap();
        let lib = s.colors.library.unwrap();
        let on = StateColors::from_row(lib.rows.iter().find(|r| r.row == super::super::hmi::row::ON_UP).unwrap()).unwrap();
        assert_eq!((on.fore, on.text), (0xFF0000, 0xFFFFFF));
        assert!(set_colors(&mut n, &ColorChange { fill: Some("FFFFFF"), line: None, text: None, on: None, off: None }).is_err());
    }

    #[test]
    fn new_wave6_widget_fields_and_variables() {
        let bg_o = obj(serde_json::json!({
            "type": "bar_graph",
            "variable": "Tank.Level",
            "min": "Tank.Min",
            "max": "100",
            "direction": "down",
            "fill_color": "FF0000",
            "back_color": "102030",
            "line_color": "405060",
            "alarm_low": 15,
            "alarm_high": 85,
            "style_name": "BarGraph_0002"
        }));
        assert_eq!(object_variables(&bg_o), vec!["Tank.Level", "Tank.Min"]);
        let bg_n = new_object(&bg_o, "BG1", 10, 20, Some(80), Some(180), None, &panels).unwrap();
        let bg = BarGraph::parse(bg_n.class_data()).unwrap();
        assert_eq!(bg.save_flags, 9);
        assert_eq!(bg.bar_direction(), bargraph::BarDirection::Down);
        assert_eq!(bg.variable_name().as_deref(), Some("Tank.Level"));
        assert_eq!(bg.bar_color(), Some(0x0000_00FF));
        assert_eq!(bg.plate_color(), Some(0x0030_2010));
        assert_eq!(bg.frame_color(), Some(0x0060_5040));
        assert_eq!((bg.alarm_low, bg.alarm_high), (15, 85));
        assert_eq!(bg.style_name, "BarGraph_0002");

        let m_o = obj(serde_json::json!({
            "type": "meter",
            "variable": "Motor.RPM",
            "start_angle": 180,
            "end_angle": 360,
            "needle_color": "00FF00",
            "back_color": "EEEEEE"
        }));
        assert_eq!(object_variables(&m_o), vec!["Motor.RPM"]);
        let m_n = new_object(&m_o, "M1", 40, 60, Some(120), Some(120), None, &panels).unwrap();
        let m = Meter::parse(m_n.class_data()).unwrap();
        assert_eq!(m.save_flags, 9);
        assert_eq!((m.start_angle, m.end_angle), (180, 360));
        assert_eq!(m.needle_color(), Some(0x0000_FF00));
        assert_eq!(m.plate_color(), Some(0x00EE_EEEE));
        assert!((m.center_x - 99.5).abs() < 1e-4);
        assert!((m.center_y - 119.5).abs() < 1e-4);

        let arc_o = obj(serde_json::json!({
            "type": "arc",
            "start_angle": 90.0,
            "end_angle": 270.0,
            "line_color": "112233",
            "line_width": 4.0
        }));
        let arc_n = new_object(&arc_o, "A1", 0, 0, Some(100), Some(100), None, &panels).unwrap();
        let a = Arc::parse(arc_n.class_data()).unwrap();
        assert!((a.start_angle_deg() - 90.0).abs() < 1e-9);
        assert!((a.end_angle_deg() - 270.0).abs() < 1e-9);
        assert_eq!(a.line_color, Color(0x0033_2211));
        assert_eq!(a.line_width, 4.0);
    }
}
