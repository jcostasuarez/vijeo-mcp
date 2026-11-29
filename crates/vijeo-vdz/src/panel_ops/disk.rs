//! Conversión de objetos nuevos a formato en disco .SwxCF, edición de textos en LangTable y SmartObjects offline.

use std::collections::BTreeMap;

use crate::langdb::LangTable;
use crate::objects::Node;
use crate::tagdb::TagDb;
use crate::widgets::alarm_summary::AlarmSummary;
use crate::widgets::bargraph::BarGraph;
use crate::widgets::display::{self, DataDisplay};
use crate::widgets::hmi::{ImageInfo, LabelStorage};
use crate::widgets::lamp::{self, Lamp};
use crate::widgets::meter::Meter;
use crate::widgets::shapes;
use crate::widgets::smartobj::{self, PropInput, PropValue};
use crate::widgets::switch::{self, Switch};

use super::links::{resolve_expr_oid, resolve_node_links, resolve_var_link};
use super::Cfb;

// ---------------------------------------------------------------------------------------------------------------
// Conversión de objetos nuevos (portapapeles save_flags=9) a formato en disco (.SwxCF save_flags=0)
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
            Err(format!("la imagen incrustada «{name}» requiere registro en BitmapManager (usa panel_insert en Vijeo)"))
        }
    }
}

/// Convierte un nodo creado por `build::new_object` (formato portapapeles `save_flags = 9`) al formato en disco
/// `.SwxCF` (`save_flags = 0`, textos en `LangTable`, `ImageInfo::Managed`, `Style::Name`, `Input.extra`, OIDs reales).
pub(super) fn convert_new_node_to_disk(node: &mut Node, db: &TagDb, lang: &mut LangTable) -> Result<(), String> {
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
                switch::Style::Part(p) => switch::Style::Name(p.name),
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
                lamp::Style::Native(p) => lamp::Style::Name(p.name),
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
                display::Style::Native(p) => display::Style::Name(p.name),
                display::Style::Name(n) => display::Style::Name(n),
            };
            d.save_flags = 0;
            node.set_class_data(&d.to_bytes())?;
        }
        "BarGraph" => {
            let mut bg = BarGraph::parse(node.class_data())?;
            convert_labels_to_disk(&mut bg.labels, lang)?;
            bg.save_flags = 0;
            node.set_class_data(&bg.write())?;
        }
        "Meter" => {
            let mut m = Meter::parse(node.class_data())?;
            convert_labels_to_disk(&mut m.labels, lang)?;
            m.save_flags = 0;
            node.set_class_data(&m.write())?;
        }
        "AlarmSummary" => {
            let mut a = AlarmSummary::parse(node.class_data())?;
            let groups = db.alarm_groups();
            if a.alarm_group_name.is_empty() {
                if let Some((_, gname)) = groups.first() {
                    a.alarm_group_name = gname.clone();
                } else {
                    a.alarm_group_name = "AlarmGroup1".into();
                }
            } else if let Some((_, gname)) = groups.iter().find(|(_, n)| n.eq_ignore_ascii_case(&a.alarm_group_name)) {
                a.alarm_group_name = gname.clone();
            } else {
                let names: Vec<&str> = groups.iter().map(|(_, n)| n.as_str()).collect();
                let hint = vijeo_core::format_suggestions(&a.alarm_group_name, &names);
                return Err(format!("el grupo de alarmas «{}» no existe en el target{hint}", a.alarm_group_name));
            }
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
        other => return Err(format!("creación offline no soportada para el tipo «{other}»")),
    }
    resolve_node_links(node, db)
}

/// Duplica los `string_id` de un nodo copiado desde otro panel del mismo target para que el objeto nuevo tenga
/// sus propias entradas en `LangTable` y no comparta IDs con el original.
pub(super) fn clone_node_lang_strings(node: &mut Node, lang: &mut LangTable) -> Result<(), String> {
    let mut clone_id = |id: &mut u32| -> Result<(), String> {
        if *id != u32::MAX && lang.has(*id) {
            *id = lang.clone_entry(*id)?;
        }
        Ok(())
    };
    match node.kind().as_str() {
        "Text" => {
            if let Ok(mut t) = shapes::Text::parse(node.class_data()) {
                if t.languages.is_none() {
                    clone_id(&mut t.string_id)?;
                    node.set_class_data(&t.write())?;
                }
            }
        }
        "Switch" => {
            if let Ok(mut s) = Switch::parse(node.class_data()) {
                for l in &mut s.labels.labels {
                    if l.texts.is_none() {
                        clone_id(&mut l.string_id)?;
                    }
                }
                node.set_class_data(&s.to_bytes())?;
            }
        }
        "Lamp" => {
            if let Ok(mut l) = Lamp::parse(node.class_data()) {
                for lb in &mut l.labels.labels {
                    if lb.texts.is_none() {
                        clone_id(&mut lb.string_id)?;
                    }
                }
                node.set_class_data(&l.to_bytes())?;
            }
        }
        "DataDisplay" => {
            if let Ok(mut d) = DataDisplay::parse(node.class_data()) {
                if let Some(num) = &mut d.numeric {
                    if num.unit_texts.is_none() {
                        clone_id(&mut num.unit_id)?;
                    }
                }
                for lb in &mut d.labels.labels {
                    if lb.texts.is_none() {
                        clone_id(&mut lb.string_id)?;
                    }
                }
                node.set_class_data(&d.to_bytes())?;
            }
        }
        "BarGraph" => {
            if let Ok(mut bg) = BarGraph::parse(node.class_data()) {
                for lb in &mut bg.labels.labels {
                    if lb.texts.is_none() {
                        clone_id(&mut lb.string_id)?;
                    }
                }
                node.set_class_data(&bg.write())?;
            }
        }
        "Meter" => {
            if let Ok(mut m) = Meter::parse(node.class_data()) {
                for lb in &mut m.labels.labels {
                    if lb.texts.is_none() {
                        clone_id(&mut lb.string_id)?;
                    }
                }
                node.set_class_data(&m.write())?;
            }
        }
        "AlarmSummary" => {
            if let Ok(mut a) = AlarmSummary::parse(node.class_data()) {
                for lb in a.labels_mut() {
                    if lb.texts.is_none() {
                        clone_id(&mut lb.string_id)?;
                    }
                }
                node.set_class_data(&a.write())?;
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
                            clone_id(string_id)?;
                            changed = true;
                        }
                    }
                    if changed {
                        *tail = t.write();
                    }
                }
            }
        }
        for (_, c) in children {
            clone_node_lang_strings(c, lang)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Lectura/edición de textos de nodos en disco vía LangTable (`SetText` / `Replace`)
// ---------------------------------------------------------------------------------------------------------------

/// Recoge los `string_id` del propio nodo (sin entrar en hijos).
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
                // Text v10 (proyectos 6.1/6.2): string_id está en el mismo offset 0x2E.
                let id = u32::from_le_bytes(data[46..50].try_into().unwrap());
                push(id);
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

fn collect_all_string_ids(n: &Node, out: &mut Vec<u32>) {
    for id in own_string_ids(n) {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    for (_, c) in n.children() {
        collect_all_string_ids(c, out);
    }
}

pub(super) fn set_text_offline(n: &mut Node, lang: &mut LangTable, old: &str, new: &str) -> Result<usize, String> {
    let mut hits = 0;
    for id in own_string_ids(n) {
        if lang.text(id) == Some(old) {
            lang.set(id, new)?;
            hits += 1;
        }
    }
    if hits == 0 {
        hits += n.set_text(old, new)?;
    }
    Ok(hits)
}

pub(super) fn replace_offline(n: &mut Node, lang: &mut LangTable, db: &TagDb, old: &str, new: &str) -> Result<usize, String> {
    if old.is_empty() {
        return Err("el texto a sustituir está vacío".into());
    }
    let mut hits = 0;
    let mut ids = Vec::new();
    collect_all_string_ids(n, &mut ids);
    for id in ids {
        if let Some(cur) = lang.text(id).map(str::to_owned) {
            if cur.contains(old) {
                lang.set(id, &cur.replace(old, new))?;
                hits += 1;
            }
        }
    }
    let raw_hits = n.replace_all(old, new)?;
    if raw_hits > 0 {
        resolve_node_links(n, db)?;
        hits += raw_hits;
    }
    Ok(hits)
}

// ---------------------------------------------------------------------------------------------------------------
// SmartObject offline (so_flags = 0 en disco + definiciones en SOManagerData)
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

pub(super) fn set_properties_offline(
    n: &mut Node,
    props: &BTreeMap<String, String>,
    db: &TagDb,
    so_items: &BTreeMap<String, smartobj::SoItem>,
) -> Result<Vec<String>, String> {
    if props.is_empty() {
        return Err("no hay ninguna propiedad".into());
    }
    let item_key = smartobj::item_id(n);
    let kind = n.kind();
    let group_ver = n.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let name_owned = n.name();
    let Node::Group { tail, .. } = n else {
        return Err(format!("«{name_owned}» no es un smart object: no tiene propiedades"));
    };
    if kind != "SmartObject" && item_key.is_none() {
        return Err(format!("«{name_owned}» no es un smart object: no tiene propiedades"));
    }
    let v = group_ver.ok_or("grupo sin versión")?;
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
            .ok_or_else(|| format!("«{}» no tiene la propiedad «{name}» (tiene: {})", n.name(), ids.join(", ")))?;
        let input = match &p.value {
            PropValue::Tag { .. } => {
                let v = value.trim();
                if !v.is_empty() {
                    resolve_var_link(db, v)?;
                }
                PropInput::Variable(v.to_owned())
            }
            PropValue::Color(_) => PropInput::Color(value.clone()),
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
    Ok(done)
}

