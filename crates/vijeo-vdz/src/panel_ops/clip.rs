//! Online / clipboard operations on [Clip] (`panel_objects`, `panel_edit`, `panel_insert`).

use std::collections::BTreeMap;

use vijeo_core::{AnimationSpec, NewObject, PanelEditOp, PanelInsertItem, PanelObject, SmartProperty, VijeoError, VijeoResult};

use crate::objects::{Clip, Node};
use crate::widgets::alarm_summary;
use crate::widgets::anim;
use crate::widgets::bargraph;
use crate::widgets::build::{self, PanelLookup};
use crate::widgets::expr;
use crate::widgets::lamp;
use crate::widgets::meter;
use crate::widgets::smartobj::{self, PropInput};
use crate::widgets::switch;
use crate::widgets::trend;

use super::disk::{is_anim_property_key, is_font_property_key, replace_node_structured_and_raw, scale_node, set_font_inline};
use super::links::{format_remap_summary, remap_node_panel_ids_breakdown};

/// Parsed tail, `set_props` inputs, and variables they reference.
type PropertyInputs = (smartobj::Tail, Vec<(String, PropInput)>, Vec<String>);

/// Builds `set_props` inputs for the requested properties based on each property's type in smart object `n`,
/// along with the variables they reference (to verify they exist).
fn property_inputs(n: &Node, props: &BTreeMap<String, String>) -> Result<PropertyInputs, String> {
    let t = match smartobj::read_any(n) {
        None => return Err(format!("'{}' is not a smart object: it has no properties", n.name())),
        Some(r) => r.map_err(|e| format!("failed to parse properties of '{}': {e}", n.name()))?,
    };
    let (mut inputs, mut vars) = (Vec::new(), Vec::new());
    for (name, value) in props {
        let ids: Vec<&str> = t.props.iter().map(|p| p.id.as_str()).collect();
        let p = t.props.iter().find(|p| p.id.eq_ignore_ascii_case(name)).ok_or_else(|| format!("'{}' does not have property '{name}' (available: {})", n.name(), ids.join(", ")))?;
        let input = match &p.value {
            smartobj::PropValue::Tag { .. } => {
                let v = value.trim();
                if !v.is_empty() {
                    vars.push(v.to_owned());
                }
                PropInput::Variable(v.to_owned())
            }
            smartobj::PropValue::Color(_) => PropInput::Color(value.clone()),
            smartobj::PropValue::AlarmGroup { .. } => PropInput::AlarmGroup { id: 0, name: value.trim().to_owned() },
            _ => PropInput::Combo(value.clone()),
        };
        inputs.push((p.id.clone(), input));
    }
    Ok((t, inputs, vars))
}

fn apply_node_properties(n: &mut Node, props: &BTreeMap<String, String>) -> Result<(Vec<String>, Vec<String>), String> {
    if props.is_empty() {
        return Err("no properties specified".into());
    }
    if smartobj::read_any(n).is_some() {
        let (mut t, inputs, vars) = property_inputs(n, props)?;
        let done = smartobj::set_props(&mut t, &inputs)?;
        smartobj::write(n, &t)?;
        return Ok((done, vars));
    }
    if n.is_group() {
        return Err(format!("'{}' is not a smart object: it has no properties", n.name()));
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
    if !font_props.is_empty() {
        all_done.extend(set_font_inline(n, &font_props)?);
    }
    if other_props.is_empty() {
        return Ok((all_done, Vec::new()));
    }
    let (done, vars) = match n.kind().as_str() {
        "AlarmSummary" => {
            let done = alarm_summary::set_alarm_summary_properties(n, &other_props, |q| {
                let t = q.trim();
                if t.is_empty() {
                    Err("alarm group name cannot be empty".into())
                } else {
                    Ok(t.to_owned())
                }
            })?;
            (done, Vec::new())
        }
        "Switch" => switch::set_switch_properties(n, &other_props)?,
        "DataDisplay" => expr::set_data_display_properties(n, &other_props)?,
        "NativeList" => expr::set_native_list_properties(n, &other_props)?,
        "Lamp" => lamp::set_lamp_properties(n, &other_props)?,
        "BarGraph" => bargraph::set_bargraph_properties(n, &other_props)?,
        "Meter" => meter::set_meter_properties(n, &other_props)?,
        "TrendGraph" => trend::set_trend_properties(n, &other_props)?,
        kind => {
            if let Some(bad_key) = other_props.keys().find(|k| !is_anim_property_key(k)) {
                return Err(format!(
                    "'{}' is not a smart object and does not support property '{bad_key}' (supported on {kind}: font, font_type, font_face, font_size, font_width, font_style, font_bold, variable, data_type, format, whole_digits, decimal_digits, zero_suppress, round_off, display_length, input_status, interlock, visibility)",
                    n.name()
                ));
            }
            anim::set_node_anim_properties(n, &other_props)?
        }
    };
    all_done.extend(done);
    Ok((all_done, vars))
}

/// Updates `props` on smart object or widget `n` (`Switch`, `DataDisplay`, `NativeList`, `AlarmSummary`,
/// or animation-backed `interlock`/`visibility`). Returns one line per change.
pub fn set_properties(n: &mut Node, props: &BTreeMap<String, String>) -> Result<Vec<String>, String> {
    Ok(apply_node_properties(n, props)?.0)
}

/// The single top-level smart object in a part (target of `properties` in `panel_insert`).
fn smart_target(nodes: &[Node]) -> Result<usize, String> {
    let idx: Vec<usize> = nodes.iter().enumerate().filter(|(_, n)| n.kind() == "SmartObject").map(|(i, _)| i).collect();
    match idx.len() {
        1 => Ok(idx[0]),
        0 => Err("part is not a smart object: `properties` cannot be used".into()),
        n => Err(format!("part contains {n} smart objects: `properties` only applies to a single smart object")),
    }
}

/// Variables referenced by `properties` on a `panel_insert` item over its part's objects.
pub fn insert_property_variables(nodes: &[Node], props: &BTreeMap<String, String>) -> Result<Vec<String>, String> {
    if props.is_empty() {
        return Ok(Vec::new());
    }
    let i = smart_target(nodes)?;
    Ok(property_inputs(&nodes[i], props)?.2)
}

/// Variables referenced by `set_properties` operations in `panel_edit`, against the copied panel.
pub fn edit_property_variables(clip: &Clip, ops: &[PanelEditOp]) -> VijeoResult<Vec<String>> {
    let mut v = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        if let PanelEditOp::SetProperties { object, properties } = op {
            // An object that does not exist yet (created or renamed by an earlier operation) is checked in `apply`.
            let Ok(p) = clip.resolve(object) else { continue };
            let mut probe = clip.node(&p).clone();
            v.extend(apply_node_properties(&mut probe, properties).map_err(|e| bad(&format!("operations[{i}]"), e))?.1);
        }
    }
    Ok(v)
}

/// Returns whether any operation modifies smart object properties.
pub fn has_property_edits(ops: &[PanelEditOp]) -> bool {
    ops.iter().any(|op| matches!(op, PanelEditOp::SetProperties { .. }))
}

/// Maximum number of strings per object in `panel_objects` (images and smart objects have many).
const MAX_STRINGS: usize = 40;

/// Extracts display texts and variable names from an object's strings. Variable references appear in several
/// forms (`TagDB.X`, `X`, `{F,...}.{T,...}`): the name is taken from `TagDB.X` lines and `{F,...}.{T,...}` raw
/// links (covering uncompiled expressions), and the raw/internal strings are omitted from display texts.
fn classify(strings: Vec<String>) -> (Vec<String>, Vec<String>) {
    let mut vars: Vec<String> = Vec::new();
    let mut push_var = |v: &str| {
        let v = v.trim();
        if !v.is_empty() && !v.contains('(') && !v.contains(' ') && !vars.iter().any(|x| x == v) {
            vars.push(v.to_owned());
        }
    };
    for s in &strings {
        for line in s.lines() {
            if let Some(v) = line.trim().strip_prefix("TagDB.") {
                push_var(v);
            }
        }
        if s.contains("{T,") || s.contains("{F,") {
            for v in expr::extract_raw_vars(s) {
                push_var(&v);
            }
        }
    }
    let mut texts: Vec<String> = Vec::new();
    let mut priority: Vec<String> = Vec::new();
    for s in strings {
        let trimmed = s.trim();
        let internal = trimmed.starts_with("TagDB.")
            || s.contains("{T,")
            || s.contains("{F,")
            || vars.iter().any(|v| v == trimmed);
        if !internal && !trimmed.is_empty() {
            if s.starts_with("font=")
                || s.starts_with("numeric=")
                || s.starts_with("length=")
                || s.starts_with("interlock=")
                || s.starts_with("visibility=")
                || s.starts_with("alarm_group=")
                || s.starts_with("touch=")
                || s.starts_with("action=")
            {
                if !priority.contains(&s) {
                    priority.push(s);
                }
            } else if !texts.contains(&s) {
                texts.push(s);
            }
        }
    }
    if texts.len() + priority.len() > MAX_STRINGS {
        texts.truncate(MAX_STRINGS.saturating_sub(priority.len()));
    }
    texts.extend(priority);
    (texts, vars)
}

/// Smart object properties for `panel_objects`.
fn smart_properties(t: &smartobj::Tail) -> Vec<SmartProperty> {
    smartobj::describe(t)
        .into_iter()
        .map(|(name, kind, label, value, options)| SmartProperty { label: label.filter(|l| *l != name), name, kind, value, options })
        .collect()
}

fn to_object(n: &Node, prefix: &str) -> PanelObject {
    let path = if prefix.is_empty() { n.name() } else { format!("{prefix}/{}", n.name()) };
    let r = n.rect();
    // In smart objects, the tail strings contain the part's Java code: expose its properties instead.
    let (strings, variables, smart_object, properties) = match smartobj::read(n) {
        Some(Ok(t)) => {
            let vars = t.props.iter().filter_map(|p| p.variable()).collect();
            (Vec::new(), vars, smartobj::item_id(n), smart_properties(&t))
        }
        Some(Err(e)) => {
            tracing::warn!(object = %path, "failed to read smart object properties: {e}");
            (Vec::new(), Vec::new(), smartobj::item_id(n), Vec::new())
        }
        None => {
            let (s, v) = classify(n.strings());
            (s, v, None, Vec::new())
        }
    };
    PanelObject {
        smart_object,
        properties,
        children: n.children().iter().map(|(_, c)| to_object(c, &path)).collect(),
        path,
        name: n.name(),
        kind: n.kind(),
        left: r[0],
        top: r[1],
        width: r[2] - r[0] + 1,
        height: r[3] - r[1] + 1,
        strings,
        variables,
    }
}

pub fn to_objects(clip: &Clip) -> Vec<PanelObject> {
    clip.objects.iter().map(|n| to_object(n, "")).collect()
}

pub fn count(objs: &[PanelObject]) -> usize {
    objs.iter().map(|o| 1 + count(&o.children)).sum()
}

fn bad(field: &str, reason: impl Into<String>) -> VijeoError {
    VijeoError::invalid(field, reason)
}

fn resolve(clip: &Clip, object: &str) -> VijeoResult<Vec<usize>> {
    clip.resolve(object).map_err(|e| bad("object", e))
}

/// Applies `ops` in order. Returns a description of what each operation did.
pub fn apply(clip: &mut Clip, ops: &[PanelEditOp], panels: PanelLookup) -> VijeoResult<Vec<String>> {
    let mut changes = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        let field = format!("operations[{i}]");
        let err = |e: String| bad(&field, e);
        let done = match op {
            PanelEditOp::Rename { object, new_name } => {
                let p = resolve(clip, object)?;
                let new_name = new_name.trim();
                if clip.walk().iter().any(|(q, path)| *q != p && path.rsplit('/').next() == Some(new_name)) {
                    return Err(err(format!("another object named '{new_name}' already exists in the panel")));
                }
                let old = clip.node(&p).name();
                clip.node_mut(&p).rename(new_name).map_err(err)?;
                format!("'{old}' → '{new_name}'")
            }
            PanelEditOp::Move { object, dx, dy } => {
                let p = resolve(clip, object)?;
                clip.node_mut(&p).shift(*dx, *dy).map_err(err)?;
                clip.refit_ancestors(&p).map_err(err)?;
                format!("'{object}' shifted by ({dx}, {dy})")
            }
            PanelEditOp::MoveTo { object, x, y } => {
                let p = resolve(clip, object)?;
                let r = clip.node(&p).rect();
                clip.node_mut(&p).shift(x - r[0], y - r[1]).map_err(err)?;
                clip.refit_ancestors(&p).map_err(err)?;
                format!("'{object}' moved to ({x}, {y})")
            }
            PanelEditOp::SetLinePoints { object, start, end } => {
                let p = resolve(clip, object)?;
                clip.node_mut(&p).set_line_points(*start, *end).map_err(err)?;
                clip.refit_ancestors(&p).map_err(err)?;
                format!("'{object}' line endpoints set to {start:?}, {end:?}")
            }
            PanelEditOp::Resize { object, width, height } => {
                let p = resolve(clip, object)?;
                if clip.node(&p).is_group() {
                    return Err(err(format!("'{object}' is a group: resize its child objects instead")));
                }
                if *width < 1 || *height < 1 {
                    return Err(err("width and height must be at least 1".into()));
                }
                let r = clip.node(&p).rect();
                clip.node_mut(&p).resize([r[0], r[1], r[0] + width - 1, r[1] + height - 1]).map_err(err)?;
                clip.refit_ancestors(&p).map_err(err)?;
                format!("'{object}' resized to {width} × {height}")
            }
            PanelEditOp::Scale { object, scale_x, scale_y, origin_x, origin_y, scale_fonts } => {
                let (leaves, fonts) = match object {
                    Some(o) => {
                        let p = resolve(clip, o)?;
                        let (l, f, _) = scale_node(clip.node_mut(&p), None, *scale_x, *scale_y, *origin_x, *origin_y, *scale_fonts).map_err(err)?;
                        clip.refit_ancestors(&p).map_err(err)?;
                        (l, f)
                    }
                    None => {
                        let mut total_leaves = 0usize;
                        let mut total_fonts = 0usize;
                        for o in &mut clip.objects {
                            let (l, f, _) = scale_node(o, None, *scale_x, *scale_y, *origin_x, *origin_y, *scale_fonts).map_err(err)?;
                            total_leaves += l;
                            total_fonts += f;
                        }
                        (total_leaves, total_fonts)
                    }
                };
                let target_label = object.as_deref().unwrap_or("panel");
                if *scale_fonts {
                    format!("scaled '{target_label}' by ({scale_x:.3}, {scale_y:.3}): {leaves} object(s), {fonts} font(s)")
                } else {
                    format!("scaled '{target_label}' by ({scale_x:.3}, {scale_y:.3}): {leaves} object(s)")
                }
            }
            PanelEditOp::SetText { object, old, new } => {
                let p = resolve(clip, object)?;
                let n = clip.node_mut(&p).set_text(old, new).map_err(err)?;
                if n == 0 {
                    let (texts, _) = classify(clip.node(&p).strings());
                    return Err(err(format!("'{object}' does not contain text '{old}' (has: {texts:?})")));
                }
                format!("'{object}': text '{old}' → '{new}'")
            }
            PanelEditOp::Replace { object, old, new } => {
                if old.is_empty() {
                    return Err(err("text to replace is empty".into()));
                }
                let n = match object {
                    Some(o) => {
                        let p = resolve(clip, o)?;
                        replace_node_structured_and_raw(clip.node_mut(&p), &[], old, new).map_err(err)?.0
                    }
                    None => {
                        let mut n = 0;
                        for o in &mut clip.objects {
                            n += replace_node_structured_and_raw(o, &[], old, new).map_err(err)?.0;
                        }
                        n
                    }
                };
                if n == 0 {
                    return Err(err(format!("'{old}' does not appear in {}", object.as_deref().map(|o| format!("'{o}'")).unwrap_or("the panel".into()))));
                }
                format!("'{old}' → '{new}' in {n} string(s) of {}", object.as_deref().unwrap_or("the panel"))
            }
            PanelEditOp::Delete { object } => {
                let p = resolve(clip, object)?;
                clip.remove(&p).map_err(err)?;
                format!("'{object}' deleted")
            }
            PanelEditOp::Animate { object, animations } => {
                if animations.is_empty() {
                    return Err(err("no animations specified".into()));
                }
                let p = resolve(clip, object)?;
                let done = build::animate(clip.node_mut(&p), animations).map_err(err)?;
                format!("'{object}': {}", done.join(", "))
            }
            PanelEditOp::RemoveAnimations { object, kinds } => {
                let p = resolve(clip, object)?;
                let n = build::remove_animations(clip.node_mut(&p), kinds).map_err(err)?;
                if n == 0 {
                    return Err(err(format!("'{object}' does not have those animations")));
                }
                format!("'{object}': {n} animation(s) removed")
            }
            PanelEditOp::SetActions { object, on_touch, on_release, while_pressed } => {
                let p = resolve(clip, object)?;
                if on_touch.is_none() && on_release.is_none() && while_pressed.is_none() {
                    return Err(err("specify `on_touch`, `on_release`, or `while_pressed`".into()));
                }
                build::set_actions(clip.node_mut(&p), on_touch.as_deref(), on_release.as_deref(), while_pressed.as_deref(), panels).map_err(err)?;
                format!("'{object}': actions updated")
            }
            PanelEditOp::SetColors { object, fill, line, text, on, off } => {
                let p = resolve(clip, object)?;
                let c = build::ColorChange { fill: fill.as_deref(), line: line.as_deref(), text: text.as_deref(), on: on.as_deref(), off: off.as_deref() };
                build::set_colors(clip.node_mut(&p), &c).map_err(err)?;
                format!("'{object}': colors updated")
            }
            PanelEditOp::SetProperties { object, properties } => {
                let p = resolve(clip, object)?;
                let done = set_properties(clip.node_mut(&p), properties).map_err(err)?;
                format!("'{object}': {}", done.join(", "))
            }
            PanelEditOp::RemapPanelIds { mapping } => {
                if mapping.is_empty() {
                    return Err(err("mapping is empty".into()));
                }
                let (mut total_actions, mut total_switches, mut total_touch, mut total_both) = (0, 0, 0, 0);
                for n in &mut clip.objects {
                    let (a, s, t, b) = remap_node_panel_ids_breakdown(n, mapping).map_err(err)?;
                    total_actions += a;
                    total_switches += s;
                    total_touch += t;
                    total_both += b;
                }
                format_remap_summary(total_actions, total_switches, total_touch, total_both)
            }
            PanelEditOp::SetMasterPanel { .. } => {
                return Err(err("set_master_panel is only supported in offline (.vdz) mode".into()));
            }
            PanelEditOp::BringToFront { .. }
            | PanelEditOp::SendToBack { .. }
            | PanelEditOp::MoveForward { .. }
            | PanelEditOp::MoveBackward { .. }
            | PanelEditOp::Group { .. }
            | PanelEditOp::Ungroup { .. } => {
                return Err(err(
                    "Z-order (bring_to_front/send_to_back/move_forward/move_backward) and group/ungroup are only supported in offline (.vdz) mode".into(),
                ));
            }
        };
        changes.push(done);
    }
    clip.reanchor();
    Ok(changes)
}

/// Prepares an object for insertion: moves it to (`x`, `y`), renames it, and applies
/// replacements and animations. `nodes` are the source's top-level objects.
pub fn prepare_insert(mut nodes: Vec<Node>, tags: Vec<u8>, item: &PanelInsertItem, field: &str) -> VijeoResult<Clip> {
    let err = |e: String| bad(field, e);
    if nodes.is_empty() {
        return Err(err("source has no objects".into()));
    }
    let left = nodes.iter().map(|n| n.rect()[0]).min().unwrap();
    let top = nodes.iter().map(|n| n.rect()[1]).min().unwrap();
    for n in &mut nodes {
        n.shift(item.x - left, item.y - top).map_err(err)?;
    }
    if let Some(name) = item.name.as_deref() {
        if nodes.len() != 1 {
            return Err(err(format!("part has {} objects: `name` only applies to a single object", nodes.len())));
        }
        nodes[0].rename(name.trim()).map_err(err)?;
    }
    for r in &item.replace {
        let mut n = 0;
        for node in &mut nodes {
            n += node.replace_all(&r.old, &r.new).map_err(err)?;
        }
        if n == 0 {
            return Err(err(format!("'{}' does not appear in the object", r.old)));
        }
    }
    if !item.properties.is_empty() {
        let i = smart_target(&nodes).map_err(err)?;
        set_properties(&mut nodes[i], &item.properties).map_err(err)?;
    }
    animate_insert(&mut nodes, item, item.visibility.as_deref(), field)?;
    let mut clip = Clip { anchor: (item.x, item.y), objects: nodes, tags };
    clip.reanchor();
    Ok(clip)
}

/// Animations for an inserted object (`visibility` included, except on new switches which store it internally).
pub(super) fn animate_insert(nodes: &mut [Node], item: &PanelInsertItem, visibility: Option<&str>, field: &str) -> VijeoResult<()> {
    let mut specs = item.animations.clone();
    if let Some(v) = visibility {
        specs.insert(0, AnimationSpec::Visibility { variable: v.to_owned(), invert: false });
    }
    if specs.is_empty() {
        return Ok(());
    }
    if nodes.len() != 1 || nodes[0].is_group() {
        return Err(bad(field, "animations (and `visibility`) only apply to a single non-group object, not groups or multi-object parts"));
    }
    build::animate(&mut nodes[0], &specs).map_err(|e| bad(field, e))?;
    Ok(())
}

/// Base name for new objects of each kind (Vijeo uses the type plus a number: `Switch01`).
fn base_name(o: &NewObject) -> &'static str {
    match o {
        NewObject::Switch { .. } => "Switch",
        NewObject::Lamp { .. } => "Lamp",
        NewObject::NumericDisplay { .. } => "NumericDisplay",
        NewObject::StringDisplay { .. } => "StringDisplay",
        NewObject::Text { .. } => "Text",
        NewObject::Rectangle { .. } => "Rectangle",
        NewObject::Ellipse { .. } => "Ellipse",
        NewObject::Line { .. } => "Line",
        NewObject::BarGraph { .. } => "BarGraph",
        NewObject::Meter { .. } => "Meter",
        NewObject::Arc { .. } => "Arc",
        NewObject::Polyline { .. } => "Polyline",
        NewObject::Polygon { .. } => "Polygon",
        NewObject::TrendGraph { .. } => "TrendGraph",
        NewObject::AlarmSummary { .. } => "AlarmSummary",
        NewObject::MessageDisplay { .. } => "MessageDisplay",
        NewObject::ImageDisplay { .. } => "ImageDisplay",
    }
}

/// First `<base>NN` not in `taken` (and appends it to `taken`).
pub fn free_name(base: &str, taken: &mut Vec<String>) -> String {
    let name = (1..).map(|i| format!("{base}{i:02}")).find(|n| !taken.iter().any(|t| t.eq_ignore_ascii_case(n))).unwrap();
    taken.push(name.clone());
    name
}

/// Builds a new object from `item.create`. `taken` holds names already in the panel (used to pick a free one).
pub fn create_insert(item: &PanelInsertItem, field: &str, panels: PanelLookup, taken: &mut Vec<String>) -> VijeoResult<Clip> {
    let o = item.create.as_ref().ok_or_else(|| bad(field, "missing `create`"))?;
    if !item.replace.is_empty() {
        return Err(bad(field, "`replace` cannot be used with `create`: specify texts and variables directly"));
    }
    let name = match item.name.as_deref().map(str::trim) {
        Some(n) if !n.is_empty() => {
            taken.push(n.to_owned());
            n.to_owned()
        }
        _ => free_name(base_name(o), taken),
    };
    let is_switch = matches!(o, NewObject::Switch { .. });
    let in_class = if is_switch { item.visibility.as_deref() } else { None };
    let node = build::new_object(o, &name, item.x, item.y, item.width, item.height, in_class, panels).map_err(|e| bad(field, e))?;
    let mut nodes = vec![node];
    animate_insert(&mut nodes, item, if is_switch { None } else { item.visibility.as_deref() }, field)?;
    let mut clip = Clip { anchor: (item.x, item.y), objects: nodes, tags: crate::objects::EMPTY_TAGS.to_vec() };
    clip.reanchor();
    Ok(clip)
}

/// Variables used by a `panel_insert` item (to verify they exist).
pub fn insert_variables(item: &PanelInsertItem) -> Vec<String> {
    let mut v: Vec<String> = item.create.as_ref().map(build::object_variables).unwrap_or_default().into_iter().map(|s| s.trim().to_owned()).collect();
    v.extend(item.visibility.iter().map(|s| s.trim().to_owned()));
    v.extend(item.animations.iter().map(|a| build::animation_variables(a).trim().to_owned()));
    v
}

#[allow(dead_code)]
pub(super) fn remap_panel_ids_in_node(node: &mut Node, mapping: &BTreeMap<u32, u32>) -> Result<(usize, usize), String> {
    super::links::remap_node_panel_ids(node, mapping)
}

/// Variables used by `panel_edit` operations.
pub fn edit_variables(ops: &[PanelEditOp]) -> Vec<String> {
    let mut v = Vec::new();
    for op in ops {
        match op {
            PanelEditOp::Animate { animations, .. } => v.extend(animations.iter().map(|a| build::animation_variables(a).trim().to_owned())),
            PanelEditOp::SetActions { on_touch, on_release, while_pressed, .. } => {
                for a in [on_touch, on_release, while_pressed].into_iter().flatten().flatten() {
                    v.extend(build::action_variables(a).into_iter().map(|s| s.trim().to_owned()));
                }
            }
            _ => {}
        }
    }
    v
}

/// `(path, rect)` of all objects, used to compare what was pasted against what was expected.
pub fn summary(nodes: &[Node]) -> Vec<(String, [i32; 4])> {
    fn go(n: &Node, prefix: &str, out: &mut Vec<(String, [i32; 4])>) {
        let path = if prefix.is_empty() { n.name() } else { format!("{prefix}/{}", n.name()) };
        out.push((path.clone(), n.rect()));
        for (_, c) in n.children() {
            go(c, &path, out);
        }
    }
    let mut out = Vec::new();
    for n in nodes {
        go(n, "", &mut out);
    }
    out
}

/// Copy of `clip` shifted by (`dx`, `dy`), with the anchor recalculated.
pub fn shifted(clip: &Clip, dx: i32, dy: i32) -> VijeoResult<Clip> {
    let mut c = clip.clone();
    for n in &mut c.objects {
        n.shift(dx, dy).map_err(VijeoError::Internal)?;
    }
    c.reanchor();
    Ok(c)
}

/// Moves pasted objects (the `want.len()` objects after the first `before`) back into place when Vijeo
/// leaves them offset. Returns `true` if any object was moved.
pub fn realign(clip: &mut Clip, before: usize, want: &[Node]) -> VijeoResult<bool> {
    if clip.objects.len() != before + want.len() {
        return Ok(false);
    }
    let mut moved = false;
    for (got, w) in clip.objects[before..].iter_mut().zip(want) {
        let (g, w) = (got.rect(), w.rect());
        if (g[0], g[1]) != (w[0], w[1]) {
            got.shift(w[0] - g[0], w[1] - g[1]).map_err(VijeoError::Internal)?;
            moved = true;
        }
    }
    clip.reanchor();
    Ok(moved)
}

/// Differences between what was intended to be pasted and what ended up in the panel.
pub fn differences(want: &[Node], got: &[Node]) -> Vec<String> {
    let (w, g) = (summary(want), summary(got));
    if w == g {
        return Vec::new();
    }
    if w.len() != g.len() {
        return vec![format!("pasted {} objects, but the panel has {} where expected", w.len(), g.len())];
    }
    w.iter()
        .zip(&g)
        .filter(|(a, b)| a != b)
        .take(20)
        .map(|((pa, ra), (pb, rb))| {
            if pa != pb {
                format!("'{pa}' was renamed to '{pb}' (Vijeo does not allow duplicate names)")
            } else {
                format!("'{pa}' ended up at ({}, {}) instead of ({}, {})", rb[0], rb[1], ra[0], ra[1])
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::{guid_bytes, EMPTY_EXTENSION, EMPTY_TAGS};
    use crate::widgets::action::touch::{
        popup_action, popup_position, TouchAnimation, TouchOp, TouchPopupPosition, TouchPopupTarget, TouchRow,
        TouchSpecial, VERSION as TOUCH_VERSION,
    };
    use crate::widgets::anim::Extent;
    use crate::widgets::image::{Image, ImagePayload, GUID_IMAGE};
    use crate::widgets::shapes::Color;

    #[test]
    fn clip_apply_remap_panel_ids_updates_image_touch_animation() {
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
        let mut node =
            Node::new_leaf(guid_bytes(GUID_IMAGE).unwrap(), "ImgModo", [10, 10, 48, 48], &EMPTY_EXTENSION, &img.write())
                .unwrap();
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
                    op: TouchOp::PopupPanel {
                        action: popup_action::OPEN,
                        target: TouchPopupTarget::ByPanelId(10031),
                        position: Some(TouchPopupPosition::Mode(popup_position::CENTERED)),
                    },
                    internal_id: 1,
                },
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::Special(TouchSpecial::ChangePanel(12)),
                    internal_id: 2,
                },
            ],
        };
        ta.set_on_node(&mut node).unwrap();
        let mut clip = Clip { anchor: (10, 10), objects: vec![node], tags: EMPTY_TAGS.to_vec() };

        let ops = vec![PanelEditOp::RemapPanelIds {
            mapping: BTreeMap::from([(10031u32, 10051u32), (12, 52)]),
        }];
        let changes = apply(&mut clip, &ops, &|_, _| Err("unused".into())).unwrap();
        assert_eq!(changes, vec!["remap_panel_ids: 2 action(s) in 1 touch object(s)"]);

        let objs = to_objects(&clip);
        assert!(objs[0].strings.iter().any(|s| s == "touch=PopupOpen(P10051, Centered)"), "{:?}", objs[0].strings);
        assert!(objs[0].strings.iter().any(|s| s == "touch=ChangePanel(P52)"), "{:?}", objs[0].strings);
    }

    #[test]
    fn clip_set_properties_and_replace_alarm_group_and_interlock() {
        let no_panels = |_: build::RefKind, p: &str| Err(format!("panel not found: {p}"));
        let sw_spec: vijeo_core::NewObject = serde_json::from_value(serde_json::json!({
            "type": "switch",
            "label": "Cmd",
            "on_touch": [{"op": "toggle", "variable": "CmdVar"}]
        }))
        .unwrap();
        let sw_node = build::new_object(&sw_spec, "Btn01", 10, 10, None, None, None, &no_panels).unwrap();

        let alm_spec: vijeo_core::NewObject = serde_json::from_value(serde_json::json!({
            "type": "alarm_summary",
            "alarm_group": "Alarmas_LAB3"
        }))
        .unwrap();
        let alm_node = build::new_object(&alm_spec, "Alm01", 10, 50, None, None, None, &no_panels).unwrap();

        // Clipboard SmartObject with PropValue::AlarmGroup.
        let mut so_node = Clip::parse(&crate::objects::tests_support::sample(), Vec::new()).unwrap().objects.remove(0);
        so_node.rename("Banner01").unwrap();
        let mut tail = smartobj::tests::sample(9);
        tail.props.push(smartobj::Prop {
            id: "AlarmGroup".into(),
            ptype: 0x15,
            category: 9,
            flags: 9,
            value: smartobj::PropValue::AlarmGroup { id: 5519, name: Some(Some("Alarmas_LAB3".into())) },
        });
        smartobj::write(&mut so_node, &tail).unwrap();

        let mut clip = Clip { anchor: (10, 10), objects: vec![sw_node, alm_node, so_node], tags: EMPTY_TAGS.to_vec() };

        // 1. SetProperties on Switch (interlock), AlarmSummary (alarm_group), and SmartObject (AlarmGroup).
        let ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "set_properties", "object": "Btn01", "properties": {"interlock": "HMI_Local_SET == 3"}},
            {"op": "set_properties", "object": "Alm01", "properties": {"alarm_group": "Alarmas_LAB5"}},
            {"op": "set_properties", "object": "Banner01", "properties": {"AlarmGroup": "Alarmas_LAB5"}}
        ]))
        .unwrap();
        assert_eq!(edit_property_variables(&clip, &ops).unwrap(), vec!["HMI_Local_SET"]);
        let changes = apply(&mut clip, &ops, &no_panels).unwrap();
        assert_eq!(changes.len(), 3);

        let objs = to_objects(&clip);
        assert!(objs[0].strings.iter().any(|s| s == "interlock=HMI_Local_SET == 3"), "{:?}", objs[0].strings);
        assert!(objs[1].strings.iter().any(|s| s == "alarm_group=Alarmas_LAB5"), "{:?}", objs[1].strings);
        assert_eq!(
            objs[2].properties.iter().find(|p| p.name == "AlarmGroup").unwrap().value,
            "Alarmas_LAB5"
        );

        // 2. Replace composite interlock on clipboard Clip updates both raw and compiled.
        let rep: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "replace", "old": "HMI_Local_SET == 3", "new": "HMI_Local_SET == 5"}
        ]))
        .unwrap();
        apply(&mut clip, &rep, &no_panels).unwrap();
        let sw = switch::Switch::parse(clip.objects[0].class_data()).unwrap();
        let il = sw.interlock.as_ref().unwrap();
        assert_eq!(il.compiled, "(TagDB.HMI_Local_SET.getIntValue(0)) ==5");
        assert!(to_objects(&clip)[0].strings.iter().any(|s| s == "interlock=HMI_Local_SET == 5"));
    }

    #[test]
    fn classify_extracts_uncompiled_raw_links_and_trims_newlines() {
        let (texts, vars) = classify(vec![
            "TagDB.LAB3_A\nTagDB.LAB3_B\n".into(),
            "{T,2:1.99,LAB3_Uncompiled}".into(),
            "{F,2:1.5,Folder}.{T,2:1.6,Nested}".into(),
            "LAB3_A\n".into(),
            "TextoLocRemCompleto".into(),
            "interlock=HMI_Local_SET == 5".into(),
        ]);
        assert_eq!(vars, vec!["LAB3_A", "LAB3_B", "LAB3_Uncompiled", "Folder.Nested"]);
        assert_eq!(texts, vec!["TextoLocRemCompleto", "interlock=HMI_Local_SET == 5"]);
    }
}

