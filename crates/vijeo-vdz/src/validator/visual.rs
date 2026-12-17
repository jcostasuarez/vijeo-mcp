//! Offline layout checks. Rectangles use inclusive, absolute panel coordinates.
mod pixels;
use super::flow::constant_condition;
use crate::{
    langdb::LangTable,
    objects::{Node, PanelObjects},
    screens::{self, ScreenFile},
    subsystems::resources::RawResourceManager,
    widgets::{
        action::touch::TouchAnimation,
        anim::{self, Animation},
        display::DataDisplay,
        hmi::{self, ColorBlock, ImageStorage, LabelStorage},
        lamp::Lamp,
        nativelist::NativeList,
        shapes::{self, Color, Font, RecShape, Rectangle, Text},
        switch::Switch,
    },
};
use std::collections::{BTreeMap, BTreeSet};

type Emit<'a> = dyn FnMut(u32, &str, String) + 'a;
const MIN_TOUCH: i32 = 16;
const MIN_RATIO: f64 = 3.0;

// Recognize positive quality tests in the project's conventional companion
// tags. Keep a disjunction in a separate operand from the required check.
fn requires_quality(visibility: &str, tag: &str) -> bool {
    let mut depth = 0;
    let mut start = 0;
    let mut found = false;
    let expected = format!("{}==1", tag.to_ascii_lowercase());
    let matches = |part: &str| part.split_whitespace().collect::<String>().to_ascii_lowercase() == expected;
    for (i, c) in visibility.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '|' if depth == 0 => return false,
            '&' if depth == 0 && visibility[i..].starts_with("&&") => {
                if i < start { return false; }
                found |= matches(&visibility[start..i]);
                start = i + 2;
            }
            _ => {}
        }
        if depth < 0 { return false; }
    }
    depth == 0 && (found || matches(&visibility[start..]))
}

pub(super) fn quality(node: &Node, tags: &std::collections::HashMap<String, String>, mut warn: impl FnMut(String)) {
    if node.is_group() || node.kind() == "Switch" { return; }
    let mut sources = BTreeSet::new();
    let mut visible = String::new();
    if let Some(Ok(anims)) = node.extension().map(anim::parse_ext) {
        for a in anims {
            match a {
                Animation::Visibility(v) if v.visible => {
                    sources.extend(v.visible_expr.referenced_vars());
                    visible = v.visible_expr.ui_string();
                }
                Animation::Color(c) if c.enable => sources.extend(c.ctrl_tag.referenced_vars()),
                _ => {}
            }
        }
    }
    match node.kind().as_str() {
        "DataDisplay" => if let Ok(d) = DataDisplay::parse(node.class_data()) {
            if let Some(e) = d.variable { sources.extend(e.referenced_vars()); }
            if let Some(e) = d.visibility.expr { visible = e.ui_string(); }
        },
        "NativeList" => if let Ok(d) = NativeList::parse(node.class_data()) {
            sources.extend(d.variable.referenced_vars());
            if let Some(e) = d.visibility { visible = e.ui_string(); }
        },
        _ => {}
    }
    let missing: Vec<_> = sources.iter().filter_map(|s| tags.get(&s.to_ascii_lowercase()))
        .filter(|tag| !requires_quality(&visible, tag)).cloned().collect();
    if !missing.is_empty() {
        warn(format!("No direct visibility check for quality = 1 on {}. Check custom invalid-data handling and inherited visibility.", missing.join(", ")));
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect([i32; 4]);
impl Rect {
    fn size(self) -> (i32, i32) {
        let [x, y, r, b] = self.0;
        (r - x + 1, b - y + 1)
    }
    fn area(self) -> i64 {
        let (w, h) = self.size();
        i64::from(w.max(0)) * i64::from(h.max(0))
    }
    fn intersect(self, other: Self) -> Self {
        let [x, y, r, b] = self.0;
        let [xx, yy, rr, bb] = other.0;
        Self([x.max(xx), y.max(yy), r.min(rr), b.min(bb)])
    }
}
fn bounds(size: Option<(u32, u32)>) -> Option<Rect> {
    let (w, h) = size?;
    (w > 0 && h > 0 && w <= 32768 && h <= 32768).then_some(Rect([0, 0, w as i32 - 1, h as i32 - 1]))
}
pub(super) fn resolution(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.split_once(['x', 'X'])?;
    Some((w.trim().parse().ok()?, h.split_whitespace().next()?.parse().ok()?))
}
fn luminance(color: Color) -> f64 {
    let linear = |v: u8| {
        let v = f64::from(v) / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
}
fn contrast(a: Color, b: Color) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

// A state cell often consists of two siblings with the same visibility
// expression. Only infer a background for an immediately adjacent pair.
fn state_background(back: &Node, front: &Node) -> Option<Color> {
    fn condition(node: &Node) -> Option<String> {
        let animations = anim::parse_ext(node.extension()?).ok()?;
        match animations.as_slice() {
            [Animation::Visibility(v)] if v.visible && !v.blink && !v.visible_expr.raw.trim().is_empty() => Some(v.visible_expr.raw.clone()),
            _ => None,
        }
    }
    let label = Rect(front.rect());
    if back.kind() != "Rectangle" || Rect(back.rect()).intersect(label) != label || condition(back)? != condition(front)? {
        return None;
    }
    let r = Rectangle::parse(back.class_data()).ok()?;
    (r.pattern == 1
        && r.fore_trans == 0
        && !r.fore_color.is_transparent()
        && r.shape == RecShape::Normal
        && r.fore_blink == shapes::Blink::None
        && r.fore_gradient.as_ref().is_none_or(|g| g.style == 0))
    .then_some(r.fore_color)
}

// Only estimate fixed-cell GP text. Proportional font metrics and substitutions
// depend on the target. A single non-ASCII glyph may span multiple cells.
fn required(text: &str, font: &Font, spacing: u16) -> Option<(i64, i64)> {
    if font.font_type != shapes::FONT_GP
        || font.gp_width <= 0
        || font.gp_height <= 0
        || text.trim().is_empty()
        || text.contains(['\t', '{', '}'])
    {
        return None;
    }
    let mut lines = 0i64;
    let mut width = 0;
    for line in text.split('\n') {
        lines += 1;
        width = width.max(line.trim_end_matches('\r').chars().count() as i64);
    }
    Some((width * i64::from(font.gp_width), lines * i64::from(font.gp_height) + (lines - 1) * i64::from(spacing)))
}

#[derive(Default, Clone, Copy)]
struct Flags {
    moving: bool,
    conditional: bool,
    hidden: bool,
    paint: bool,
}
impl Flags {
    fn visibility(&mut self, raw: &str) {
        match constant_condition(raw) {
            Some(false) => self.hidden = true,
            None => self.conditional = true,
            _ => {}
        }
    }
    fn extension(&mut self, node: &Node, graphics: &mut super::performance::Graphics) -> bool {
        let mut touch = false;
        let Some(ext) = node.extension() else { return false };
        let Ok(anims) = anim::parse_ext(ext) else {
            self.conditional = true;
            return false;
        };
        for a in anims {
            graphics.animation(&a);
            match a {
                Animation::Position(_) | Animation::Size(_) | Animation::Rotate(_) => self.moving = true,
                Animation::Visibility(v) if v.visible => self.visibility(&v.visible_expr.raw),
                Animation::Color(_) | Animation::Fill(_) | Animation::Value(_) => self.paint = true,
                Animation::Raw { guid, data } if Some(guid) == anim::Kind::Touch.guid() => {
                    if let Ok(t) = TouchAnimation::parse(&data) {
                        touch |= t.enable_touch
                            && t.rows.iter().any(|r| r.condition.as_ref().is_none_or(|e| constant_condition(&e.raw) != Some(false)));
                    }
                }
                _ => {}
            }
        }
        touch
    }
}

// A direct denial message is evidence of a local explanation, not proof of
// readability, correct wording, or authorization. Do not count a positive
// status indication or an unrelated use of the same bit.
#[derive(Default)]
struct PermitMessages {
    expected: BTreeMap<String, BTreeSet<String>>,
    shown: BTreeSet<String>,
}
impl PermitMessages {
    fn control(&mut self, name: &str, guard: &crate::widgets::expr::Expr) {
        let vars = guard.referenced_vars();
        let mut gates = BTreeSet::new();
        for var in &vars {
            if super::freshness::health(var) || ["ip_ok", "ipok", "ip_allowed", "ipautorizada"].iter()
                .any(|word| super::synchronization::token(var, word).is_some())
            {
                gates.insert(var.to_ascii_lowercase());
            }
        }
        if gates.is_empty() {
            return;
        }
        if vars.iter().any(|v| v.eq_ignore_ascii_case("_UserLevel")) {
            gates.insert("_userlevel".into());
        }
        for gate in gates {
            self.expected.entry(gate).or_default().insert(name.to_owned());
        }
    }

    fn message(&mut self, expr: &anim::Expr) {
        let vars = expr.referenced_vars();
        let [var] = vars.as_slice() else { return };
        let key = var.to_ascii_lowercase();
        let text = expr.ui_string().to_ascii_lowercase();
        let simple: String = text.chars().filter(|c| !c.is_whitespace() && !matches!(c, '(' | ')')).collect();
        if [format!("!{key}"), format!("{key}==0"), format!("{key}!=1"), format!("{key}<1"), format!("{key}<=0")].contains(&simple) {
            self.shown.insert(key);
        }
    }

    fn missing(&self, inherited: &BTreeSet<String>) -> Vec<String> {
        self.expected.iter().filter(|(v, _)| !self.shown.contains(*v) && !inherited.contains(*v))
            .map(|(v, controls)| format!("{v} ({})", controls.iter().take(3).cloned().collect::<Vec<_>>().join(", "))).collect()
    }
}

struct Item {
    owner: String,
    rect: Rect,
    touch: bool,
    opaque: bool,
    destination: Option<u32>,
}
struct Panel<'a> {
    permits: PermitMessages,
    graphics: super::performance::Graphics,
    viewport: Option<Rect>,
    lang: Option<&'a LangTable>,
    rm: Option<&'a RawResourceManager>,
    pixels: pixels::Grid,
    items: Vec<Item>,
    small: Vec<String>,
}
impl Panel<'_> {
    fn label(&self, id: u32, rect: Rect, spacing: u16, rotate: bool, owner: &str, emit: &mut Emit) {
        let Some(table) = self.lang else { return };
        let (mut w, mut h) = rect.size();
        if rotate {
            std::mem::swap(&mut w, &mut h);
        }
        for (i, language) in table.language_names().into_iter().enumerate() {
            let Some(text) = table.text_for_language(i, id) else { continue };
            let Some(font) =
                table.font_of_for_language(i, id).or_else(|| table.language_font(i)).and_then(|bytes| Font::from_bytes(&bytes).ok())
            else {
                continue;
            };
            if let Some((rw, rh)) = required(text, &font, spacing) {
                if rw > i64::from(w) || rh > i64::from(h) {
                    emit(99093, owner, format!("Label #{id} ({language}) needs about {rw}x{rh} px in a {w}x{h} px box. Check clipping."));
                } else if font.style == shapes::STYLE_BOLD && rw == i64::from(w) && rh * 2 > i64::from(h) && text.is_ascii() && !text.contains('\n') {
                    emit(99232, owner, format!("Bold GP label #{id} ({language}) fills all {w} px. Allow extra width for bold glyphs to avoid wrapping."));
                }
            }
        }
    }
    fn labels(&self, labels: &LabelStorage, rect: Rect, owner: &str, emit: &mut Emit) {
        if matches!(labels.kind, hmi::label_kind::STATIC | hmi::label_kind::ON_OFF) {
            let mut ids = BTreeSet::new();
            for l in &labels.labels {
                if ids.insert(l.string_id) {
                    self.label(l.string_id, rect, 0, false, owner, emit);
                }
            }
        }
    }
    fn same_colors(&self, colors: &ColorBlock) -> bool {
        if !colors.resource.is_empty() {
            let Some(lib) = self.rm.and_then(|rm| rm.color_libraries.iter().find(|l| l.name.value.eq_ignore_ascii_case(&colors.resource)))
            else {
                return false;
            };
            let find = |id| lib.rows.iter().find(|r| r.row_id == id);
            return matches!((find(hmi::row::ON_UP),find(hmi::row::OFF_UP)),(Some(on),Some(off)) if !on.cells.is_empty() && on.cells==off.cells);
        }
        let Some(lib) = &colors.library else { return false };
        let find = |id| lib.rows.iter().find(|r| r.row == id);
        matches!((find(hmi::row::ON_UP),find(hmi::row::OFF_UP)),(Some(on),Some(off)) if !on.cells.is_empty() && on.cells==off.cells)
    }
    fn indicator(&self, colors: &ColorBlock, labels: &LabelStorage, images: &ImageStorage, owner: &str, emit: &mut Emit) {
        if matches!(labels.kind, hmi::label_kind::NONE | hmi::label_kind::STATIC)
            && labels.numeric == 0
            && images.library.is_none()
            && images.images.windows(2).all(|w| w[0] == w[1])
            && self.same_colors(colors)
        {
            emit(99095, owner, "On and Off have identical colors and no distinct label or image. Check state feedback.".into());
        }
    }
    fn multistate(&self, l: &Lamp, owner: &str, emit: &mut Emit) {
        if !matches!(l.labels.kind, hmi::label_kind::NONE | hmi::label_kind::STATIC) || l.labels.numeric != 0 || l.images.library.is_some()
        {
            return;
        }
        let n = usize::from(l.states);
        if !(2..=255).contains(&n) {
            return;
        }
        let repeated = |i: usize, j: usize| l.images.images.get(i) == l.images.images.get(j);
        fn find<T: PartialEq>(rows: &[T], n: usize, same: impl Fn(usize, usize) -> bool) -> Option<(usize, usize)> {
            if rows.len() != n {
                return None;
            }
            for j in 1..n {
                if let Some(i) = (0..j).find(|&i| rows[i] == rows[j] && same(i, j)) {
                    return Some((i, j));
                }
            }
            None
        }
        let pair = if l.colors.resource.is_empty() {
            l.colors.library.as_ref().and_then(|lib| find(&lib.states, n, repeated))
        } else {
            self.rm
                .and_then(|rm| rm.color_libraries.iter().find(|r| r.name.value.eq_ignore_ascii_case(&l.colors.resource)))
                .and_then(|lib| find(&lib.states, n, repeated))
        };
        if let Some((i, j)) = pair {
            emit(99095, owner, format!("States {i} and {j} have identical colors and no distinct label or image. Check state feedback."));
        }
    }
    fn siblings(&mut self, nodes: &[([u8; 16], Node)], parent: &str, flags: Flags, emit: &mut Emit) {
        let mut previous = None;
        for (_, node) in nodes {
            self.visit(node, previous, parent, flags, emit);
            previous = Some(node);
        }
    }
    fn visit(&mut self, node: &Node, previous: Option<&Node>, parent: &str, mut flags: Flags, emit: &mut Emit) {
        let owner = format!("{parent} / {}", node.name());
        let mut touch = flags.extension(node, &mut self.graphics);
        if !node.is_group() {
            self.graphics.objects += 1;
        }
        if node.is_group() {
            self.siblings(node.children(), &owner, flags, emit);
            if !touch {
                return;
            }
        }
        let rect = Rect(node.rect());
        if rect.area() == 0 {
            return;
        }
        let mut opaque = false;
        let mut destination = None;
        let mut invisible = false;
        let data = node.class_data();
        match node.kind().as_str() {
            "Line" if !flags.moving => {
                if let Ok(line) = shapes::Line::parse(data) {
                    self.pixels.add(&node.name(), line.start, line.end);
                }
            }
            "Switch" => {
                if let Ok(s) = Switch::parse(data) {
                    if let Some(v) = &s.visibility {
                        flags.visibility(&v.raw);
                    }
                    if !flags.hidden {
                        if let Some(guard) = &s.interlock {
                            self.permits.control(&node.name(), guard);
                        }
                    }
                    if !touch && s.security_group.is_empty() && s.interlock.is_none() && s.hold_delay <= 1 {
                        let mut ops = s.on_touch.iter().chain(&s.while_pressed).chain(&s.on_release);
                        if let (Some(crate::widgets::action::Op::ChangePanel(target)), None) = (ops.next().map(|a| &a.op), ops.next()) {
                            destination = crate::actions::parse_panel_id_str(target);
                        }
                    }
                    touch |= !(s.on_touch.is_empty() && s.on_release.is_empty() && s.while_pressed.is_empty())
                        && !s.interlock.as_ref().is_some_and(|e| constant_condition(&e.raw) == Some(false));
                    if !flags.hidden && !flags.moving {
                        self.labels(&s.labels, rect, &owner, emit);
                        if s.lamp.is_some() && !flags.paint && s.use_overlay_on == 0 && s.use_overlay_off == 0 {
                            self.indicator(&s.colors, &s.labels, &s.images, &owner, emit);
                        }
                    }
                }
            }
            "DataDisplay" => {
                if let Ok(d) = DataDisplay::parse(data) {
                    touch |= d.input_enabled != 0;
                    if let Some(v) = d.visibility.expr {
                        flags.visibility(&v.raw);
                    }
                }
            }
            "NativeList" => {
                if let Ok(n) = NativeList::parse(data) {
                    touch |= n.input_mode != 0;
                }
            }
            "Lamp" => {
                if let Ok(l) = Lamp::parse(data) {
                    if let Some(v) = &l.visibility {
                        flags.visibility(&v.raw);
                    }
                    if !flags.hidden && !flags.moving {
                        self.labels(&l.labels, rect, &owner, emit);
                        if !flags.paint {
                            if l.n_state {
                                self.multistate(&l, &owner, emit);
                            } else {
                                self.indicator(&l.colors, &l.labels, &l.images, &owner, emit);
                            }
                        }
                    }
                }
            }
            "Rectangle" => {
                if let Ok(r) = Rectangle::parse(data) {
                    let clear = r.fore_trans != 0 || r.fore_color.is_transparent();
                    opaque = !flags.paint
                        && r.pattern == 1
                        && !clear
                        && r.shape == RecShape::Normal
                        && r.fore_blink == shapes::Blink::None
                        && r.fore_gradient.as_ref().is_none_or(|g| g.style == 0);
                    invisible = !flags.paint
                        && r.pattern == 1
                        && clear
                        && (r.line_trans != 0 || r.line_color.is_transparent() || r.line_width == 0.);
                }
            }
            "Text" => {
                if let Ok(t) = Text::parse(data) {
                    if !flags.hidden && !flags.moving && !flags.paint && t.bitmap_display == 0 {
                        if t.text_trans == 0 && !t.text_color.is_transparent()
                            && self.viewport.is_none_or(|v| v.intersect(rect) == rect)
                            && self.lang.and_then(|l| l.text(t.string_id)).is_some_and(|s| !s.trim().is_empty())
                        {
                            if (t.back_trans != 0 || t.back_color.is_transparent()) && t.text_gradient.style == 0 {
                                if let Some(bg) = previous.and_then(|back| state_background(back, node)) {
                                    let ratio = contrast(t.text_color, bg);
                                    if ratio < MIN_RATIO {
                                        emit(99094, &owner, format!("Text contrast {ratio:.2}:1 against the adjacent state rectangle is below {MIN_RATIO}:1."));
                                    }
                                }
                            }
                            if let Some(Ok(anims)) = node.extension().map(anim::parse_ext) {
                                for animation in anims {
                                    if let Animation::Visibility(v) = animation {
                                        if v.visible {
                                            self.permits.message(&v.visible_expr);
                                        }
                                    }
                                }
                            }
                        }
                        self.label(t.string_id, rect, t.line_spacing, t.rotation % 2 == 1, &owner, emit);
                        if t.back_trans == 0
                            && t.text_trans == 0
                            && t.back_gradient.style == 0
                            && t.text_gradient.style == 0
                            && !t.back_color.is_transparent()
                            && !t.text_color.is_transparent()
                            && self.lang.and_then(|l| l.text(t.string_id)).is_some_and(|s| !s.trim().is_empty())
                        {
                            let ratio = contrast(t.text_color, t.back_color);
                            if ratio < MIN_RATIO {
                                emit(
                                    99094,
                                    &owner,
                                    format!("Text contrast {ratio:.2}:1 against its solid background is below {MIN_RATIO}:1."),
                                );
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        if touch && (flags.hidden || invisible) {
            emit(99096, &owner, "A hidden or transparent object has touch actions. Verify the intended hit area at runtime.".into());
        }
        if flags.moving || flags.hidden {
            return;
        }
        let visible = self.viewport.map_or(rect, |v| v.intersect(rect));
        if visible != rect && (visible.area() == 0 || touch) {
            let (w, h) = self.viewport.unwrap().size();
            let reason = if visible.area() == 0 { "outside" } else { "partly outside" };
            emit(99089, &owner, format!("Object {:?} is {reason} the {w}x{h} px viewport.", rect.0));
        }
        if visible.area() == 0 {
            return;
        }
        let (w, h) = visible.size();
        if touch && w.min(h) < MIN_TOUCH {
            self.small.push(format!("{} ({w}x{h})", owner.split_once(" / ").map_or(owner.as_str(), |(_, name)| name)));
        }
        if !flags.conditional && (touch || opaque) {
            self.items.push(Item { owner, rect: visible, touch, opaque, destination });
        }
    }
}

// Siblings are serialized back to front. Compare master controls under base
// objects separately so a master-only finding is emitted once.
fn pairs(back: &[Item], front: &[Item], same: bool, emit: &mut Emit) {
    let mut budget = 500_000usize;
    for (i, a) in back.iter().enumerate().filter(|(_, a)| a.touch) {
        let above = if same { &front[i + 1..] } else { front };
        let mut overlap = None;
        for b in above.iter().rev() {
            if budget == 0 {
                emit(99006, &a.owner, "Visual overlap comparison limit reached on this panel.".into());
                return;
            }
            budget -= 1;
            let area = a.rect.intersect(b.rect).area();
            if area == 0 || (a.rect == b.rect && a.destination.is_some() && a.destination == b.destination) {
                continue;
            }
            if b.opaque && area == a.rect.area() {
                overlap = Some((99092, format!("Touch control is fully covered by solid rectangle '{}'.", b.owner)));
                break;
            }
            let smaller = a.rect.area().min(b.rect.area());
            if overlap.is_none() && b.touch && area * 4 >= smaller {
                overlap = Some((99091, format!("Touch area overlaps '{}' by {}% of the smaller area.", b.owner, area * 100 / smaller)));
            }
        }
        if let Some((code, msg)) = overlap {
            emit(code, &a.owner, msg)
        }
    }
}
pub(super) fn component(
    panels: &[&ScreenFile],
    streams: &BTreeMap<String, Vec<u8>>,
    size: Option<&str>,
    lang: Option<&LangTable>,
    rm: Option<&RawResourceManager>,
    performance: &mut super::performance::Audit,
    emit: &mut Emit,
) {
    let mut layers = BTreeMap::new();
    let mut permits = BTreeMap::new();
    let mut inherited = BTreeMap::<u32, BTreeSet<String>>::new();
    let display = bounds(size.and_then(resolution));
    for p in panels {
        let Some(po) = streams.get(&format!("{}/GraphicalObject", p.dir)).and_then(|raw| PanelObjects::parse_fast(raw).ok()) else {
            continue;
        };
        let viewport = if p.group == screens::POPUP { bounds(p.window_width.zip(p.window_height)) } else { display };
        let mut panel = Panel { permits: Default::default(), graphics: Default::default(), viewport, lang, rm, pixels: Default::default(), items: Vec::new(), small: Vec::new() };
        let owner = format!("P{} {}", p.id, p.name);
        panel.siblings(&po.objects, &owner, Flags::default(), emit);
        panel.pixels.report(&owner, emit);
        if !panel.small.is_empty() {
            emit(
                99090,
                &owner,
                format!("{} touch area(s) below {MIN_TOUCH} px on one axis: {}.", panel.small.len(), panel.small.join(", ")),
            );
        }
        pairs(&panel.items, &panel.items, true, emit);
        panel.graphics.bytes = streams[&format!("{}/GraphicalObject", p.dir)].len();
        performance.graphics.insert(p.id, panel.graphics);
        permits.insert(p.id, (owner, panel.permits));
        layers.insert(p.id, panel.items);
    }
    if let Some(master) = streams
        .iter()
        .find(|(p, _)| p.ends_with("/MasterPanelManagerStream"))
        .and_then(|(_, raw)| screens::MasterPanelManager::parse(raw).ok())
    {
        for (base, model) in super::navigation::master_links(master, panels.iter().map(|p| (p.id, p.group)), |_| {}) {
            if let Some((_, back)) = permits.get(&model) {
                inherited.entry(base).or_default().extend(back.shown.iter().cloned());
            }
            if let (Some(back), Some(front)) = (layers.get(&model), layers.get(&base)) {
                pairs(back, front, false, emit);
            }
        }
    }
    for (id, (owner, evidence)) in permits {
        let missing = evidence.missing(inherited.entry(id).or_default());
        if !missing.is_empty() {
            emit(99218, &owner, format!("No direct denial text recognized for {}. Check custom interlock feedback on this panel or its master.", missing.join(", ")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        objects::EMPTY_EXTENSION,
        swx, validator, vdz_validate,
        widgets::{
            action::touch::{TouchOp, TouchRow, TouchSpecial, VERSION},
            lamp::LampSpec,
        },
    };
    use std::path::Path;
    #[test]
    fn permit_feedback_distinguishes_status_and_denial() {
        use crate::widgets::expr::Expr;
        let mut audit = PermitMessages::default();
        audit.control("A", &Expr::parse_cond("Cell_IP_OK == 1 && Cell_PLC_ComOK == 1 && _UserLevel >= 1").unwrap());
        audit.control("B", &Expr::cond("Ready"));
        audit.message(&anim::Expr::parse_cond("Cell_IP_OK == 1").unwrap());
        audit.message(&anim::Expr::parse_cond("Cell_PLC_ComOK == 1 && Ready == 0").unwrap());
        assert_eq!(audit.missing(&BTreeSet::new()).len(), 3);
        audit.message(&anim::Expr::parse_cond("Cell_PLC_ComOK != 1").unwrap());
        audit.message(&anim::Expr::parse_cond("_UserLevel < 1").unwrap());
        assert_eq!(audit.missing(&BTreeSet::new()).len(), 1);
        assert!(audit.missing(&BTreeSet::from(["cell_ip_ok".into()])).is_empty());
    }

    fn rect(name: &str, r: [i32; 4], touch: bool, transparent: bool) -> Node {
        let (w, h) = Rect(r).size();
        let r = [r[0], r[1], w, h];
        let mut shape = Rectangle::default_rectangle(w, h);
        shape.shape = RecShape::Normal;
        shape.fore_trans = transparent as u32;
        shape.line_trans = transparent as u32;
        let mut n =
            Node::new_leaf(anim::guid("{3BE64A91-D329-4653-9891-AA4EE97464C2}"), name, r, &EMPTY_EXTENSION, &shape.write()).unwrap();
        if touch {
            TouchAnimation {
                version: VERSION,
                extent: anim::Extent::DEFAULT,
                reverse: false,
                touch_buzzer: true,
                output_buzzer: true,
                enable_touch: true,
                f_select_version: 2,
                rows: vec![TouchRow {
                    always_condition: 0,
                    condition: None,
                    internal_id: 1,
                    op: TouchOp::Special(TouchSpecial::ChangePanel(1)),
                }],
            }
            .set_on_node(&mut n)
            .unwrap();
        }
        n
    }
    fn findings(nodes: &[&Node]) -> Vec<u32> {
        let mut p =
            Panel { permits: Default::default(), graphics: Default::default(), viewport: bounds(Some((100, 50))), lang: None, rm: None, pixels: Default::default(), items: vec![], small: vec![] };
        let mut out = vec![];
        let mut emit = |c, _: &str, _: String| out.push(c);
        for n in nodes {
            p.visit(n, None, "P1", Flags::default(), &mut emit);
        }
        pairs(&p.items, &p.items, true, &mut emit);
        out
    }
    #[test]
    fn inclusive_geometry_and_real_touch_rows() {
        let r = rect("Run", [0, 0, 19, 19], true, false);
        let beside = rect("Stop", [20, 0, 39, 19], true, false);
        let crossing = rect("Reset", [15, 0, 34, 19], true, false);
        let cover = rect("Mask", [0, 0, 24, 24], false, false);
        assert!(findings(&[&cover, &r, &beside]).is_empty());
        assert_eq!(findings(&[&r, &crossing]), [99091]);
        assert_eq!(findings(&[&r, &cover]), [99092]);
        assert_eq!(findings(&[&rect("Hidden", [0, 0, 19, 19], true, true)]), [99096]);
        assert_eq!(findings(&[&rect("Edge", [81, 0, 100, 19], true, false)]), [99089]);
        assert!(findings(&[&rect("Edge", [80, 0, 99, 19], true, false)]).is_empty());
    }
    #[test]
    fn popup_size_and_gp_text_metrics() {
        assert_eq!(bounds(resolution("320x240")), Some(Rect([0, 0, 319, 239])));
        assert_eq!(bounds(resolution("Unknown")), None);
        assert_eq!(resolution("320 x 240 (QVGA)"), Some((320, 240)));
        assert_eq!(required("AB\r\nC", &Font::gp_sized(9, false, 6, 10), 2), Some((12, 22)));
        assert_eq!(required("AB", &Font::truetype("Arial", 12, false), 0), None);
    }
    #[test]
    fn quality_gate_requires_distinct_positive_conjuncts() {
        let flag = "Area_Q_Pressure";
        assert!(requires_quality("(A || B) && Area_Q_Pressure == 1", flag));
        assert!(!requires_quality("Area_Q_Pressure == 1 || B", flag));
        assert!(!requires_quality("OtherArea_Q_Pressure == 1", flag));
        assert!(!requires_quality("Area_Q_Pressure != 1", flag));
    }
    #[test]
    fn paired_state_requires_matching_conditions_and_full_coverage() {
        let mut back = rect("State", [0, 0, 49, 14], false, false);
        anim::set_visibility_expr(&mut back, Some("Signal == 1")).unwrap();
        let label = |condition, width| {
            let mut node = Node::new_leaf(
                anim::guid("{CFD4B0CC-678F-4F78-980C-24C14CBE68E1}"),
                "Label", [0, 1, width, 10], &EMPTY_EXTENSION, &Text::default_text("").write(),
            ).unwrap();
            anim::set_visibility_expr(&mut node, Some(condition)).unwrap();
            node
        };
        assert!(state_background(&back, &label("Signal == 1", 48)).is_some());
        assert!(state_background(&back, &label("Signal == 0", 48)).is_none());
        assert!(state_background(&back, &label("Signal == 1", 60)).is_none());
    }
    #[test]
    fn conditional_overlay_and_equivalent_navigation() {
        let r = rect("Control", [0, 0, 19, 19], true, false);
        let mut mask = rect("Mask", [0, 0, 24, 24], false, false);
        let ext = anim::write_ext(&[Animation::Visibility(anim::Visibility::by_var("Mode", false))]).unwrap();
        mask = Node::new_leaf(anim::guid("{3BE64A91-D329-4653-9891-AA4EE97464C2}"), "Mask", mask.rect(), &ext, mask.class_data()).unwrap();
        assert!(findings(&[&r, &mask]).is_empty());
        let item = |p| Item { owner: "Menu".into(), rect: Rect(r.rect()), touch: true, opaque: false, destination: Some(p) };
        pairs(&[item(2)], &[item(2)], false, &mut |_, _, m| panic!("{m}"));
        let mut codes = vec![];
        pairs(&[item(2)], &[item(3)], false, &mut |c, _, _| codes.push(c));
        assert_eq!(codes, [99091]);
    }
    #[test]
    fn repeated_lamp_states_and_distinct_labels() {
        let mut spec = LampSpec::bool("Running");
        let check = |l: Lamp| {
            let node = Node::new_leaf(
                anim::guid("{F8D146D0-E08B-4233-ACF8-67AC80415EBA}"),
                "Lamp",
                [0, 0, 19, 19],
                &EMPTY_EXTENSION,
                &l.to_bytes(),
            )
            .unwrap();
            findings(&[&node])
        };
        assert!(check(Lamp::new_bool(&spec)).is_empty());
        spec.states[1] = spec.states[0];
        assert_eq!(check(Lamp::new_bool(&spec)), [99095]);
        spec.labels = crate::widgets::lamp::LampLabels::PerState(vec!["Off", "On"]);
        assert!(check(Lamp::new_bool(&spec)).is_empty());
        spec.labels = crate::widgets::lamp::LampLabels::None;
        spec.states.push(spec.invalid);
        assert_eq!(check(Lamp::new_word_by_value(&spec)), [99095]);
        spec.labels = crate::widgets::lamp::LampLabels::Static("Mode");
        spec.states[1] = crate::widgets::lamp::LampColors::fill(0xFF00);
        assert!(check(Lamp::new_word_by_value(&spec)).is_empty());
    }
    #[test]
    fn localized_text_and_small_targets_in_both_reports() {
        let mut c = swx::open_vdz(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let (path, l) = crate::langdb::load(&mut c, 0).unwrap();
        let mut l = l.unwrap();
        l.add_language("Italian", None, None).unwrap();
        let mut text = Text::default_text("");
        text.string_id = l.add_with_font("CMT11", Some(&Font::gp_sized(9, true, 6, 10).to_bytes())).unwrap();
        l.set_for_language(1, text.string_id, "Confermare").unwrap();
        swx::write_stream(&mut c, &path, &l.b).unwrap();
        text.save_flags = 0;
        text.languages = None;
        text.back_color = Color::BLACK;
        text.back_trans = 0;
        let n =
            Node::new_leaf(anim::guid("{CFD4B0CC-678F-4F78-980C-24C14CBE68E1}"), "Title", [0, 0, 30, 15], &EMPTY_EXTENSION, &text.write())
                .unwrap();
        let streams = swx::all_streams(&mut c).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        let p = screens::screens(&streams).into_iter().find(|p| p.group == screens::BASE).unwrap();
        let po =
            PanelObjects { version: 1, objects: vec![([0; 16], n), ([1; 16], rect("Tiny", [0, 20, 9, 29], true, false))], footer: vec![] };
        swx::write_stream(&mut c, &format!("{}/GraphicalObject", p.dir), &po.stream()).unwrap();
        let a = validator::collect_cfb(&mut c, None, None).unwrap();
        let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
        for code in [99090, 99093, 99094, 99232] {
            assert_eq!(a.diagnostics.iter().filter(|d| d.code == code).count(), 1, "{:?}", a.diagnostics);
            assert_eq!(b.diagnostics.iter().filter(|d| d.code == Some(code) && d.rule == "visual_integrity").count(), 1);
        }
        assert!(a.diagnostics.iter().any(|d| d.code == 99093 && d.line.contains("Italian")));
    }
}
