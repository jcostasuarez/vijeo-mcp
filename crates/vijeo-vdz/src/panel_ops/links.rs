//! Variable OID resolution in TagDb (`{F,2:1.<fid>,...}.{T,2:1.<vid>,...}`) for nodes, animations, and actions.

use std::collections::BTreeMap;

use crate::objects::Node;
use crate::tagdb::{prop, Prop, TagDb};
use crate::widgets::action::{self, touch::TouchAnimation, Action, Op};
use crate::widgets::anim::{self, Animation};
use crate::widgets::bargraph::BarGraph;
use crate::widgets::display::DataDisplay;
use crate::widgets::expr::Expr;
use crate::widgets::lamp::{Lamp, LampSource};
use crate::widgets::meter::Meter;
use crate::widgets::nativelist::NativeList;
use crate::widgets::smartobj::{self, PropValue};
use crate::widgets::switch::Switch;
use crate::widgets::trend::TrendGraph;

// ---------------------------------------------------------------------------------------------------------------
// OID resolution in TagDb ({F,2:1.<fid>,...}.{T,2:1.<vid>,...} and {T,3:1.<vid>.<idx>,...})
// ---------------------------------------------------------------------------------------------------------------

/// Resolves a top-level, system, or struct-member variable (`Inst.Member`) to
/// `(var_id, canonical_name, oid_link)`.
pub(super) fn resolve_var_link(db: &TagDb, name: &str) -> Result<(u32, String, String), String> {
    let want = name.trim();
    if want.is_empty() {
        return Err("empty variable name".into());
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
    Err(format!("variable '{want}' does not exist in target TagDatabase"))
}

/// Rewrites `{F,2:2.0,...}.{T,2:2.0,...}` chains (or `{F/T,2:1....}` after a `replace`) in `raw` using real OIDs from `db`.
fn rewrite_raw_links(raw: &str, db: &TagDb) -> Result<String, String> {
    if raw.is_empty() || (!raw.contains("{F,") && !raw.contains("{T,")) {
        return Ok(raw.to_owned());
    }
    // Find each consecutive chain of `{F|T,...}` tokens separated by `.` and resolve its name path against TagDb.
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' && i + 5 < bytes.len() && (bytes[i + 1] == b'F' || bytes[i + 1] == b'T') && bytes[i + 2] == b',' {
            // Read the full chain of `.`-separated links (without crossing `$` placeholders).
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
            // If not a recognizable chain, copy literally up to the first `}`.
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

/// Rewrites variable identifiers in a script's source code (`Op::Script.source`) to the
/// linked `{F,2:1.<fid>,...}.{T,2:1.<vid>,...}` format that Vijeo stores on disk.
fn resolve_script_source_oids(source: &str, db: &TagDb) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len() + 32);
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        // Skip string literals `"..."` and `'...'`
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
        // Skip comments `//...` and `/*...*/`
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
        // If a `{F,...}` / `{T,...}` link is already present, rewrite it if it is a placeholder and advance.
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
        // Dotted identifier (e.g. `MyController.DateAndTime.iGetRTCSec.write`)
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.') {
                i += 1;
            }
            let ident = &source[start..i];
            // Try the longest prefix that exists in TagDb (e.g. before `.write` / `.getIntValue`).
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
        Animation::Raw { guid, data } if anim::Kind::Touch.guid().as_ref() == Some(guid) => {
            if let Ok(mut touch) = TouchAnimation::parse(data) {
                let before = touch.clone();
                touch.for_each_expr_mut(|e| resolve_anim_expr_oid(e, db))?;
                touch.for_each_script_mut(|s| *s = resolve_script_source_oids(s, db));
                if touch != before {
                    *data = touch.write();
                }
            }
        }
        Animation::SmartObject(_) | Animation::Raw { .. } => {}
    }
    Ok(())
}

/// Resolves all variable links in `node` (animations + class data + children) against `TagDb`.
pub fn resolve_node_links(node: &mut Node, db: &TagDb) -> Result<(), String> {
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
        "NativeList" => {
            if let Ok(mut nl) = NativeList::parse(node.class_data()) {
                for e in nl.expressions_mut() {
                    resolve_expr_oid(e, db)?;
                }
                node.set_class_data(&nl.write())?;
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

/// Panel or popup `PanelID` reference found on a graphical node (`Switch` action or `TouchAnimation`).
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodePanelRef {
    pub location: String,
    /// `"ChangePanel"`, `"PopupOpen"`, `"PopupOpenCentered"`, or `"PopupClose"`.
    pub kind: &'static str,
    /// Numeric PanelID (`u32::MAX` represents `-1` / `0xFFFF`, closing the current popup).
    pub panel_id: u32,
    pub is_popup: bool,
    pub from_popup: bool,
}

#[cfg(test)]
fn parse_action_panel_id(s: &str) -> Option<u32> {
    let t = s.trim();
    if t == "-1" {
        return Some(u32::MAX);
    }
    let digits = t.strip_prefix('P').or_else(|| t.strip_prefix('p')).unwrap_or(t);
    digits.parse::<u32>().ok()
}

#[cfg(test)]
fn collect_actions_panel_refs(actions: &[Action], loc: &str, from_popup: bool, out: &mut Vec<NodePanelRef>) {
    for a in actions {
        match &a.op {
            Op::ChangePanel(t) => {
                if let Some(panel_id) = parse_action_panel_id(t) {
                    out.push(NodePanelRef { location: loc.to_owned(), kind: "ChangePanel", panel_id, is_popup: false, from_popup });
                }
            }
            Op::PopupOpen { target, .. } => {
                if let Some(panel_id) = parse_action_panel_id(target) {
                    out.push(NodePanelRef { location: loc.to_owned(), kind: "PopupOpen", panel_id, is_popup: true, from_popup });
                }
            }
            Op::PopupOpenCentered(target) => {
                if let Some(panel_id) = parse_action_panel_id(target) {
                    out.push(NodePanelRef { location: loc.to_owned(), kind: "PopupOpenCentered", panel_id, is_popup: true, from_popup });
                }
            }
            Op::PopupClose(target) => {
                if let Some(panel_id) = parse_action_panel_id(target) {
                    out.push(NodePanelRef { location: loc.to_owned(), kind: "PopupClose", panel_id, is_popup: true, from_popup });
                }
            }
            Op::Decision { if_true, if_false, .. } => {
                collect_actions_panel_refs(if_true, loc, from_popup, out);
                collect_actions_panel_refs(if_false, loc, from_popup, out);
            }
            _ => {}
        }
    }
}

/// Collects all panel/popup `PanelID` references inside `node` and its children, covering BOTH
/// `Switch` actions (`on_touch`, `on_release`, `while_pressed`, including `Decision` branches)
/// and `TouchAnimation` on any object (`Image`, `Rectangle`, `Text`, `Group`, etc.).
#[cfg(test)]
pub fn collect_node_panel_refs(node: &Node, prefix: &str, from_popup: bool) -> Vec<NodePanelRef> {
    fn walk(node: &Node, prefix: &str, from_popup: bool, out: &mut Vec<NodePanelRef>) {
        let here = format!("{prefix} › {} «{}»", node.kind(), node.name());
        if node.kind() == "Switch" {
            if let Ok(sw) = Switch::parse(node.class_data()) {
                if !sw.on_touch.is_empty() {
                    collect_actions_panel_refs(&sw.on_touch, &format!("{here} › WhenTouch"), from_popup, out);
                }
                if !sw.while_pressed.is_empty() {
                    collect_actions_panel_refs(&sw.while_pressed, &format!("{here} › WhileTouch"), from_popup, out);
                }
                if !sw.on_release.is_empty() {
                    collect_actions_panel_refs(&sw.on_release, &format!("{here} › WhenRelease"), from_popup, out);
                }
            }
        }
        if let Some(Ok(touch)) = TouchAnimation::from_node(node) {
            let loc = format!("{here} › TouchAnimation");
            for r in touch.panel_refs() {
                out.push(NodePanelRef {
                    location: loc.clone(),
                    kind: r.kind,
                    panel_id: r.panel_id,
                    is_popup: r.is_popup,
                    from_popup,
                });
            }
        }
        for (_, child) in node.children() {
            walk(child, &here, from_popup, out);
        }
    }
    let mut out = Vec::new();
    walk(node, prefix, from_popup, &mut out);
    out
}

/// Remaps panel/popup `PanelID` targets in `node` and all its children, covering BOTH:
/// - `Switch` actions (`ChangePanel`, `PopupOpen`, `PopupOpenCentered`, `PopupClose`, including `Decision` branches), and
/// - `TouchAnimation` on any object (`Image`, `Rectangle`, `Text`, `Group`, etc.).
///
/// Returns `(actions_remapped, objects_touched)`.
pub fn remap_node_panel_ids(node: &mut Node, mapping: &BTreeMap<u32, u32>) -> Result<(usize, usize), String> {
    let (actions, switches, touch, both) = remap_node_panel_ids_breakdown(node, mapping)?;
    Ok((actions, switches + touch - both))
}

/// Detailed variant of [`remap_node_panel_ids`] returning `(actions, switches, touch_objects, both)` so
/// callers can produce accurate, backwards-compatible change summaries.
pub(super) fn remap_node_panel_ids_breakdown(
    node: &mut Node,
    mapping: &BTreeMap<u32, u32>,
) -> Result<(usize, usize, usize, usize), String> {
    let mut actions_hit = 0;
    let mut switches_hit = 0;
    let mut touch_hit = 0;
    let mut both_hit = 0;
    let mut sw_touched = false;
    let mut ta_touched = false;

    if node.kind() == "Switch" {
        if let Ok(mut sw) = Switch::parse(node.class_data()) {
            let mut n = 0;
            n += action::remap_actions_panel_ids(&mut sw.on_touch, mapping);
            n += action::remap_actions_panel_ids(&mut sw.on_release, mapping);
            n += action::remap_actions_panel_ids(&mut sw.while_pressed, mapping);
            if n > 0 {
                node.set_class_data(&sw.to_bytes())?;
                actions_hit += n;
                sw_touched = true;
            }
        }
    }

    if let Some(Ok(mut touch)) = TouchAnimation::from_node(node) {
        let n = touch.remap_panel_ids(mapping)?;
        if n > 0 {
            touch.set_on_node(node)?;
            actions_hit += n;
            ta_touched = true;
        }
    }

    if sw_touched {
        switches_hit += 1;
    }
    if ta_touched {
        touch_hit += 1;
    }
    if sw_touched && ta_touched {
        both_hit += 1;
    }

    if let Node::Group { children, .. } = node {
        for (_, child) in children {
            let (a, s, t, b) = remap_node_panel_ids_breakdown(child, mapping)?;
            actions_hit += a;
            switches_hit += s;
            touch_hit += t;
            both_hit += b;
        }
    }
    Ok((actions_hit, switches_hit, touch_hit, both_hit))
}

/// Formats a human-readable summary for `PanelEditOp::RemapPanelIds` (preserving exact wording when
/// only `Switch` objects were modified).
pub(super) fn format_remap_summary(actions: usize, switches: usize, touch: usize, both: usize) -> String {
    if touch == 0 {
        format!("remap_panel_ids: {actions} action(s) in {switches} switch(es)")
    } else if switches == 0 {
        format!("remap_panel_ids: {actions} action(s) in {touch} touch object(s)")
    } else {
        let total = switches + touch - both;
        format!("remap_panel_ids: {actions} action(s) in {total} object(s) ({switches} switch(es), {touch} touch)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::{guid_bytes, EMPTY_EXTENSION};
    use crate::widgets::action::touch::{
        popup_action, popup_position, TouchOp, TouchPopupPosition, TouchPopupTarget, TouchRow, TouchSpecial,
        VERSION as TOUCH_VERSION,
    };
    use crate::widgets::anim::Extent;
    use crate::widgets::image::{Image, ImagePayload, GUID_IMAGE};
    use crate::widgets::nativelist::{ListNativePart, GUID_NATIVE_LIST};
    use crate::widgets::shapes::Color;

    fn load_example_tagdb() -> Option<TagDb> {
        let p = std::path::Path::new(
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz",
        );
        if !p.is_file() {
            return None;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let db = TagDb::parse(
            crate::swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            crate::swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .unwrap();
        Some(db)
    }

    fn make_disk_expr(raw: &str, name: &str) -> Expr {
        Expr {
            raw: raw.into(),
            compiled: format!("TagDB.{name}"),
            compiled2: format!("TagDB.{name}"),
            kind: 0,
            l24: 0x40,
            l28: 0x1005,
            l2c: 2,
            lists: [
                format!("{name}\r\n"),
                format!("TagDB.{name}\r\n"),
                String::new(),
                format!("TagDB.{name}\r\n"),
                String::new(),
                String::new(),
                String::new(),
            ],
            l30: 0x40,
            flags: 6,
            placeholders: Vec::new(),
        }
    }

    #[test]
    fn resolve_node_links_updates_on_disk_nativelist_oids_after_replace() {
        let Some(db) = load_example_tagdb() else { return };
        // Pick two distinct top-level variables in the real TagDb.
        let mut iter = db.vars.iter().filter(|v| !v.name.starts_with('_'));
        let var_a = iter.next().expect("var_a");
        let var_b = iter.find(|v| v.id != var_a.id && v.name != var_a.name).expect("var_b");
        let (_, _, link_a) = resolve_var_link(&db, &var_a.name).unwrap();
        let (_, _, link_b) = resolve_var_link(&db, &var_b.name).unwrap();
        assert_ne!(link_a, link_b);

        // Build an on-disk NativeList (save_flags = 0) referencing var_a in variable, visibility, blink, and interlock.
        let nl = NativeList {
            version: 3,
            save_flags: 0,
            part: ListNativePart { style_name: "DD00001".into(), ..Default::default() },
            image_library: None,
            color_library: None,
            text_library: None,
            list_kind: 0,
            image_resource_id: String::new(),
            disk_image_ids: Vec::new(),
            disk_image_extra: 0,
            color_resource_id: "ColorRes".into(),
            text_resource_id: "TextRes".into(),
            variable: make_disk_expr(&link_a, &var_a.name),
            num_states: 2,
            direction: 0,
            h_align: 1,
            v_align: 1,
            input_mode: 0,
            input_data: None,
            hold_delay: None,
            visibility: Some(make_disk_expr(&link_a, &var_a.name)),
            invisible_when_invalid: 0,
            blink: Some((make_disk_expr(&link_a, &var_a.name), 250)),
            interlock: Some(make_disk_expr(&link_a, &var_a.name)),
            touch_sound: 0,
            security_group: String::new(),
        };
        let mut node = Node::new_leaf(
            guid_bytes(GUID_NATIVE_LIST).unwrap(),
            "MsgLocalRemoto",
            [10, 10, 120, 30],
            &EMPTY_EXTENSION,
            &nl.write(),
        )
        .unwrap();

        // Simulate `replace_offline`: rewrite text segments from var_a to var_b, then resolve OIDs.
        let leaf_a = var_a.name.rsplit('.').next().unwrap();
        let leaf_b = var_b.name.rsplit('.').next().unwrap();
        if var_a.name.contains('.') || var_b.name.contains('.') {
            // Directly set the stale link (old ID, new name path) as `replace` produces on folder/name renames.
            let mut nl_stale = NativeList::parse(node.class_data()).unwrap();
            let stale_raw = format!("{{T,2:1.{},{}}}", var_a.id, var_b.name);
            for e in nl_stale.expressions_mut() {
                e.raw = if var_b.name.contains('.') {
                    let parts: Vec<&str> = var_b.name.split('.').collect();
                    parts
                        .iter()
                        .enumerate()
                        .map(|(i, p)| {
                            let kind = if i + 1 == parts.len() { "T" } else { "F" };
                            format!("{{{kind},2:1.{},{p}}}", var_a.id)
                        })
                        .collect::<Vec<_>>()
                        .join(".")
                } else {
                    stale_raw.clone()
                };
                e.compiled = format!("TagDB.{}", var_b.name);
            }
            node.set_class_data(&nl_stale.write()).unwrap();
        } else {
            assert!(node.replace(leaf_a, leaf_b).unwrap() > 0);
        }

        // Before resolving: OID still points to var_a.id!
        let before_nl = NativeList::parse(node.class_data()).unwrap();
        assert!(before_nl.variable.raw.contains(&format!(":1.{},", var_a.id)));

        // Resolve links -> ALL 4 expressions must now carry var_b's real OID!
        resolve_node_links(&mut node, &db).unwrap();
        let after_nl = NativeList::parse(node.class_data()).unwrap();
        assert_eq!(after_nl.variable.raw, link_b);
        assert_eq!(after_nl.visibility.as_ref().unwrap().raw, link_b);
        assert_eq!(after_nl.blink.as_ref().unwrap().0.raw, link_b);
        assert_eq!(after_nl.interlock.as_ref().unwrap().raw, link_b);
    }

    #[test]
    fn resolve_and_remap_image_with_touch_animation() {
        let Some(db) = load_example_tagdb() else { return };
        let mut iter = db.vars.iter().filter(|v| !v.name.starts_with('_'));
        let var_a = iter.next().expect("var_a");
        let var_b = iter.find(|v| v.id != var_a.id && v.name != var_a.name).expect("var_b");
        let (_, _, link_b) = resolve_var_link(&db, &var_b.name).unwrap();

        let img = Image {
            version: 15,
            original_path: "modo.bmp".into(),
            trans_flags: 0,
            mode_flags: 0x18,
            format_flags: 0x84,
            extra_flags: 0x0C,
            reserved: 0,
            color_depth: 8,
            transparent_color: Color(0),
            save_flags: 0,
            payload: ImagePayload::None,
            tail_flags: 0,
            tail_byte: 0,
            emf_transparent_color: Color(0),
        };
        let mut node = Node::new_leaf(
            guid_bytes(GUID_IMAGE).unwrap(),
            "ImgModo",
            [10, 10, 60, 40],
            &EMPTY_EXTENSION,
            &img.write(),
        )
        .unwrap();

        let mut bit_expr = anim::Expr::var(&var_b.name, anim::Use::Cond);
        // Simulate stale OID from var_a in raw link.
        bit_expr.raw = if var_b.name.contains('.') {
            let parts: Vec<&str> = var_b.name.split('.').collect();
            parts
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let kind = if i + 1 == parts.len() { "T" } else { "F" };
                    format!("{{{kind},2:1.{},{p}}}", var_a.id)
                })
                .collect::<Vec<_>>()
                .join(".")
        } else {
            format!("{{T,2:1.{},{}}}", var_a.id, var_b.name)
        };

        let ta = TouchAnimation {
            version: TOUCH_VERSION,
            extent: Extent::DEFAULT,
            reverse: false,
            touch_buzzer: true,
            output_buzzer: true,
            enable_touch: true,
            f_select_version: 2,
            rows: vec![
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::Bit { op: 0, dest: bit_expr },
                    internal_id: 1,
                },
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::PopupPanel {
                        action: popup_action::OPEN,
                        target: TouchPopupTarget::ByPanelId(10031),
                        position: Some(TouchPopupPosition::Mode(popup_position::CENTERED)),
                    },
                    internal_id: 2,
                },
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::Special(TouchSpecial::ChangePanel(15)),
                    internal_id: 3,
                },
            ],
        };
        ta.set_on_node(&mut node).unwrap();

        // Resolve OIDs inside TouchAnimation.
        resolve_node_links(&mut node, &db).unwrap();
        let after = TouchAnimation::from_node(&node).unwrap().unwrap();
        match &after.rows[0].op {
            TouchOp::Bit { dest, .. } => assert_eq!(dest.raw, link_b),
            other => panic!("unexpected row 0: {other:?}"),
        }

        // Collect panel refs.
        let refs = collect_node_panel_refs(&node, "Panel «SelMT»", false);
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].kind, "PopupOpenCentered");
        assert_eq!(refs[0].panel_id, 10031);
        assert_eq!(refs[1].kind, "ChangePanel");
        assert_eq!(refs[1].panel_id, 15);

        // Remap panel IDs via unified `remap_node_panel_ids`.
        let map = BTreeMap::from([(10031u32, 10051u32), (15, 55)]);
        assert_eq!(remap_node_panel_ids(&mut node, &map).unwrap(), (2, 1));
        let refs_after = collect_node_panel_refs(&node, "Panel «SelMT»", false);
        assert_eq!(refs_after[0].panel_id, 10051);
        assert_eq!(refs_after[1].panel_id, 55);
    }

    #[test]
    fn nativelist_replace_and_resolve_clears_old_var_usage() {
        let p = std::path::Path::new(
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz",
        );
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let db = TagDb::parse(
            crate::swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            crate::swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .unwrap();
        let mut streams = crate::swx::all_streams(&mut cfb);

        let mut target_idx = None;
        let mut old_var = None;
        let mut nl_name = None;
        for (idx, (path, bytes)) in streams.iter().enumerate() {
            if !path.replace('\\', "/").ends_with("/GraphicalObject") {
                continue;
            }
            let Ok(po) = crate::objects::PanelObjects::parse_fast(bytes) else { continue };
            for (_, node) in &po.objects {
                if node.kind() == "NativeList" {
                    if let Ok(nl) = NativeList::parse(node.class_data()) {
                        if let Some(v) = nl.variable_name() {
                            if db.find_var(&v).is_some() {
                                target_idx = Some(idx);
                                old_var = Some(v);
                                nl_name = Some(node.name());
                                break;
                            }
                        }
                    }
                }
            }
            if target_idx.is_some() {
                break;
            }
        }
        let (idx, old_name, obj_name) = (target_idx.unwrap(), old_var.unwrap(), nl_name.unwrap());
        let new_var = db
            .vars
            .iter()
            .find(|v| !v.name.starts_with('_') && v.name != old_name && !v.name.contains('.'))
            .or_else(|| db.vars.iter().find(|v| !v.name.starts_with('_') && v.name != old_name))
            .unwrap()
            .name
            .clone();

        let mut po = crate::objects::PanelObjects::parse(&streams[idx].1).unwrap();
        {
            let node = po.objects.iter_mut().map(|(_, n)| n).find(|n| n.name() == obj_name).unwrap();
            let mut nl = NativeList::parse(node.class_data()).unwrap();
            let old_id = db.find_var(&old_name).unwrap().id;
            let segs: Vec<&str> = new_var.split('.').collect();
            nl.variable.raw = segs
                .iter()
                .enumerate()
                .map(|(i, seg)| {
                    let k = if i + 1 == segs.len() { "T" } else { "F" };
                    format!("{{{k},2:1.{old_id},{seg}}}")
                })
                .collect::<Vec<_>>()
                .join(".");
            nl.variable.compiled = format!("TagDB.{new_var}");
            nl.variable.compiled2 = format!("TagDB.{new_var}");
            nl.variable.lists[0] = format!("{new_var}\r\n");
            nl.variable.lists[1] = format!("TagDB.{new_var}\r\n");
            nl.variable.lists[3] = format!("TagDB.{new_var}\r\n");
            node.set_class_data(&nl.write()).unwrap();
        }

        // Without `resolve_node_links`, `usage::scan` still sees the stale link to `old_name`!
        streams[idx].1 = po.stream();
        let u_stale = crate::usage::scan(&db, &streams);
        let obj_marker = format!("NativeList «{obj_name}»");
        assert!(
            crate::usage::uses_of(&u_stale, &old_name).iter().any(|l| l.contains(&obj_marker)),
            "stale OID should still report old variable {old_name}"
        );

        // Now run `resolve_node_links` -> stale OID is replaced with `new_var`'s real OID!
        {
            let node = po.objects.iter_mut().map(|(_, n)| n).find(|n| n.name() == obj_name).unwrap();
            resolve_node_links(node, &db).unwrap();
        }
        streams[idx].1 = po.stream();
        let u_fixed = crate::usage::scan(&db, &streams);
        assert!(
            !crate::usage::uses_of(&u_fixed, &old_name).iter().any(|l| l.contains(&obj_marker)),
            "after resolve_node_links, {obj_marker} must no longer reference {old_name}"
        );
        assert!(
            crate::usage::uses_of(&u_fixed, &new_var).iter().any(|l| l.contains(&obj_marker)),
            "after resolve_node_links, {obj_marker} must reference {new_var}"
        );
        assert!(u_fixed.broken.is_empty());
    }
}

