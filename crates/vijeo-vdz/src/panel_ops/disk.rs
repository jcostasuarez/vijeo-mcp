//! Conversion of new objects to on-disk `.SwxCF` format, text editing in `LangTable`, and offline SmartObjects.

use std::collections::{BTreeMap, HashMap};

use crate::langdb::LangTable;
use crate::objects::{Node, PanelObjects};
use crate::tagdb::{prop, Prop, TagDb};
use crate::widgets::alarm_summary::{self, AlarmSummary};
use crate::widgets::anim;
use crate::widgets::bargraph::{self, BarGraph};
use crate::widgets::display::{self, DataDisplay};
use crate::widgets::expr;
use crate::widgets::hmi::{ImageInfo, LabelStorage};
use crate::widgets::lamp::{self, Lamp};
use crate::widgets::meter::{self, Meter};
use crate::widgets::nativelist::NativeList;
use crate::widgets::shapes;
use crate::widgets::smartobj::{self, PropInput, PropValue};
use crate::widgets::switch::{self, Switch};
use crate::widgets::trend::{self, TrendGraph};

use super::links::{resolve_expr_oid, resolve_node_links, resolve_var_link};
use super::Cfb;

// ---------------------------------------------------------------------------------------------------------------
// Conversion of new objects (clipboard save_flags=9) to on-disk format (.SwxCF save_flags=0)
// ---------------------------------------------------------------------------------------------------------------

fn convert_labels_to_disk(labels: &mut LabelStorage, lang: &mut LangTable) -> Result<(), String> {
    for l in &mut labels.labels {
        if let Some(list) = l.texts.take() {
            let item = list.items.first();
            let txt = item.map(|d| if d.text_null { "" } else { d.text.as_str() }).unwrap_or("");
            let font_bytes = item.and_then(|d| d.font.as_ref()).map(|f| {
                let mut w = crate::widgets::bin::Writer::new();
                f.write(&mut w);
                w.o
            });
            l.string_id = lang.add_with_font(txt, font_bytes.as_deref())?;
        }
    }
    if let Some(r) = &mut labels.numeric_font {
        r.copy = None;
    }
    if let Some(r) = &mut labels.text_library {
        r.copy = None;
    }
    if let Some(r) = &mut labels.font_library {
        r.copy = None;
    }
    Ok(())
}

fn empty_managed_image() -> ImageInfo {
    ImageInfo::Managed { tag: 1, id: String::new(), value: 0 }
}

fn convert_image_to_disk(img: &mut ImageInfo) -> Result<(), String> {
    match img {
        ImageInfo::Managed { .. } => Ok(()),
        ImageInfo::Embedded { name, data } if name.is_empty() && data.is_none() => {
            *img = empty_managed_image();
            Ok(())
        }
        ImageInfo::Embedded { name, .. } => {
            Err(format!("embedded image '{name}' requires registration in BitmapManager (use panel_insert in Vijeo)"))
        }
    }
}

/// Converts a node created by `build::new_object` (clipboard format `save_flags = 9`) to on-disk `.SwxCF` format
/// (`save_flags = 0`, texts in `LangTable`, `ImageInfo::Managed`, `Style::Name`, `Input.extra`, real OIDs).
pub(super) fn convert_new_node_to_disk(
    node: &mut Node,
    db: &TagDb,
    lang: &mut LangTable,
    alarm_groups: &[(u32, String)],
    parts: &mut super::native_parts::NativeParts,
) -> Result<(), String> {
    match node.kind().as_str() {
        "Text" => {
            let mut t = shapes::Text::parse(node.class_data())?;
            let txt = t.text().unwrap_or("").to_owned();
            let font_bytes = t
                .languages
                .as_ref()
                .and_then(|l| l.entries.first())
                .map(|e| e.font.as_ref().unwrap_or(&e.language_font).to_bytes());
            t.string_id = lang.add_with_font(&txt, font_bytes.as_deref())?;
            t.save_flags = 0;
            t.languages = None;
            node.set_class_data(&t.write())?;
        }
        "Switch" => {
            let mut s = Switch::parse(node.class_data())?;
            convert_labels_to_disk(&mut s.labels, lang)?;
            for img in &mut s.images.images {
                convert_image_to_disk(img)?;
            }
            convert_image_to_disk(&mut s.overlay_on)?;
            convert_image_to_disk(&mut s.overlay_off)?;
            s.style = match s.style {
                switch::Style::Part(p) => switch::Style::Name(parts.register(1, &p)?),
                switch::Style::Name(n) => switch::Style::Name(n),
            };
            s.save_flags = 0;
            node.set_class_data(&s.to_bytes())?;
        }
        "Lamp" => {
            let mut l = Lamp::parse(node.class_data())?;
            convert_labels_to_disk(&mut l.labels, lang)?;
            for img in &mut l.images.images {
                convert_image_to_disk(img)?;
            }
            l.style = match l.style {
                lamp::Style::Native(p) => lamp::Style::Name(parts.register(2, &p)?),
                lamp::Style::Name(n) => lamp::Style::Name(n),
            };
            l.save_flags = 0;
            node.set_class_data(&l.to_bytes())?;
        }
        "DataDisplay" => {
            let mut d = DataDisplay::parse(node.class_data())?;
            convert_labels_to_disk(&mut d.labels, lang)?;
            if let Some(num) = &mut d.numeric {
                if let Some(ut) = num.unit_texts.take() {
                    let txt = ut.items.first().map(|x| if x.text_null { "" } else { x.text.as_str() }).unwrap_or("");
                    num.unit_id = lang.add(txt)?;
                }
            }
            if let Some(inp) = &mut d.input {
                if inp.extra.is_none() {
                    inp.extra = Some((0xFFFF, 0));
                }
            }
            d.style = match d.style {
                display::Style::Native(p) => display::Style::Name(parts.register(4, &p)?),
                display::Style::Name(n) => display::Style::Name(n),
            };
            d.save_flags = 0;
            node.set_class_data(&d.to_bytes())?;
        }
        "BarGraph" => {
            let mut bg = BarGraph::parse(node.class_data())?;
            convert_labels_to_disk(&mut bg.labels, lang)?;
            bg.style_name = parts.gauge(&bg.style_name, 0x40)?;
            bg.save_flags = 0;
            node.set_class_data(&bg.write())?;
        }
        "Meter" => {
            let mut m = Meter::parse(node.class_data())?;
            convert_labels_to_disk(&mut m.labels, lang)?;
            m.style_name = parts.gauge(&m.style_name, 0x20)?;
            m.save_flags = 0;
            node.set_class_data(&m.write())?;
        }
        "AlarmSummary" => {
            let mut a = AlarmSummary::parse(node.class_data())?;
            if a.alarm_group_name.is_empty() {
                // Preserve the default group order from TagDatabase, but resolve its NameServer ID.
                a.alarm_group_name = db.alarm_groups().into_iter().next()
                    .or_else(|| alarm_groups.first().cloned())
                    .ok_or("target has no alarm groups")?.1;
            }
            a.bind_group(alarm_groups)?;
            for lbl in a.labels_mut() {
                if let Some(list) = lbl.texts.take() {
                    let item = list.items.first();
                    let txt = item.map(|d| if d.text_null { "" } else { d.text.as_str() }).unwrap_or("");
                    let font_bytes = item.and_then(|d| d.font.as_ref()).map(|f| {
                        let mut w = crate::widgets::bin::Writer::new();
                        f.write(&mut w);
                        w.o
                    });
                    lbl.string_id = lang.add_with_font(txt, font_bytes.as_deref())?;
                }
                lbl.save_flags = 0;
            }
            a.clip_alarm_group = None;
            node.set_class_data(&a.write())?;
        }
        "Rectangle" | "Circle" | "Line" | "Arc" | "Polyline" | "Polygon" | "TrendGraph" => {}
        other => return Err(format!("offline creation is not supported for type '{other}'")),
    }
    resolve_node_links(node, db)
}

/// Duplicates `string_id`s of a node copied from another panel in the same target so the new object gets
/// its own entries in `LangTable` and does not share IDs with the original.
pub(super) fn clone_node_lang_strings(node: &mut Node, lang: &mut LangTable) -> Result<(), String> {
    let mut remapped = HashMap::new();
    clone_node_lang_strings_with_map(node, lang, &mut remapped)?;
    Ok(())
}

/// Duplicates all on-disk `string_id`s across every object in `po`, allocating fresh `LangTable` entries
/// per top-level object so a cloned panel never shares `LangManagerData` IDs with its source panel.
/// Returns the number of `string_id` references rewritten.
pub(crate) fn clone_panel_lang_strings(po: &mut PanelObjects, lang: &mut LangTable) -> Result<usize, String> {
    let mut total = 0;
    for (_, node) in &mut po.objects {
        let mut remapped = HashMap::new();
        total += clone_node_lang_strings_with_map(node, lang, &mut remapped)?;
    }
    Ok(total)
}

/// Returns `true` if any object in `po` references an on-disk `string_id` in `LangTable`.
pub(crate) fn panel_has_lang_string_ids(po: &PanelObjects) -> bool {
    let mut ids = Vec::new();
    for (_, node) in &po.objects {
        collect_all_string_ids(node, &mut ids);
        if !ids.is_empty() {
            return true;
        }
    }
    false
}

/// Collects all unique on-disk `string_id`s referenced anywhere inside `po`.
#[cfg(test)]
pub(crate) fn collect_panel_string_ids(po: &PanelObjects) -> Vec<u32> {
    let mut ids = Vec::new();
    for (_, node) in &po.objects {
        collect_all_string_ids(node, &mut ids);
    }
    ids
}

fn clone_node_lang_strings_with_map(
    node: &mut Node,
    lang: &mut LangTable,
    remapped: &mut HashMap<u32, u32>,
) -> Result<usize, String> {
    remap_node_lang_string_ids(node, &mut |id| {
        if let Some(&mapped) = remapped.get(&id) {
            return Ok(Some(mapped));
        }
        if lang.has(id) {
            let new_id = lang.clone_entry(id)?;
            remapped.insert(id, new_id);
            return Ok(Some(new_id));
        }
        Ok(None)
    })
}

/// Copies all on-disk `string_id`s referenced by `node` (and its children) from `src_lang`
/// into `dst_lang`, preserving localized texts AND per-entry `CLanguageFont` v4 overrides,
/// and rewrites every `string_id` in `node` to its freshly allocated ID in `dst_lang`.
///
/// Returns the number of `string_id` references rewritten.
pub(super) fn copy_node_lang_strings_from(
    node: &mut Node,
    src_lang: &LangTable,
    dst_lang: &mut LangTable,
    remapped: &mut HashMap<u32, u32>,
) -> Result<usize, String> {
    let src_names = src_lang.language_names();
    let dst_names = dst_lang.language_names();
    let lang_map: Vec<usize> = dst_names
        .iter()
        .enumerate()
        .map(|(dst_li, dst_name)| {
            src_names
                .iter()
                .position(|sn| sn.eq_ignore_ascii_case(dst_name))
                .or_else(|| (dst_li < src_lang.languages as usize).then_some(dst_li))
                .unwrap_or(0)
        })
        .collect();

    remap_node_lang_string_ids(node, &mut |src_id| {
        if let Some(&mapped) = remapped.get(&src_id) {
            return Ok(Some(mapped));
        }
        if !src_lang.has(src_id) {
            return Ok(None);
        }
        let texts_owned: Vec<String> = lang_map
            .iter()
            .map(|&src_li| {
                src_lang
                    .text_for_language(src_li, src_id)
                    .or_else(|| src_lang.text(src_id))
                    .unwrap_or("")
                    .to_owned()
            })
            .collect();
        let fonts: Vec<Option<Vec<u8>>> = lang_map
            .iter()
            .map(|&src_li| {
                src_lang
                    .font_of_for_language(src_li, src_id)
                    .or_else(|| src_lang.font_of(src_id))
            })
            .collect();
        let text_refs: Vec<&str> = texts_owned.iter().map(String::as_str).collect();
        let new_id = dst_lang.add_localized_with_font(&text_refs, fonts[0].as_deref())?;
        for (dst_li, f) in fonts.iter().enumerate().skip(1) {
            if *f != fonts[0] {
                dst_lang.set_font_for_language(dst_li, new_id, f.as_deref())?;
            }
        }
        remapped.insert(src_id, new_id);
        Ok(Some(new_id))
    })
}

/// Visits every on-disk `string_id` in `node` and its children, invoking `remap(old_id)`.
/// When `remap` returns `Ok(Some(new_id))`, updates the field in place and counts it.
pub(super) fn remap_node_lang_string_ids(
    node: &mut Node,
    remap: &mut impl FnMut(u32) -> Result<Option<u32>, String>,
) -> Result<usize, String> {
    let mut count = 0usize;
    let mut apply_id = |id: &mut u32| -> Result<bool, String> {
        if *id == u32::MAX {
            return Ok(false);
        }
        if let Some(new_id) = remap(*id)? {
            *id = new_id;
            count += 1;
            return Ok(true);
        }
        Ok(false)
    };
    match node.kind().as_str() {
        "Text" => {
            let data = node.class_data();
            if let Ok(mut t) = shapes::Text::parse(data) {
                if t.languages.is_none() && apply_id(&mut t.string_id)? {
                    node.set_class_data(&t.write())?;
                }
            } else if data.len() >= 50 && data.get(..4) == Some(&10u32.to_le_bytes()[..]) {
                // Text v10 (6.1/6.2 projects): string_id is at offset 0x2E, save_flags at 0x32.
                let save_flags = data.get(50..54).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0);
                if save_flags & 1 == 0 {
                    let mut id = u32::from_le_bytes(data[46..50].try_into().unwrap());
                    if apply_id(&mut id)? {
                        let mut updated = data.to_vec();
                        updated[46..50].copy_from_slice(&id.to_le_bytes());
                        node.set_class_data(&updated)?;
                    }
                }
            }
        }
        "Switch" => {
            if let Ok(mut s) = Switch::parse(node.class_data()) {
                let mut changed = false;
                for l in &mut s.labels.labels {
                    if l.texts.is_none() && apply_id(&mut l.string_id)? {
                        changed = true;
                    }
                }
                if changed {
                    node.set_class_data(&s.to_bytes())?;
                }
            }
        }
        "Lamp" => {
            if let Ok(mut l) = Lamp::parse(node.class_data()) {
                let mut changed = false;
                for lb in &mut l.labels.labels {
                    if lb.texts.is_none() && apply_id(&mut lb.string_id)? {
                        changed = true;
                    }
                }
                if changed {
                    node.set_class_data(&l.to_bytes())?;
                }
            }
        }
        "DataDisplay" => {
            if let Ok(mut d) = DataDisplay::parse(node.class_data()) {
                let mut changed = false;
                if let Some(num) = &mut d.numeric {
                    if num.unit_texts.is_none() && apply_id(&mut num.unit_id)? {
                        changed = true;
                    }
                }
                for lb in &mut d.labels.labels {
                    if lb.texts.is_none() && apply_id(&mut lb.string_id)? {
                        changed = true;
                    }
                }
                if changed {
                    node.set_class_data(&d.to_bytes())?;
                }
            }
        }
        "BarGraph" => {
            if let Ok(mut bg) = BarGraph::parse(node.class_data()) {
                let mut changed = false;
                for lb in &mut bg.labels.labels {
                    if lb.texts.is_none() && apply_id(&mut lb.string_id)? {
                        changed = true;
                    }
                }
                if changed {
                    node.set_class_data(&bg.write())?;
                }
            }
        }
        "Meter" => {
            if let Ok(mut m) = Meter::parse(node.class_data()) {
                let mut changed = false;
                for lb in &mut m.labels.labels {
                    if lb.texts.is_none() && apply_id(&mut lb.string_id)? {
                        changed = true;
                    }
                }
                if changed {
                    node.set_class_data(&m.write())?;
                }
            }
        }
        "AlarmSummary" => {
            if let Ok(mut a) = AlarmSummary::parse(node.class_data()) {
                let mut changed = false;
                for lb in a.labels_mut() {
                    if lb.texts.is_none() && apply_id(&mut lb.string_id)? {
                        changed = true;
                    }
                }
                if changed {
                    node.set_class_data(&a.write())?;
                }
            }
        }
        _ => {}
    }
    let is_so = smartobj::item_id(node).is_some() || node.kind() == "SmartObject";
    let group_ver = node.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    if let Node::Group { children, tail, .. } = node {
        if is_so {
            if let Some(v) = group_ver {
                if let Ok(mut t) = smartobj::Tail::parse(v, tail) {
                    let mut changed = false;
                    for p in &mut t.props {
                        if let PropValue::Texts { string_id, texts: None } = &mut p.value {
                            if apply_id(string_id)? {
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        *tail = t.write();
                    }
                }
            }
        }
        for (_, c) in children {
            count += remap_node_lang_string_ids(c, remap)?;
        }
    }
    Ok(count)
}

// ---------------------------------------------------------------------------------------------------------------
// Reading/editing text of on-disk nodes via LangTable (`SetText` / `Replace`)
// ---------------------------------------------------------------------------------------------------------------

/// Collects the `string_id`s of the node itself (without descending into children).
pub(super) fn own_string_ids(n: &Node) -> Vec<u32> {
    let mut ids = Vec::new();
    let mut push = |id: u32| {
        if id != u32::MAX && !ids.contains(&id) {
            ids.push(id);
        }
    };
    let data = n.class_data();
    match n.kind().as_str() {
        "Text" => {
            if let Ok(t) = shapes::Text::parse(data) {
                if t.languages.is_none() {
                    push(t.string_id);
                }
            } else if data.len() >= 50 && data.get(..4) == Some(&10u32.to_le_bytes()[..]) {
                // Text v10 (6.1/6.2 projects): string_id is at the same offset 0x2E.
                let save_flags = data.get(50..54).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0);
                if save_flags & 1 == 0 {
                    let id = u32::from_le_bytes(data[46..50].try_into().unwrap());
                    push(id);
                }
            }
        }
        "Switch" => {
            if let Ok(s) = Switch::parse(data) {
                for l in &s.labels.labels {
                    if l.texts.is_none() {
                        push(l.string_id);
                    }
                }
            }
        }
        "Lamp" => {
            if let Ok(l) = Lamp::parse(data) {
                for lb in &l.labels.labels {
                    if lb.texts.is_none() {
                        push(lb.string_id);
                    }
                }
            }
        }
        "DataDisplay" => {
            if let Ok(d) = DataDisplay::parse(data) {
                if let Some(num) = &d.numeric {
                    if num.unit_texts.is_none() {
                        push(num.unit_id);
                    }
                }
                for lb in &d.labels.labels {
                    if lb.texts.is_none() {
                        push(lb.string_id);
                    }
                }
            }
        }
        "BarGraph" => {
            if let Ok(bg) = BarGraph::parse(data) {
                for lb in &bg.labels.labels {
                    if lb.texts.is_none() {
                        push(lb.string_id);
                    }
                }
            }
        }
        "Meter" => {
            if let Ok(m) = Meter::parse(data) {
                for lb in &m.labels.labels {
                    if lb.texts.is_none() {
                        push(lb.string_id);
                    }
                }
            }
        }
        "AlarmSummary" => {
            if let Ok(a) = AlarmSummary::parse(data) {
                for id in a.disk_string_ids() {
                    push(id);
                }
            }
        }
        _ => {}
    }
    if let Node::Group { tail, .. } = n {
        if smartobj::item_id(n).is_some() || n.kind() == "SmartObject" {
            if let Some(v) = n.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap())) {
                if let Ok(t) = smartobj::Tail::parse(v, tail) {
                    for p in &t.props {
                        if let PropValue::Texts { string_id, texts: None } = &p.value {
                            push(*string_id);
                        }
                    }
                }
            }
        }
    }
    ids
}

pub(super) fn collect_all_string_ids(n: &Node, out: &mut Vec<u32>) {
    for id in own_string_ids(n) {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    for (_, c) in n.children() {
        collect_all_string_ids(c, out);
    }
}

pub(super) fn set_text_offline(n: &mut Node, lang: &mut LangTable, old: &str, new: &str) -> Result<(usize, bool), String> {
    let mut hits = 0;
    for id in own_string_ids(n) {
        let mut matched = false;
        for li in 0..lang.languages as usize {
            if lang.text_for_language(li, id) == Some(old) {
                lang.set_for_language(li, id, new)?;
                matched = true;
            }
        }
        if matched {
            hits += 1;
        }
    }
    let lang_changed = hits > 0;
    if hits == 0 {
        hits += n.set_text(old, new)?;
    }
    Ok((hits, lang_changed))
}

/// Bind only on an explicit group edit or cross-project copy. Unrelated edits
/// must preserve existing ID/name discrepancies for review.
pub(super) fn bind_alarm_summaries(n: &mut Node, groups: &[(u32, String)]) -> Result<(), String> {
    if n.kind() == "AlarmSummary" {
        let mut a = AlarmSummary::parse(n.class_data())?;
        a.bind_group(groups)?;
        n.set_class_data(&a.write())?;
    }
    if let Node::Group { children, .. } = n {
        for (_, child) in children {
            bind_alarm_summaries(child, groups)?;
        }
    }
    Ok(())
}

fn resolve_alarm_group_name(alarm_groups: &[(u32, String)], query: &str) -> Result<String, String> {
    if alarm_groups.is_empty() {
        let q = query.trim();
        if q.is_empty() {
            return Err("alarm group name cannot be empty".into());
        }
        return Ok(q.to_owned());
    }
    smartobj::resolve_alarm_group_id(alarm_groups, query).map(|(_, name)| name)
}

pub(super) fn is_anim_property_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "variable"
            | "var"
            | "tag"
            | "value"
            | "value_expr"
            | "valueexpr"
            | "data_type"
            | "numeric_type"
            | "variable_type"
            | "datatype"
            | "numerictype"
            | "type"
            | "format"
            | "numeric_format"
            | "display_format"
            | "whole_digits"
            | "digits"
            | "integer_digits"
            | "wholedigits"
            | "integerdigits"
            | "decimal_digits"
            | "decimals"
            | "decimal_places"
            | "decimaldigits"
            | "decimalplaces"
            | "fraction"
            | "precision"
            | "zero_suppress"
            | "zerosuppress"
            | "suppress_leading_zeros"
            | "round_off"
            | "roundoff"
            | "display_length"
            | "length"
            | "displaylength"
            | "input_status"
            | "inputstatustag"
            | "input_status_tag"
            | "interlock"
            | "interlock_tag"
            | "interlocktag"
            | "visibility"
            | "visibility_control"
            | "visibilitycontrol"
    )
}

/// Replaces `old` with `new` inside structured expressions, alarm summaries, animations, and raw
/// node strings recursively on `n`. When `new.contains(old)`, snapshots updated structured fields
/// before raw string replacement so already-replaced expressions/groups are never double-replaced.
/// Returns `(hits, needs_link_resolution)`.
pub(super) fn replace_node_structured_and_raw(
    n: &mut Node,
    alarm_groups: &[(u32, String)],
    old: &str,
    new: &str,
) -> Result<(usize, bool), String> {
    let mut hits = 0;
    let mut needs_resolve = false;
    let overlap = new.contains(old);

    let mut saved_switch = None;
    let mut saved_dd = None;
    let mut saved_nl = None;
    let mut saved_lamp = None;
    let mut saved_bg = None;
    let mut saved_meter = None;
    let mut saved_trend = None;
    let mut saved_alarm_group = None;

    match n.kind().as_str() {
        "Switch" => {
            let sh = switch::replace_switch_expressions(n, old, new)?;
            if sh > 0 {
                hits += sh;
                needs_resolve = true;
                if overlap {
                    saved_switch = Switch::parse(n.class_data()).ok();
                }
            }
        }
        "DataDisplay" => {
            let dh = expr::replace_data_display_expressions(n, old, new)?;
            if dh > 0 {
                hits += dh;
                needs_resolve = true;
                if overlap {
                    saved_dd = DataDisplay::parse(n.class_data()).ok();
                }
            }
        }
        "NativeList" => {
            let nh = expr::replace_native_list_expressions(n, old, new)?;
            if nh > 0 {
                hits += nh;
                needs_resolve = true;
                if overlap {
                    saved_nl = NativeList::parse(n.class_data()).ok();
                }
            }
        }
        "Lamp" => {
            let lh = lamp::replace_lamp_expressions(n, old, new)?;
            if lh > 0 {
                hits += lh;
                needs_resolve = true;
                if overlap {
                    saved_lamp = Lamp::parse(n.class_data()).ok();
                }
            }
        }
        "BarGraph" => {
            let bh = bargraph::replace_bargraph_expressions(n, old, new)?;
            if bh > 0 {
                hits += bh;
                needs_resolve = true;
                if overlap {
                    saved_bg = BarGraph::parse(n.class_data()).ok();
                }
            }
        }
        "Meter" => {
            let mh = meter::replace_meter_expressions(n, old, new)?;
            if mh > 0 {
                hits += mh;
                needs_resolve = true;
                if overlap {
                    saved_meter = Meter::parse(n.class_data()).ok();
                }
            }
        }
        "TrendGraph" => {
            let th = trend::replace_trend_expressions(n, old, new)?;
            if th > 0 {
                hits += th;
                needs_resolve = true;
                if overlap {
                    saved_trend = TrendGraph::parse(n.class_data()).ok();
                }
            }
        }
        "AlarmSummary" => {
            let ah = alarm_summary::replace_alarm_group(n, old, new, |q| resolve_alarm_group_name(alarm_groups, q))?;
            if ah > 0 {
                bind_alarm_summaries(n, alarm_groups)?;
                hits += ah;
                if overlap {
                    saved_alarm_group = AlarmSummary::parse(n.class_data()).ok().map(|a| a.alarm_group_name);
                }
            }
        }
        _ => {}
    }

    let anim_hits = anim::replace_expressions(n, old, new)?;
    let saved_ext = if anim_hits > 0 {
        hits += anim_hits;
        needs_resolve = true;
        if overlap {
            n.extension().map(|b| b.to_vec())
        } else {
            None
        }
    } else {
        None
    };

    let raw_hits = n.replace(old, new)?;
    if raw_hits > 0 {
        needs_resolve = true;
        if overlap {
            if let Some(sw_saved) = saved_switch {
                if let Ok(mut sw) = Switch::parse(n.class_data()) {
                    sw.interlock = sw_saved.interlock;
                    sw.visibility = sw_saved.visibility;
                    sw.lamp = sw_saved.lamp;
                    sw.monitor = sw_saved.monitor;
                    sw.blink = sw_saved.blink;
                    sw.mask = sw_saved.mask;
                    n.set_class_data(&sw.to_bytes())?;
                }
            } else if let Some(dd_saved) = saved_dd {
                if let Ok(mut dd) = DataDisplay::parse(n.class_data()) {
                    dd.variable = dd_saved.variable;
                    dd.interlock = dd_saved.interlock;
                    dd.visibility = dd_saved.visibility;
                    dd.blink = dd_saved.blink;
                    dd.hihi = dd_saved.hihi;
                    dd.hi = dd_saved.hi;
                    dd.lo = dd_saved.lo;
                    dd.lolo = dd_saved.lolo;
                    dd.input = dd_saved.input;
                    n.set_class_data(&dd.to_bytes())?;
                }
            } else if let Some(nl_saved) = saved_nl {
                if let Ok(mut nl) = NativeList::parse(n.class_data()) {
                    nl.variable = nl_saved.variable;
                    nl.interlock = nl_saved.interlock;
                    nl.visibility = nl_saved.visibility;
                    nl.blink = nl_saved.blink;
                    n.set_class_data(&nl.write())?;
                }
            } else if let Some(lamp_saved) = saved_lamp {
                if let Ok(mut l) = Lamp::parse(n.class_data()) {
                    l.source = lamp_saved.source;
                    l.visibility = lamp_saved.visibility;
                    l.blink = lamp_saved.blink;
                    n.set_class_data(&l.to_bytes())?;
                }
            } else if let Some(bg_saved) = saved_bg {
                if let Ok(mut bg) = BarGraph::parse(n.class_data()) {
                    bg.variable = bg_saved.variable;
                    bg.min_expr = bg_saved.min_expr;
                    bg.max_expr = bg_saved.max_expr;
                    bg.scale_expr = bg_saved.scale_expr;
                    n.set_class_data(&bg.write())?;
                }
            } else if let Some(meter_saved) = saved_meter {
                if let Ok(mut m) = Meter::parse(n.class_data()) {
                    m.variable = meter_saved.variable;
                    m.min_expr = meter_saved.min_expr;
                    m.max_expr = meter_saved.max_expr;
                    m.scale_expr = meter_saved.scale_expr;
                    n.set_class_data(&m.write())?;
                }
            } else if let Some(trend_saved) = saved_trend {
                if let Ok(mut tg) = TrendGraph::parse(n.class_data()) {
                    tg.channels = trend_saved.channels;
                    tg.trigger_clear = trend_saved.trigger_clear;
                    tg.enable_trigger_clear = trend_saved.enable_trigger_clear;
                    n.set_class_data(&tg.write())?;
                }
            } else if let Some(grp_saved) = saved_alarm_group {
                if let Ok(mut a) = AlarmSummary::parse(n.class_data()) {
                    a.set_alarm_group(&grp_saved);
                    n.set_class_data(&a.write())?;
                }
            }
            if let Some(ext_saved) = saved_ext {
                n.set_extension(&ext_saved)?;
            }
        }
        // Only count raw hits that did not merely re-touch already-counted overlapping fields.
        if !overlap || hits == 0 {
            hits += raw_hits;
        }
    }

    if let Node::Group { children, .. } = n {
        for (_, c) in children {
            let (ch, cres) = replace_node_structured_and_raw(c, alarm_groups, old, new)?;
            hits += ch;
            needs_resolve |= cres;
        }
    }
    Ok((hits, needs_resolve))
}

pub(super) fn replace_offline(
    n: &mut Node,
    lang: &mut LangTable,
    db: &TagDb,
    old: &str,
    new: &str,
) -> Result<usize, String> {
    let alarm_groups = smartobj::alarm_group_name_ids(db);
    Ok(replace_offline_with_groups(n, lang, db, &alarm_groups, old, new)?.0)
}

pub(super) fn replace_offline_with_groups(
    n: &mut Node,
    lang: &mut LangTable,
    db: &TagDb,
    alarm_groups: &[(u32, String)],
    old: &str,
    new: &str,
) -> Result<(usize, bool), String> {
    if old.is_empty() {
        return Err("text to replace is empty".into());
    }
    let mut hits = 0;
    let mut ids = Vec::new();
    collect_all_string_ids(n, &mut ids);
    for id in ids {
        let mut matched = false;
        for li in 0..lang.languages as usize {
            if let Some(cur) = lang.text_for_language(li, id).map(str::to_owned) {
                if cur.contains(old) {
                    lang.set_for_language(li, id, &cur.replace(old, new))?;
                    matched = true;
                }
            }
        }
        if matched {
            hits += 1;
        }
    }
    let lang_changed = hits > 0;
    hits += smartobj::replace_alarm_groups(n, alarm_groups, old, new)?;
    let (node_hits, needs_resolve) = replace_node_structured_and_raw(n, alarm_groups, old, new)?;
    hits += node_hits;
    if needs_resolve {
        resolve_node_links(n, db)?;
    }
    Ok((hits, lang_changed))
}

// ---------------------------------------------------------------------------------------------------------------
// Offline SmartObject (so_flags = 0 on disk + definitions in SOManagerData)
// ---------------------------------------------------------------------------------------------------------------

pub(super) fn load_so_items(cfb: &mut Cfb, comp_dir: &str) -> BTreeMap<String, smartobj::SoItem> {
    let mut out = BTreeMap::new();
    let Some(bytes) = crate::swx::stream(cfb, &format!("{comp_dir}/SOManager/SOManagerData")) else {
        return out;
    };
    let mut r = crate::widgets::bin::Reader::new(&bytes);
    let Ok(version) = r.u32() else { return out };
    if version < 6 {
        return out;
    }
    let Ok(_flag) = r.u8() else { return out };
    let Ok(count) = r.u32() else { return out };
    if count > 4096 {
        return out;
    }
    for _ in 0..count {
        let Ok(id) = r.bstr() else { break };
        let Ok(item) = smartobj::SoItem::parse(&mut r) else { break };
        out.insert(id, item);
    }
    out
}

fn var_is_float(db: &TagDb, name: &str) -> Option<bool> {
    let want = name.trim();
    if want.is_empty() {
        return None;
    }
    let is_real_type = |ty: &str| matches!(ty.to_ascii_uppercase().as_str(), "REAL" | "FLOAT" | "LREAL");
    let find_any = |q: &str| db.find_var(q).or_else(|| db.vars.iter().find(|v| v.name.eq_ignore_ascii_case(q)));
    if let Some(v) = find_any(want) {
        let code = v.props.iter().find(|p| p.id == prop::TYPE).and_then(Prop::int);
        return Some(is_real_type(&db.data_type_name(code)));
    }
    if let Some((inst, member)) = want.rsplit_once('.') {
        if let Some(v) = find_any(inst) {
            let code = v.props.iter().find(|p| p.id == prop::TYPE).and_then(Prop::int);
            if let Some(ty) = code.and_then(|c| db.data_type(c)) {
                if let Some((_, _, m_code)) = ty.members.iter().find(|m| m.1.eq_ignore_ascii_case(member)) {
                    return Some(is_real_type(&db.data_type_name(Some(*m_code))));
                }
            }
        }
    }
    None
}

fn is_non_expr_property_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "security_group"
            | "securitygroup"
            | "buzzer"
            | "buzzer_on_touch"
            | "buzzerontouch"
            | "buzzerontouchenabled"
            | "input_enable"
            | "input_enabled"
            | "inputenable"
            | "inputmode"
            | "input_mode"
            | "input"
            | "hold_delay"
            | "holddelay"
            | "alarm_group"
            | "alarmgroup"
            | "description"
            | "data_type"
            | "numeric_type"
            | "variable_type"
            | "datatype"
            | "numerictype"
            | "type"
            | "format"
            | "numeric_format"
            | "display_format"
            | "whole_digits"
            | "digits"
            | "integer_digits"
            | "wholedigits"
            | "integerdigits"
            | "decimal_digits"
            | "decimals"
            | "decimal_places"
            | "decimaldigits"
            | "decimalplaces"
            | "fraction"
            | "precision"
            | "zero_suppress"
            | "zerosuppress"
            | "suppress_leading_zeros"
            | "display_zero"
            | "displayzero"
            | "show_zero"
            | "digit_grouping"
            | "digitgrouping"
            | "thousands_separator"
            | "grouping"
            | "round_off"
            | "roundoff"
            | "display_length"
            | "length"
            | "displaylength"
            | "font"
            | "font_type"
            | "fonttype"
            | "font_face"
            | "fontface"
            | "truetype_font_face"
            | "truetypefontface"
            | "font_size"
            | "fontsize"
            | "font_height"
            | "fontheight"
            | "font_height_or_size"
            | "fontheightorsize"
            | "font_width"
            | "fontwidth"
            | "font_style"
            | "fontstyle"
            | "font_bold"
            | "fontbold"
            | "bold"
    )
}

pub(super) fn is_font_property_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "font"
            | "font_type"
            | "fonttype"
            | "font_face"
            | "fontface"
            | "truetype_font_face"
            | "truetypefontface"
            | "font_size"
            | "fontsize"
            | "font_height"
            | "fontheight"
            | "font_height_or_size"
            | "fontheightorsize"
            | "font_width"
            | "fontwidth"
            | "font_style"
            | "fontstyle"
            | "font_bold"
            | "fontbold"
            | "bold"
    )
}

fn shapes_font_to_hmi(f: &shapes::Font) -> crate::widgets::hmi::LanguageFont {
    crate::widgets::hmi::LanguageFont {
        font_type: f.font_type,
        style: f.style,
        tt_height: f.tt_height,
        tt_width: f.tt_width,
        tt_face: f.tt_face.clone().unwrap_or_default(),
        gp_height: f.gp_height,
        gp_width: f.gp_width,
        gp_face: f.gp_face,
        b8: f.charset,
        psp_size: f.agfa_size,
        psp_face: f.agfa_face,
    }
}

fn hmi_font_to_shapes(f: &crate::widgets::hmi::LanguageFont) -> shapes::Font {
    shapes::Font {
        version: 4,
        font_type: f.font_type,
        style: f.style,
        tt_height: f.tt_height,
        tt_width: f.tt_width,
        tt_face: Some(f.tt_face.clone()),
        gp_height: f.gp_height,
        gp_width: f.gp_width,
        gp_face: f.gp_face,
        charset: f.b8,
        agfa_size: f.psp_size,
        agfa_face: f.psp_face,
    }
}

fn apply_font_to_label_storage_inline(
    labels: &mut LabelStorage,
    font_props: &BTreeMap<String, String>,
) -> Result<Option<String>, String> {
    let mut summary = None;
    for lb in &mut labels.labels {
        if let Some(list) = &mut lb.texts {
            for item in &mut list.items {
                let base = item
                    .font
                    .as_ref()
                    .map(hmi_font_to_shapes)
                    .unwrap_or_else(|| hmi_font_to_shapes(&item.base_font));
                let updated = shapes::Font::apply_properties(Some(&base), font_props)?;
                summary = Some(match &updated {
                    Some(f) => f.summary(),
                    None => "inherit".into(),
                });
                item.font = updated.as_ref().map(shapes_font_to_hmi);
            }
        }
    }
    Ok(summary)
}

/// Applies font property edits on an inline/clipboard node (`save_flags & 1 != 0`).
pub(super) fn set_font_inline(n: &mut Node, font_props: &BTreeMap<String, String>) -> Result<Vec<String>, String> {
    let kind = n.kind();
    let name_owned = n.name();
    match kind.as_str() {
        "Text" => {
            let mut t = shapes::Text::parse(n.class_data())?;
            let Some(langs) = &mut t.languages else {
                return Err(format!("'{name_owned}' has no embedded language list"));
            };
            let mut summary = String::new();
            for entry in &mut langs.entries {
                let base = entry.font.as_ref().unwrap_or(&entry.language_font);
                let updated = shapes::Font::apply_properties(Some(base), font_props)?;
                summary = updated.as_ref().map(|f| f.summary()).unwrap_or_else(|| "inherit".into());
                entry.font = updated;
            }
            n.set_class_data(&t.write())?;
            Ok(vec![format!("font → {summary}")])
        }
        "Switch" => {
            let mut s = Switch::parse(n.class_data())?;
            let sum = apply_font_to_label_storage_inline(&mut s.labels, font_props)?
                .ok_or_else(|| format!("'{name_owned}' has no embedded label texts"))?;
            n.set_class_data(&s.to_bytes())?;
            Ok(vec![format!("font → {sum}")])
        }
        "Lamp" => {
            let mut l = Lamp::parse(n.class_data())?;
            let sum = apply_font_to_label_storage_inline(&mut l.labels, font_props)?
                .ok_or_else(|| format!("'{name_owned}' has no embedded label texts"))?;
            n.set_class_data(&l.to_bytes())?;
            Ok(vec![format!("font → {sum}")])
        }
        "DataDisplay" => {
            let mut d = DataDisplay::parse(n.class_data())?;
            let sum = apply_font_to_label_storage_inline(&mut d.labels, font_props)?
                .ok_or_else(|| format!("'{name_owned}' has no embedded label texts"))?;
            n.set_class_data(&d.to_bytes())?;
            Ok(vec![format!("font → {sum}")])
        }
        "BarGraph" => {
            let mut bg = BarGraph::parse(n.class_data())?;
            let sum = apply_font_to_label_storage_inline(&mut bg.labels, font_props)?
                .ok_or_else(|| format!("'{name_owned}' has no embedded label texts"))?;
            n.set_class_data(&bg.write())?;
            Ok(vec![format!("font → {sum}")])
        }
        "Meter" => {
            let mut m = Meter::parse(n.class_data())?;
            let sum = apply_font_to_label_storage_inline(&mut m.labels, font_props)?
                .ok_or_else(|| format!("'{name_owned}' has no embedded label texts"))?;
            n.set_class_data(&m.write())?;
            Ok(vec![format!("font → {sum}")])
        }
        "AlarmSummary" => {
            let mut a = AlarmSummary::parse(n.class_data())?;
            let mut sum = None;
            for lb in a.labels_mut() {
                if let Some(list) = &mut lb.texts {
                    for item in &mut list.items {
                        let base = item
                            .font
                            .as_ref()
                            .map(hmi_font_to_shapes)
                            .unwrap_or_else(|| hmi_font_to_shapes(&item.base_font));
                        let updated = shapes::Font::apply_properties(Some(&base), font_props)?;
                        sum = Some(updated.as_ref().map(|f| f.summary()).unwrap_or_else(|| "inherit".into()));
                        item.font = updated.as_ref().map(shapes_font_to_hmi);
                    }
                }
            }
            let sum = sum.ok_or_else(|| format!("'{name_owned}' has no embedded label texts"))?;
            n.set_class_data(&a.write())?;
            Ok(vec![format!("font → {sum}")])
        }
        _ => Err(format!(
            "'{name_owned}' ({kind}) does not support font properties (supported on: Text, Switch, Lamp, DataDisplay, BarGraph, Meter, AlarmSummary)"
        )),
    }
}

/// Applies font property edits on an on-disk node (updating `LangManagerData` for its `string_id`s,
/// or falling back to inline `LanguageDataList` when embedded). Returns `(changes, lang_dirty)`.
pub(super) fn set_font_offline(
    n: &mut Node,
    lang: &mut LangTable,
    font_props: &BTreeMap<String, String>,
) -> Result<(Vec<String>, bool), String> {
    let kind = n.kind();
    let name_owned = n.name();
    let supported = matches!(
        kind.as_str(),
        "Text" | "Switch" | "Lamp" | "DataDisplay" | "BarGraph" | "Meter" | "AlarmSummary"
    );
    if !supported {
        return Err(format!(
            "'{name_owned}' ({kind}) does not support font properties (supported on: Text, Switch, Lamp, DataDisplay, BarGraph, Meter, AlarmSummary)"
        ));
    }
    let ids = own_string_ids(n);
    if ids.is_empty() {
        // Fallback for objects that still carry inline texts (`save_flags & 1 != 0`).
        let done = set_font_inline(n, font_props)?;
        return Ok((done, false));
    }
    let default_lang_font = lang
        .language_font(0)
        .and_then(|b| shapes::Font::from_bytes(&b).ok());
    let mut summary = String::new();
    let mut updated_any = false;
    for id in ids {
        if !lang.has(id) {
            continue;
        }
        for li in 0..lang.languages as usize {
            if lang.text_for_language(li, id).is_none() {
                continue;
            }
            let cur = lang
                .font_of_for_language(li, id)
                .and_then(|b| shapes::Font::from_bytes(&b).ok())
                .or_else(|| {
                    lang.language_font(li)
                        .and_then(|b| shapes::Font::from_bytes(&b).ok())
                })
                .or_else(|| default_lang_font.clone());
            let new_font = shapes::Font::apply_properties(cur.as_ref(), font_props)?;
            if li == 0 {
                summary = new_font.as_ref().map(|f| f.summary()).unwrap_or_else(|| "inherit".into());
            }
            let bytes = new_font.as_ref().map(|f| f.to_bytes());
            lang.set_font_for_language(li, id, bytes.as_deref())?;
            updated_any = true;
        }
    }
    if !updated_any {
        return Err(format!("'{name_owned}' has no LangManagerData text entry to update font on"));
    }
    Ok((vec![format!("font → {summary}")], true))
}

fn scale_label_storage_inline(storage: &mut crate::widgets::hmi::LabelStorage, factor: f64) -> bool {
    let mut changed = false;
    for lb in &mut storage.labels {
        if let Some(list) = &mut lb.texts {
            for item in &mut list.items {
                let base = item
                    .font
                    .as_ref()
                    .map(hmi_font_to_shapes)
                    .unwrap_or_else(|| hmi_font_to_shapes(&item.base_font));
                item.font = Some(shapes_font_to_hmi(&base.scaled(factor)));
                changed = true;
            }
        }
    }
    changed
}

/// Scales an inline font inside a leaf node's embedded language/label list by `factor` (best-effort; returns `true` if updated).
fn scale_font_inline(n: &mut Node, factor: f64) -> Result<bool, String> {
    let kind = n.kind();
    match kind.as_str() {
        "Text" => {
            let mut tx = shapes::Text::parse(n.class_data())?;
            let Some(langs) = &mut tx.languages else {
                return Ok(false);
            };
            let mut changed = false;
            for entry in &mut langs.entries {
                let base = entry.font.as_ref().unwrap_or(&entry.language_font);
                entry.font = Some(base.scaled(factor));
                changed = true;
            }
            if changed {
                n.set_class_data(&tx.write())?;
            }
            Ok(changed)
        }
        "Switch" => {
            let mut s = Switch::parse(n.class_data())?;
            let changed = scale_label_storage_inline(&mut s.labels, factor);
            if changed {
                n.set_class_data(&s.to_bytes())?;
            }
            Ok(changed)
        }
        "Lamp" => {
            let mut l = Lamp::parse(n.class_data())?;
            let changed = scale_label_storage_inline(&mut l.labels, factor);
            if changed {
                n.set_class_data(&l.to_bytes())?;
            }
            Ok(changed)
        }
        "DataDisplay" => {
            let mut d = DataDisplay::parse(n.class_data())?;
            let changed = scale_label_storage_inline(&mut d.labels, factor);
            if changed {
                n.set_class_data(&d.to_bytes())?;
            }
            Ok(changed)
        }
        "BarGraph" => {
            let mut b = BarGraph::parse(n.class_data())?;
            let changed = scale_label_storage_inline(&mut b.labels, factor);
            if changed {
                n.set_class_data(&b.write())?;
            }
            Ok(changed)
        }
        "Meter" => {
            let mut m = Meter::parse(n.class_data())?;
            let changed = scale_label_storage_inline(&mut m.labels, factor);
            if changed {
                n.set_class_data(&m.write())?;
            }
            Ok(changed)
        }
        "AlarmSummary" => {
            let mut a = AlarmSummary::parse(n.class_data())?;
            let mut changed = false;
            for lb in a.labels_mut() {
                if let Some(list) = &mut lb.texts {
                    for item in &mut list.items {
                        let base = item
                            .font
                            .as_ref()
                            .map(hmi_font_to_shapes)
                            .unwrap_or_else(|| hmi_font_to_shapes(&item.base_font));
                        item.font = Some(shapes_font_to_hmi(&base.scaled(factor)));
                        changed = true;
                    }
                }
            }
            if changed {
                n.set_class_data(&a.write())?;
            }
            Ok(changed)
        }
        _ => Ok(false),
    }
}

fn scale_rect(r: [i32; 4], sx: f64, sy: f64, ox: i32, oy: i32) -> [i32; 4] {
    let x1 = ox + ((r[0] - ox) as f64 * sx).round() as i32;
    let y1 = oy + ((r[1] - oy) as f64 * sy).round() as i32;
    let w = ((r[2] - r[0] + 1) as f64 * sx).round().max(1.0) as i32;
    let h = ((r[3] - r[1] + 1) as f64 * sy).round().max(1.0) as i32;
    [x1, y1, x1 + w - 1, y1 + h - 1]
}

/// Recursively scales `n` (including children inside groups, refitting group bounds) by `(sx, sy)`
/// relative to `(ox, oy)`, optionally scaling fonts (`LangManagerData` when `lang` is `Some`, or
/// inline `LanguageDataList` otherwise). Returns `(scaled_leaves, scaled_fonts, lang_dirty)`.
pub(super) fn scale_node(
    n: &mut Node,
    mut lang: Option<&mut LangTable>,
    sx: f64,
    sy: f64,
    ox: i32,
    oy: i32,
    scale_fonts: bool,
) -> Result<(usize, usize, bool), String> {
    if !sx.is_finite() || !sy.is_finite() || sx <= 0.0 || sy <= 0.0 {
        return Err(format!("scale factors must be positive finite numbers (got scale_x={sx}, scale_y={sy})"));
    }
    if let Node::Group { children, .. } = n {
        let mut leaves = 0usize;
        let mut fonts = 0usize;
        let mut dirty = false;
        for (_, child) in children.iter_mut() {
            let (l, f, d) = scale_node(child, lang.as_deref_mut(), sx, sy, ox, oy, scale_fonts)?;
            leaves += l;
            fonts += f;
            dirty |= d;
        }
        n.refit()?;
        return Ok((leaves, fonts, dirty));
    }

    let r = n.rect();
    let nr = scale_rect(r, sx, sy, ox, oy);
    n.resize(nr)?;

    let mut fonts = 0usize;
    let mut dirty = false;
    if scale_fonts {
        let factor = sx.min(sy);
        let kind = n.kind();
        let font_capable = matches!(
            kind.as_str(),
            "Text" | "Switch" | "Lamp" | "DataDisplay" | "BarGraph" | "Meter" | "AlarmSummary"
        );
        if font_capable {
            let ids = own_string_ids(n);
            if !ids.is_empty() {
                if let Some(lt) = lang {
                    let default_lang_font = lt
                        .language_font(0)
                        .and_then(|b| shapes::Font::from_bytes(&b).ok());
                    let mut node_scaled = false;
                    for id in ids {
                        if !lt.has(id) {
                            continue;
                        }
                        for li in 0..lt.languages as usize {
                            if lt.text_for_language(li, id).is_none() {
                                continue;
                            }
                            let cur = lt
                                .font_of_for_language(li, id)
                                .and_then(|b| shapes::Font::from_bytes(&b).ok())
                                .or_else(|| {
                                    lt.language_font(li)
                                        .and_then(|b| shapes::Font::from_bytes(&b).ok())
                                })
                                .or_else(|| default_lang_font.clone());
                            if let Some(f) = cur {
                                let sf = f.scaled(factor);
                                lt.set_font_for_language(li, id, Some(&sf.to_bytes()))?;
                                dirty = true;
                                node_scaled = true;
                            }
                        }
                    }
                    if node_scaled {
                        fonts += 1;
                    }
                }
            } else if scale_font_inline(n, factor)? {
                fonts += 1;
            }
        }
    }

    Ok((1, fonts, dirty))
}

/// Canonicalizes variable identifiers in widget expression properties against `TagDb` so compiled
/// Java expressions (`TagDB.<Var>`) and `lists` always carry exact `TagDb` casing.
/// Unknown identifiers are preserved verbatim so downstream `resolve_var_link` reports them cleanly.
fn canonicalize_props_for_widget(props: &BTreeMap<String, String>, db: &TagDb) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (k, v) in props {
        let trimmed = v.trim();
        if is_non_expr_property_key(k) || trimmed.is_empty() || trimmed.parse::<f64>().is_ok() {
            out.insert(k.clone(), v.clone());
            continue;
        }
        let canon = expr::canonicalize_expr_vars(trimmed, |ident| {
            Ok(resolve_var_link(db, ident).map(|(_, c, _)| c).unwrap_or_else(|_| ident.to_owned()))
        })
        .unwrap_or_else(|_| v.clone());
        out.insert(k.clone(), canon);
    }
    out
}

pub(super) fn set_properties_offline(
    n: &mut Node,
    props: &BTreeMap<String, String>,
    lang: &mut LangTable,
    db: &TagDb,
    so_items: &BTreeMap<String, smartobj::SoItem>,
    alarm_groups: &[(u32, String)],
) -> Result<(Vec<String>, bool), String> {
    if props.is_empty() {
        return Err("no properties specified".into());
    }
    let item_key = smartobj::item_id(n);
    let kind = n.kind();
    let group_ver = n.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let name_owned = n.name();

    if matches!(n, Node::Group { .. }) && (kind == "SmartObject" || item_key.is_some()) {
        let Node::Group { tail, .. } = n else { unreachable!() };
        let v = group_ver.ok_or("group has no version")?;
        let mut t = smartobj::Tail::parse(v, tail)?;
        let had_embedded_item = t.item.is_some();
        if !had_embedded_item {
            if let Some(def) = item_key.as_deref().and_then(|k| so_items.get(k)) {
                t.item = Some(def.clone());
            }
        }
        let mut inputs = Vec::new();
        for (name, value) in props {
            let ids: Vec<&str> = t.props.iter().map(|p| p.id.as_str()).collect();
            let p = t
                .props
                .iter()
                .find(|p| p.id.eq_ignore_ascii_case(name))
                .ok_or_else(|| format!("'{}' does not have property '{name}' (available: {})", n.name(), ids.join(", ")))?;
            let input = match &p.value {
                PropValue::Tag { .. } => {
                    let v = value.trim();
                    let canonical = if !v.is_empty() {
                        resolve_var_link(db, v)?.1
                    } else {
                        String::new()
                    };
                    PropInput::Variable(canonical)
                }
                PropValue::Color(_) => PropInput::Color(value.clone()),
                PropValue::AlarmGroup { .. } => {
                    let (id, canonical) = smartobj::resolve_alarm_group_id(alarm_groups, value)?;
                    PropInput::AlarmGroup { id, name: canonical }
                }
                _ => PropInput::Combo(value.clone()),
            };
            inputs.push((p.id.clone(), input));
        }
        let done = smartobj::set_props(&mut t, &inputs)?;
        for p in &mut t.props {
            if let PropValue::Tag { expr, .. } = &mut p.value {
                resolve_expr_oid(expr, db)?;
            }
        }
        if !had_embedded_item {
            t.item = None;
        }
        smartobj::write(n, &t)?;
        return Ok((done, false));
    }

    if n.is_group() {
        return Err(format!("'{name_owned}' is not a smart object: it has no properties"));
    }

    let mut font_props = BTreeMap::new();
    let mut other_props = BTreeMap::new();
    for (k, v) in props {
        if is_font_property_key(k) {
            font_props.insert(k.clone(), v.clone());
        } else {
            other_props.insert(k.clone(), v.clone());
        }
    }

    let mut all_done = Vec::new();
    let mut lang_dirty = false;
    if !font_props.is_empty() {
        let (fdone, ldirty) = set_font_offline(n, lang, &font_props)?;
        all_done.extend(fdone);
        lang_dirty |= ldirty;
    }

    if other_props.is_empty() {
        return Ok((all_done, lang_dirty));
    }

    if kind == "AlarmSummary" {
        let done = alarm_summary::set_alarm_summary_properties(n, &other_props, |q| resolve_alarm_group_name(alarm_groups, q))?;
        if other_props.keys().any(|k| matches!(k.to_ascii_lowercase().as_str(), "alarm_group" | "alarmgroup" | "group")) {
            bind_alarm_summaries(n, alarm_groups)?;
        }
        all_done.extend(done);
        return Ok((all_done, lang_dirty));
    }

    let canon_props = canonicalize_props_for_widget(&other_props, db);
    let (done, vars) = match kind.as_str() {
        "Switch" => switch::set_switch_properties(n, &canon_props)?,
        "DataDisplay" => expr::set_data_display_properties(n, &canon_props)?,
        "NativeList" => expr::set_native_list_properties(n, &canon_props)?,
        "Lamp" => lamp::set_lamp_properties(n, &canon_props)?,
        "BarGraph" => bargraph::set_bargraph_properties_with(n, &canon_props, |name| var_is_float(db, name))?,
        "Meter" => meter::set_meter_properties_with(n, &canon_props, |name| var_is_float(db, name))?,
        "TrendGraph" => trend::set_trend_properties(n, &canon_props)?,
        _ => {
            if let Some(bad_key) = canon_props.keys().find(|k| !is_anim_property_key(k)) {
                return Err(format!(
                    "'{name_owned}' is not a smart object and does not support property '{bad_key}' (supported on {kind}: font, font_type, font_face, font_size, font_width, font_style, font_bold, variable, data_type, format, whole_digits, decimal_digits, zero_suppress, round_off, display_length, input_status, interlock, visibility)"
                ));
            }
            anim::set_node_anim_properties(n, &canon_props)?
        }
    };
    for v in &vars {
        resolve_var_link(db, v)?;
    }
    if !vars.is_empty() {
        resolve_node_links(n, db)?;
    }
    all_done.extend(done);
    Ok((all_done, lang_dirty))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::guid_bytes;

    fn make_two_lang_table() -> LangTable {
        let mut b = vec![0u8; 0x30];
        b[0..4].copy_from_slice(&4u32.to_le_bytes());
        b[8..12].copy_from_slice(&2u32.to_le_bytes());
        b[12..16].copy_from_slice(&1u32.to_le_bytes());
        b[16..20].copy_from_slice(&2u32.to_le_bytes());
        b[0x14..0x18].copy_from_slice(&100u32.to_le_bytes());

        let bstr = |s: &str| {
            let mut u: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
            u.extend([0, 0]);
            let mut out = (u.len() as u32).to_le_bytes().to_vec();
            out.extend(u);
            out
        };
        let font = || {
            let mut f = 4u32.to_le_bytes().to_vec();
            f.extend([0u8; 16]);
            f.extend(bstr("Arial"));
            f.extend([0u8; 21]);
            f
        };
        for (lang_name, entries) in [
            ("English", &[(10u32, "Unifilar SET 3"), (11u32, "Generator SET 3")][..]),
            ("Spanish", &[(10u32, "Unifilar SET 3 ES"), (11u32, "Generador SET 3")][..]),
        ] {
            b.extend(font());
            b.extend(bstr(lang_name));
            b.extend([2, 0, 0, 0, 0, 0]);
            b.extend((entries.len() as u32).to_le_bytes());
            for &(id, txt) in entries {
                b.extend(id.to_le_bytes());
                b.extend(2u32.to_le_bytes());
                b.extend(bstr(txt));
                b.push(0);
            }
        }
        LangTable::parse(b).unwrap()
    }

    fn make_text_v11_disk_node(name: &str, string_id: u32) -> Node {
        let mut t = shapes::Text::default_text("");
        t.string_id = string_id;
        t.save_flags = 0;
        t.languages = None;
        let guid = guid_bytes("{CFD4B0CC-678F-4F78-980C-24C14CBE68E1}").unwrap();
        Node::new_leaf(guid, name, [0, 0, 100, 30], &crate::objects::EMPTY_EXTENSION, &t.write()).unwrap()
    }

    fn make_text_v10_disk_node(name: &str, string_id: u32) -> Node {
        let mut t = shapes::Text::default_text("");
        t.string_id = string_id;
        t.save_flags = 0;
        t.languages = None;
        let mut raw = t.write();
        // Downgrade header version u32 from 11 to 10 (6.1/6.2 format, string_id at offset 0x2E).
        raw[0..4].copy_from_slice(&10u32.to_le_bytes());
        let guid = guid_bytes("{CFD4B0CC-678F-4F78-980C-24C14CBE68E1}").unwrap();
        Node::new_leaf(guid, name, [0, 40, 100, 70], &crate::objects::EMPTY_EXTENSION, &raw).unwrap()
    }

    #[test]
    fn clone_panel_lang_strings_isolates_v11_and_v10_texts_across_languages() {
        let mut lang = make_two_lang_table();
        let orig_po = PanelObjects {
            version: 2,
            objects: vec![
                ([0u8; 16], make_text_v11_disk_node("TitleV11", 10)),
                ([0u8; 16], make_text_v10_disk_node("TitleV10", 11)),
            ],
            footer: vec![0, 0, 0, 0, 0],
        };
        let mut cloned_po = orig_po.clone();

        let count = lang.batch(|lt| clone_panel_lang_strings(&mut cloned_po, lt)).unwrap();
        assert_eq!(count, 2);

        let orig_ids = collect_panel_string_ids(&orig_po);
        let cloned_ids = collect_panel_string_ids(&cloned_po);
        assert_eq!(orig_ids, vec![10, 11]);
        assert_eq!(cloned_ids.len(), 2);
        assert!(cloned_ids.iter().all(|id| !orig_ids.contains(id)), "cloned IDs must be disjoint: {cloned_ids:?}");

        // Edit cloned panel texts in both languages via set_text_offline.
        let (hits1, lang1) =
            set_text_offline(&mut cloned_po.objects[0].1, &mut lang, "Unifilar SET 3", "Unifilar SET 5").unwrap();
        let (hits1_es, lang1_es) =
            set_text_offline(&mut cloned_po.objects[0].1, &mut lang, "Unifilar SET 3 ES", "Unifilar SET 5 ES").unwrap();
        assert_eq!((hits1, lang1, hits1_es, lang1_es), (1, true, 1, true));
        assert_eq!(lang.text_for_language(0, cloned_ids[0]), Some("Unifilar SET 5"));
        assert_eq!(lang.text_for_language(1, cloned_ids[0]), Some("Unifilar SET 5 ES"));

        // Also test multi-language `replace_offline` on Text v10 using a real TagDb from the repo corpus.
        let corpus_vdz = std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            r"\..\..\docs\reference\vd-6.3\corpus\McpCarpetas.vdz"
        ));
        if corpus_vdz.is_file() {
            let mut cfb = crate::swx::open_vdz(corpus_vdz).unwrap();
            let db = super::super::status::load_tagdb(&mut cfb, 0).unwrap();
            let (hits2, lang2) =
                replace_offline_with_groups(&mut cloned_po.objects[1].1, &mut lang, &db, &[], "SET 3", "SET 5").unwrap();
            assert_eq!((hits2, lang2), (1, true));
            // Cloned entries updated independently per language (Spanish NOT overwritten by English).
            assert_eq!(lang.text_for_language(0, cloned_ids[1]), Some("Generator SET 5"));
            assert_eq!(lang.text_for_language(1, cloned_ids[1]), Some("Generador SET 5"));
        }

        // Original entries remain 100% untouched in both languages.
        assert_eq!(lang.text_for_language(0, 10), Some("Unifilar SET 3"));
        assert_eq!(lang.text_for_language(1, 10), Some("Unifilar SET 3 ES"));
        assert_eq!(lang.text_for_language(0, 11), Some("Generator SET 3"));
        assert_eq!(lang.text_for_language(1, 11), Some("Generador SET 3"));

        // Exact binary round-trip verification of cloned GraphicalObject.
        let bytes = cloned_po.stream();
        PanelObjects::parse(&bytes).unwrap();
    }

    #[test]
    fn offline_font_edit_updates_text_v11_and_v10_and_surfaces_in_panel_objects() {
        let mut lang = make_two_lang_table();
        let mut n11 = make_text_v11_disk_node("TitleV11", 10);
        let mut n10 = make_text_v10_disk_node("TitleV10", 11);

        // 1. Set GP font shorthand on Text v11 (inside batch).
        let mut props = BTreeMap::new();
        props.insert("font".into(), "GPFontModern6x10 Bold".into());
        let (done, dirty) = lang.batch(|lt| set_font_offline(&mut n11, lt, &props)).unwrap();
        assert!(dirty);
        assert_eq!(done, vec!["font → GP/GPFontModern6x10 6x10 Bold"]);
        let f11 = shapes::Font::from_bytes(&lang.font_of(10).unwrap()).unwrap();
        assert_eq!((f11.font_type, f11.gp_face, f11.gp_width, f11.gp_height, f11.style), (shapes::FONT_GP, 9, 6, 10, shapes::STYLE_BOLD));
        let f11_es = shapes::Font::from_bytes(&lang.font_of_for_language(1, 10).unwrap()).unwrap();
        assert_eq!(f11_es, f11);

        // 2. Set TrueType font via granular properties on Text v10 (outside batch).
        let mut props2 = BTreeMap::new();
        props2.insert("font_face".into(), "Arial".into());
        props2.insert("font_size".into(), "14".into());
        props2.insert("font_bold".into(), "true".into());
        let (done2, dirty2) = set_font_offline(&mut n10, &mut lang, &props2).unwrap();
        assert!(dirty2);
        assert_eq!(done2, vec!["font → TrueType/Arial 14 Bold"]);
        let f10 = shapes::Font::from_bytes(&lang.font_of(11).unwrap()).unwrap();
        assert_eq!(
            (f10.font_type, f10.tt_face.as_deref(), f10.tt_height, f10.tt_width, f10.style),
            (shapes::FONT_TRUETYPE, Some("Arial"), -14, 700, shapes::STYLE_BOLD)
        );

        // 3. Re-parse LangManagerData to verify exact binary integrity.
        let reparsed = LangTable::parse(lang.b.clone()).unwrap();
        assert_eq!(reparsed.text(10), Some("Unifilar SET 3"));
        assert_eq!(reparsed.text_for_language(1, 11), Some("Generador SET 3"));
        assert_eq!(shapes::Font::from_bytes(&reparsed.font_of(10).unwrap()).unwrap(), f11);
        assert_eq!(shapes::Font::from_bytes(&reparsed.font_of(11).unwrap()).unwrap(), f10);

        // 4. Verify `font=` is surfaced in `parse_panel_objects`.
        let po = PanelObjects {
            version: 2,
            objects: vec![([0u8; 16], n11.clone()), ([0u8; 16], n10.clone())],
            footer: vec![0, 0, 0, 0, 0],
        };
        let objs = crate::screens::parse_panel_objects(&po.stream(), Some(&reparsed)).unwrap();
        assert!(objs[0].strings.iter().any(|s| s == "font=GP/GPFontModern6x10 6x10 Bold"), "{:?}", objs[0].strings);
        assert!(objs[1].strings.iter().any(|s| s == "font=TrueType/Arial 14 Bold"), "{:?}", objs[1].strings);

        // 5. Clearing font override with "inherit" removes per-entry font cleanly.
        let mut props3 = BTreeMap::new();
        props3.insert("font".into(), "inherit".into());
        let (done3, dirty3) = set_font_offline(&mut n11, &mut lang, &props3).unwrap();
        assert!(dirty3);
        assert_eq!(done3, vec!["font → inherit"]);
        assert!(lang.font_of(10).is_none());
        LangTable::parse(lang.b.clone()).unwrap();
    }
}

