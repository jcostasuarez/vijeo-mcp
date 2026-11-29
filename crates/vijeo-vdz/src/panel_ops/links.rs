//! Resolución de OIDs de variables en TagDb ({F,2:1.<fid>,…}.{T,2:1.<vid>,…}) para nodos, animaciones y acciones.

use crate::objects::Node;
use crate::tagdb::{prop, Prop, TagDb};
use crate::widgets::action::{Action, Op};
use crate::widgets::anim::{self, Animation};
use crate::widgets::bargraph::BarGraph;
use crate::widgets::display::DataDisplay;
use crate::widgets::expr::Expr;
use crate::widgets::lamp::{Lamp, LampSource};
use crate::widgets::meter::Meter;
use crate::widgets::smartobj::{self, PropValue};
use crate::widgets::switch::Switch;
use crate::widgets::trend::TrendGraph;

// ---------------------------------------------------------------------------------------------------------------
// Resolución de OIDs en TagDb ({F,2:1.<fid>,…}.{T,2:1.<vid>,…} y {T,3:1.<vid>.<idx>,…})
// ---------------------------------------------------------------------------------------------------------------

/// Resuelve una variable de primer nivel, de sistema o miembro de estructura (`Inst.Miembro`) a
/// `(var_id, nombre_canónico, enlace_oid)`.
pub(super) fn resolve_var_link(db: &TagDb, name: &str) -> Result<(u32, String, String), String> {
    let want = name.trim();
    if want.is_empty() {
        return Err("nombre de variable vacío".into());
    }
    let find_any = |q: &str| db.find_var(q).or_else(|| db.vars.iter().find(|v| v.name.eq_ignore_ascii_case(q)));
    if let Some(v) = find_any(want) {
        let parent = v.props.iter().find(|p| p.id == prop::PARENT).and_then(Prop::int).unwrap_or(0);
        let leaf = v.name.rsplit('.').next().unwrap_or(&v.name);
        let mut parts: Vec<String> = db.ancestors(parent).into_iter().map(|(fid, fnm)| format!("{{F,2:1.{fid},{fnm}}}")).collect();
        parts.push(format!("{{T,2:1.{},{leaf}}}", v.id));
        return Ok((v.id, v.name.clone(), parts.join(".")));
    }
    if let Some((inst, member)) = want.rsplit_once('.') {
        if let Some(v) = find_any(inst) {
            let code = v.props.iter().find(|p| p.id == prop::TYPE).and_then(Prop::int);
            if let Some(ty) = code.and_then(|c| db.data_type(c)) {
                if let Some((m_idx, m_name, _)) = ty.members.iter().find(|m| m.1.eq_ignore_ascii_case(member)) {
                    let parent = v.props.iter().find(|p| p.id == prop::PARENT).and_then(Prop::int).unwrap_or(0);
                    let leaf = v.name.rsplit('.').next().unwrap_or(&v.name);
                    let mut parts: Vec<String> = db.ancestors(parent).into_iter().map(|(fid, fnm)| format!("{{F,2:1.{fid},{fnm}}}")).collect();
                    parts.push(format!("{{T,2:1.{},{leaf}}}", v.id));
                    parts.push(format!("{{T,3:1.{}.{m_idx},{m_name}}}", v.id));
                    return Ok((v.id, format!("{}.{m_name}", v.name), parts.join(".")));
                }
            }
        }
    }
    Err(format!("la variable «{want}» no existe en TagDatabase del target"))
}

/// Reescribe cadenas `{F,2:2.0,…}.{T,2:2.0,…}` (o `{F/T,2:1.…}` tras un `replace`) en `raw` usando OIDs reales de `db`.
fn rewrite_raw_links(raw: &str, db: &TagDb) -> Result<String, String> {
    if raw.is_empty() || (!raw.contains("{F,") && !raw.contains("{T,")) {
        return Ok(raw.to_owned());
    }
    // Buscamos cada cadena consecutiva de tokens `{F|T,...}` separados por `.` y resolvemos su ruta de nombres contra TagDb.
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' && i + 5 < bytes.len() && (bytes[i + 1] == b'F' || bytes[i + 1] == b'T') && bytes[i + 2] == b',' {
            // Leer cadena completa de enlaces separados por `.` (sin cruzar placeholders `$`).
            let chain_start = i;
            let mut names = Vec::new();
            let mut has_placeholder_or_disk = false;
            let mut pos = i;
            let mut ok = true;
            loop {
                if pos >= bytes.len() || bytes[pos] != b'{' {
                    ok = false;
                    break;
                }
                let Some(rel_end) = raw[pos..].find('}') else {
                    ok = false;
                    break;
                };
                let token = &raw[pos + 1..pos + rel_end];
                if token.contains(":2.0,") || token.contains(":2.0.") || token.contains(":1.") {
                    has_placeholder_or_disk = true;
                }
                let Some((_, seg_name)) = token.rsplit_once(',') else {
                    ok = false;
                    break;
                };
                names.push(seg_name);
                pos += rel_end + 1;
                if pos < bytes.len() && bytes[pos] == b'.' && pos + 1 < bytes.len() && bytes[pos + 1] == b'{' {
                    pos += 1;
                } else {
                    break;
                }
            }
            if ok && has_placeholder_or_disk && !names.is_empty() {
                let full_path = names.join(".");
                let (_, _, resolved) = resolve_var_link(db, &full_path)?;
                out.push_str(&resolved);
                i = pos;
                continue;
            }
            // Si no es una cadena reconocible, copiar literal hasta el primer `}`.
            out.push('{');
            i = chain_start + 1;
            continue;
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    Ok(out)
}

pub(super) fn resolve_expr_oid(e: &mut Expr, db: &TagDb) -> Result<(), String> {
    if e.raw.is_empty() {
        return Ok(());
    }
    e.raw = rewrite_raw_links(&e.raw, db)?;
    Ok(())
}

fn resolve_anim_expr_oid(e: &mut anim::Expr, db: &TagDb) -> Result<(), String> {
    if e.raw.is_empty() {
        return Ok(());
    }
    e.raw = rewrite_raw_links(&e.raw, db)?;
    Ok(())
}

/// Reescribe identificadores de variables en el código fuente de un script (`Op::Script.source`) al formato
/// enlazado `{F,2:1.<fid>,…}.{T,2:1.<vid>,…}` que guarda Vijeo en disco.
fn resolve_script_source_oids(source: &str, db: &TagDb) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len() + 32);
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        // Saltar literales de cadena `"..."` y `'...'`
        if b == b'"' || b == b'\'' {
            let q = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == q {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        // Saltar comentarios `//...` y `/*...*/`
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < bytes.len() {
                i += 2;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        // Si ya hay un enlace `{F,…}` / `{T,…}`, reescribirlo si fuera placeholder y avanzar.
        if b == b'{' && i + 5 < bytes.len() && (bytes[i + 1] == b'F' || bytes[i + 1] == b'T') && bytes[i + 2] == b',' {
            if let Some(end) = source[i..].find('}') {
                let mut j = i + end + 1;
                while j + 2 < bytes.len() && bytes[j] == b'.' && bytes[j + 1] == b'{' {
                    if let Some(e2) = source[j + 1..].find('}') {
                        j = j + 1 + e2 + 1;
                    } else {
                        break;
                    }
                }
                let chunk = &source[i..j];
                out.push_str(&rewrite_raw_links(chunk, db).unwrap_or_else(|_| chunk.to_owned()));
                i = j;
                continue;
            }
        }
        // Identificador con puntos (p. ej. `MyController.DateAndTime.iGetRTCSec.write`)
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.') {
                i += 1;
            }
            let ident = &source[start..i];
            // Probar el prefijo más largo que exista en TagDb (p. ej. antes de `.write` / `.getIntValue`).
            let mut cut = ident.len();
            let mut replaced = false;
            loop {
                let cand = &ident[..cut];
                if let Ok((_, _, link)) = resolve_var_link(db, cand) {
                    out.push_str(&link);
                    out.push_str(&ident[cut..]);
                    replaced = true;
                    break;
                }
                match cand.rfind('.') {
                    Some(dot) => cut = dot,
                    None => break,
                }
            }
            if !replaced {
                out.push_str(ident);
            }
            continue;
        }
        let ch = source[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn resolve_actions_oids(list: &mut [Action], db: &TagDb) -> Result<(), String> {
    for a in list {
        match &mut a.op {
            Op::BitSet(e) | Op::BitReset(e) | Op::BitToggle(e) | Op::BitMomentaryOn(e) | Op::BitMomentaryOff(e) => resolve_expr_oid(e, db)?,
            Op::WordSet { dest, value } | Op::WordAdd { dest, value } | Op::WordSubtract { dest, value } => {
                resolve_expr_oid(dest, db)?;
                resolve_expr_oid(value, db)?;
            }
            Op::PopupOpen { x, y, .. } => {
                resolve_expr_oid(x, db)?;
                resolve_expr_oid(y, db)?;
            }
            Op::Script { source, .. } => {
                *source = resolve_script_source_oids(source, db);
            }
            Op::Decision { cond, if_true, if_false } => {
                resolve_expr_oid(cond, db)?;
                resolve_actions_oids(if_true, db)?;
                resolve_actions_oids(if_false, db)?;
            }
            Op::Other { exprs, .. } => {
                for e in exprs {
                    resolve_expr_oid(e, db)?;
                }
            }
            Op::ChangePanel(_) | Op::PreviousPanel | Op::PopupOpenCentered(_) | Op::PopupClose(_) => {}
        }
    }
    Ok(())
}

fn resolve_animation_oids(a: &mut Animation, db: &TagDb) -> Result<(), String> {
    match a {
        Animation::Visibility(v) => {
            resolve_anim_expr_oid(&mut v.blink_expr, db)?;
            resolve_anim_expr_oid(&mut v.visible_expr, db)?;
        }
        Animation::Color(c) => {
            for t in [&mut c.fore, &mut c.back, &mut c.line] {
                resolve_anim_expr_oid(&mut t.control, db)?;
                for r in &mut t.rows {
                    resolve_anim_expr_oid(&mut r.value, db)?;
                }
            }
            resolve_anim_expr_oid(&mut c.ctrl_tag, db)?;
        }
        Animation::Fill(f) => {
            for ax in [&mut f.vertical, &mut f.horizontal] {
                resolve_anim_expr_oid(&mut ax.control, db)?;
                resolve_anim_expr_oid(&mut ax.fill_min, db)?;
                resolve_anim_expr_oid(&mut ax.fill_max, db)?;
                resolve_anim_expr_oid(&mut ax.value_from, db)?;
                resolve_anim_expr_oid(&mut ax.value_to, db)?;
            }
        }
        Animation::Position(p) => {
            for ax in [&mut p.vertical, &mut p.horizontal] {
                resolve_anim_expr_oid(&mut ax.control, db)?;
                resolve_anim_expr_oid(&mut ax.value_from, db)?;
                resolve_anim_expr_oid(&mut ax.value_to, db)?;
                resolve_anim_expr_oid(&mut ax.pos_start, db)?;
                resolve_anim_expr_oid(&mut ax.pos_end, db)?;
            }
        }
        Animation::Size(s) => {
            for ax in [&mut s.vertical, &mut s.horizontal] {
                resolve_anim_expr_oid(&mut ax.control, db)?;
                resolve_anim_expr_oid(&mut ax.value_from, db)?;
                resolve_anim_expr_oid(&mut ax.value_to, db)?;
                resolve_anim_expr_oid(&mut ax.size_min, db)?;
                resolve_anim_expr_oid(&mut ax.size_max, db)?;
            }
        }
        Animation::Rotate(r) => {
            resolve_anim_expr_oid(&mut r.control, db)?;
            resolve_anim_expr_oid(&mut r.angle_start, db)?;
            resolve_anim_expr_oid(&mut r.angle_end, db)?;
            resolve_anim_expr_oid(&mut r.value_from, db)?;
            resolve_anim_expr_oid(&mut r.value_to, db)?;
        }
        Animation::Value(v) => {
            resolve_anim_expr_oid(&mut v.value_expr, db)?;
            resolve_anim_expr_oid(&mut v.input_status_tag, db)?;
            resolve_anim_expr_oid(&mut v.expr4, db)?;
            resolve_anim_expr_oid(&mut v.interlock_tag, db)?;
        }
        Animation::SmartObject(_) | Animation::Raw { .. } => {}
    }
    Ok(())
}

/// Resuelve todos los enlaces de variables de `node` (animaciones + datos de clase + hijos) contra `TagDb`.
pub(super) fn resolve_node_links(node: &mut Node, db: &TagDb) -> Result<(), String> {
    if let Some(ext) = node.extension() {
        if let Ok(mut anims) = anim::parse_ext(ext) {
            let before = anims.clone();
            for a in &mut anims {
                resolve_animation_oids(a, db)?;
            }
            if anims != before {
                node.set_extension(&anim::write_ext(&anims)?)?;
            }
        }
    }
    match node.kind().as_str() {
        "Switch" => {
            if let Ok(mut sw) = Switch::parse(node.class_data()) {
                for e in [&mut sw.lamp, &mut sw.monitor, &mut sw.interlock, &mut sw.visibility].into_iter().flatten() {
                    resolve_expr_oid(e, db)?;
                }
                if let Some((e, _)) = &mut sw.blink {
                    resolve_expr_oid(e, db)?;
                }
                if let Some(r) = &mut sw.radio {
                    resolve_expr_oid(&mut r.tag, db)?;
                }
                resolve_actions_oids(&mut sw.on_touch, db)?;
                resolve_actions_oids(&mut sw.on_release, db)?;
                resolve_actions_oids(&mut sw.while_pressed, db)?;
                node.set_class_data(&sw.to_bytes())?;
            }
        }
        "Lamp" => {
            if let Ok(mut lm) = Lamp::parse(node.class_data()) {
                match &mut lm.source {
                    LampSource::Bits(v) => {
                        for e in v {
                            resolve_expr_oid(e, db)?;
                        }
                    }
                    LampSource::Word { expr, .. } => resolve_expr_oid(expr, db)?,
                }
                if let Some(e) = &mut lm.visibility {
                    resolve_expr_oid(e, db)?;
                }
                if let Some((e, _)) = &mut lm.blink {
                    resolve_expr_oid(e, db)?;
                }
                node.set_class_data(&lm.to_bytes())?;
            }
        }
        "DataDisplay" => {
            if let Ok(mut dd) = DataDisplay::parse(node.class_data()) {
                if let Some(e) = &mut dd.variable {
                    resolve_expr_oid(e, db)?;
                }
                if let Some(inp) = &mut dd.input {
                    if let Some((_, Some((max, min)))) = &mut inp.range {
                        resolve_expr_oid(max, db)?;
                        resolve_expr_oid(min, db)?;
                    }
                    if let Some(e) = &mut inp.barcode.expr {
                        resolve_expr_oid(e, db)?;
                    }
                    if let Some(e) = &mut inp.error_status.expr {
                        resolve_expr_oid(e, db)?;
                    }
                    if let Some(e) = &mut inp.trigger.expr {
                        resolve_expr_oid(e, db)?;
                    }
                    if let Some((e, _)) = &mut inp.status.expr {
                        resolve_expr_oid(e, db)?;
                    }
                }
                for opt in [&mut dd.hihi, &mut dd.hi, &mut dd.lo, &mut dd.lolo, &mut dd.visibility, &mut dd.interlock] {
                    if let Some(e) = &mut opt.expr {
                        resolve_expr_oid(e, db)?;
                    }
                }
                if let Some((e, _)) = &mut dd.blink.expr {
                    resolve_expr_oid(e, db)?;
                }
                node.set_class_data(&dd.to_bytes())?;
            }
        }
        "BarGraph" => {
            if let Ok(mut bg) = BarGraph::parse(node.class_data()) {
                resolve_expr_oid(&mut bg.variable, db)?;
                resolve_expr_oid(&mut bg.min_expr, db)?;
                resolve_expr_oid(&mut bg.max_expr, db)?;
                resolve_expr_oid(&mut bg.scale_expr, db)?;
                node.set_class_data(&bg.write())?;
            }
        }
        "Meter" => {
            if let Ok(mut m) = Meter::parse(node.class_data()) {
                resolve_expr_oid(&mut m.variable, db)?;
                resolve_expr_oid(&mut m.min_expr, db)?;
                resolve_expr_oid(&mut m.max_expr, db)?;
                resolve_expr_oid(&mut m.scale_expr, db)?;
                node.set_class_data(&m.write())?;
            }
        }
        "TrendGraph" => {
            if let Ok(mut tg) = TrendGraph::parse(node.class_data()) {
                resolve_expr_oid(&mut tg.trigger_clear, db)?;
                for ch in &mut tg.channels {
                    resolve_expr_oid(&mut ch.variable, db)?;
                }
                node.set_class_data(&tg.write())?;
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
                        if let PropValue::Tag { expr, .. } = &mut p.value {
                            let old_raw = expr.raw.clone();
                            resolve_expr_oid(expr, db)?;
                            if expr.raw != old_raw {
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
            resolve_node_links(c, db)?;
        }
    }
    Ok(())
}

