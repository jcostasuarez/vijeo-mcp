//! Offline editing of panels (base, popup, and master) directly on `.SwxCF`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use vijeo_core::PanelEditOp;

use crate::objects::{guid_bytes, Node, PanelObjects, EMPTY_EXTENSION};
use crate::screens;
use crate::widgets::build::{self, RefKind};
use crate::widgets::smartobj;

use super::clip::{edit_variables, has_property_edits};
use super::disk::{
    load_so_items, own_string_ids, replace_offline_with_groups, scale_node, set_properties_offline, set_text_offline,
};
use super::links::{format_remap_summary, remap_node_panel_ids_breakdown, resolve_node_links, resolve_var_link};
use super::status::{
    collect_panel_var_ids, comp_dir_of, compile_offline_scripts, load_tagdb, max_object_id, panel_node, panel_node_mut,
    panel_refit_ancestors, panel_remove, panel_resolve, panel_walk, resolve_offline_ref, StatusFlags,
};
use super::{Cfb, OfflinePanelEditResult};

/// COM CLSID of a Vijeo-Designer 6.3 plain `Group` container (`GroupObject`).
pub const GUID_GROUP: &str = "{3E217838-CB27-4AE0-9CBC-F7C1D1336474}";

/// Z-order repositioning operation within a parent container or panel root.
///
/// In Vijeo-Designer 6.3 panels, sibling index `0` is back-most (drawn first)
/// and `len - 1` is front-most (drawn last).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZOrderOp {
    BringToFront,
    SendToBack,
    MoveForward,
    MoveBackward,
}

fn node_has_smart_object(n: &Node) -> bool {
    if n.kind() == "SmartObject" || smartobj::item_id(n).is_some() {
        return true;
    }
    n.children().iter().any(|(_, c)| node_has_smart_object(c))
}

fn panel_has_smart_object(po: &PanelObjects) -> bool {
    po.objects.iter().any(|(_, n)| node_has_smart_object(n))
}

// ---------------------------------------------------------------------------------------------------------------
// Public entry points: `edit_panel_offline`, `edit_panel_offline_with_frame`, `insert_panel_offline`
// ---------------------------------------------------------------------------------------------------------------

/// Edits objects of any panel (base, popup window, or master panel) directly in `.SwxCF`,
/// without opening Vijeo or using the clipboard.
///
/// Updates `GraphicalObject`, `LangManagerData`, and `StatusFlags`, preserving the original `ObjectID`s and
/// verifying exact `PanelObjects::parse` roundtrip before writing.
#[allow(dead_code)]
pub fn edit_panel_offline(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    ops: &[PanelEditOp],
    dry_run: bool,
) -> Result<OfflinePanelEditResult, String> {
    edit_panel_offline_with_frame(cfb, target_index, group, panel, ops, None, dry_run)
}

/// Same as [`edit_panel_offline`], accepting an optional `frame_dir` to compile `Script` actions with
/// `ScriptEngine.dll` in `SetActions`.
#[allow(dead_code)]
pub fn edit_panel_offline_with_frame(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    ops: &[PanelEditOp],
    frame_dir: Option<&Path>,
    dry_run: bool,
) -> Result<OfflinePanelEditResult, String> {
    if ops.is_empty() {
        return Err("no operations specified".into());
    }
    let all_screens = screens::list_screens(cfb, target_index, false);
    let mut screen = screens::find_screen(&all_screens, group, panel)?.clone();
    let comp_dir = comp_dir_of(&screen.dir);
    let go_path = format!("{}/GraphicalObject", screen.dir);
    let sf_path = format!("{}/StatusFlags", screen.dir);
    let has_go_ops = ops.iter().any(|op| !matches!(op, PanelEditOp::SetMasterPanel { .. }));

    let mut ids = None;
    let mut po = match crate::swx::stream(cfb, &go_path) {
        Some(raw) if !raw.is_empty() => Some(PanelObjects::parse(&raw)?),
        _ if !has_go_ops => None,
        _ => return Err(format!("panel '{}' has no objects (missing GraphicalObject)", screen.path())),
    };
    let (lang_path, lang_res) = crate::langdb::load(cfb, target_index).ok_or("target is missing LangManager/LangManagerData")?;
    let mut lang = lang_res?;
    let db = load_tagdb(cfb, target_index)?;
    let target_model = crate::swx::read_targets(cfb, None)
        .get(target_index)
        .and_then(|t| t.model.clone());
    let caps = crate::validator::rules::hmi::capabilities_for_model(target_model.as_deref());
    let so_items = if has_property_edits(ops) { load_so_items(cfb, &comp_dir) } else { BTreeMap::new() };
    let needs_alarm_groups = has_property_edits(ops)
        || ops.iter().any(|op| matches!(op, PanelEditOp::Replace { .. }))
        || po.as_ref().is_some_and(panel_has_smart_object);
    let alarm_groups = if needs_alarm_groups {
        smartobj::alarm_group_name_ids_with_cfb(cfb, &comp_dir, &db)
    } else {
        Vec::new()
    };

    // Validate variables referenced in Animate / SetActions and compile scripts before mutating.
    for v in edit_variables(ops) {
        resolve_var_link(&db, &v)?;
    }
    let script_sources: Vec<String> = ops
        .iter()
        .flat_map(|op| match op {
            PanelEditOp::SetActions { on_touch, on_release, while_pressed, .. } => {
                [on_touch, on_release, while_pressed].into_iter().flatten().flat_map(|l| build::scripts(l)).collect()
            }
            _ => Vec::new(),
        })
        .collect();
    let compiled = compile_offline_scripts(&db, &all_screens, &script_sources, frame_dir)?;
    let lookup = |k: RefKind, q: &str| resolve_offline_ref(&all_screens, &compiled, k, q);

    let mut sf = match crate::swx::stream(cfb, &sf_path) {
        Some(raw) => StatusFlags::parse(&raw)?,
        None => StatusFlags::empty(),
    };

    let mut changes = Vec::new();
    let mut lang_dirty = false;
    let mut master_panel_update: Option<Option<u32>> = None;
    lang.begin_batch()?;
    let apply_res: Result<(), String> = (|| {
        for (i, op) in ops.iter().enumerate() {
            let prefix = format!("operations[{i}]");
            let done = match op {
                PanelEditOp::SetMasterPanel { master_panel_id } => {
                    if screen.group != screens::BASE {
                        return Err(format!("{prefix}: set_master_panel only applies to base panels (not '{}')", screen.group));
                    }
                    if let Some(mid) = *master_panel_id {
                        if !all_screens.iter().any(|s| s.group == screens::MASTER && s.id == mid) {
                            let avail: Vec<String> = all_screens
                                .iter()
                                .filter(|s| s.group == screens::MASTER)
                                .map(|s| format!("{} ({})", s.id, s.name))
                                .collect();
                            return Err(format!(
                                "{prefix}: no master panel exists with PanelID {mid} (available: {})",
                                if avail.is_empty() { "none".into() } else { avail.join(", ") }
                            ));
                        }
                        master_panel_update = Some(Some(mid));
                        format!("master panel → {mid}")
                    } else {
                        master_panel_update = Some(None);
                        "master panel unlinked".to_owned()
                    }
                }
                _ => {
                    let po = po.as_mut().expect("has_go_ops guarantees PanelObjects is loaded");
                    match op {
                        PanelEditOp::Rename { object, new_name } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            let new_name = new_name.trim();
                            if panel_walk(po).iter().any(|(q, path)| *q != p && path.rsplit('/').next() == Some(new_name)) {
                                return Err(format!("{prefix}: another object named '{new_name}' already exists in the panel"));
                            }
                            let old = panel_node(po, &p).name();
                            panel_node_mut(po, &p).rename(new_name).map_err(|e| format!("{prefix}: {e}"))?;
                            format!("'{old}' → '{new_name}'")
                        }
                        PanelEditOp::Move { object, dx, dy } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            panel_node_mut(po, &p).shift(*dx, *dy).map_err(|e| format!("{prefix}: {e}"))?;
                            panel_refit_ancestors(po, &p).map_err(|e| format!("{prefix}: {e}"))?;
                            format!("'{object}' shifted by ({dx}, {dy})")
                        }
                        PanelEditOp::MoveTo { object, x, y } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            let r = panel_node(po, &p).rect();
                            panel_node_mut(po, &p).shift(x - r[0], y - r[1]).map_err(|e| format!("{prefix}: {e}"))?;
                            panel_refit_ancestors(po, &p).map_err(|e| format!("{prefix}: {e}"))?;
                            format!("'{object}' moved to ({x}, {y})")
                        }
                        PanelEditOp::SetLinePoints { object, start, end } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            panel_node_mut(po, &p).set_line_points(*start, *end).map_err(|e| format!("{prefix}: {e}"))?;
                            panel_refit_ancestors(po, &p).map_err(|e| format!("{prefix}: {e}"))?;
                            format!("'{object}' line endpoints set to {start:?}, {end:?}")
                        }
                        PanelEditOp::Resize { object, width, height } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            if panel_node(po, &p).is_group() {
                                return Err(format!("{prefix}: '{object}' is a group: resize its child objects instead"));
                            }
                            if *width < 1 || *height < 1 {
                                return Err(format!("{prefix}: width and height must be at least 1"));
                            }
                            let r = panel_node(po, &p).rect();
                            panel_node_mut(po, &p)
                                .resize([r[0], r[1], r[0] + width - 1, r[1] + height - 1])
                                .map_err(|e| format!("{prefix}: {e}"))?;
                            panel_refit_ancestors(po, &p).map_err(|e| format!("{prefix}: {e}"))?;
                            format!("'{object}' resized to {width} × {height}")
                        }
                        PanelEditOp::Scale { object, scale_x, scale_y, origin_x, origin_y, scale_fonts } => {
                            let (leaves, fonts, dirty) = match object {
                                Some(o) => {
                                    let p = panel_resolve(po, o).map_err(|e| format!("{prefix}: {e}"))?;
                                    let res = scale_node(
                                        panel_node_mut(po, &p),
                                        Some(&mut lang),
                                        *scale_x,
                                        *scale_y,
                                        *origin_x,
                                        *origin_y,
                                        *scale_fonts,
                                    )
                                    .map_err(|e| format!("{prefix}: {e}"))?;
                                    panel_refit_ancestors(po, &p).map_err(|e| format!("{prefix}: {e}"))?;
                                    res
                                }
                                None => {
                                    let mut total_leaves = 0usize;
                                    let mut total_fonts = 0usize;
                                    let mut any_dirty = false;
                                    for (_, node) in &mut po.objects {
                                        let (l, f, d) = scale_node(
                                            node,
                                            Some(&mut lang),
                                            *scale_x,
                                            *scale_y,
                                            *origin_x,
                                            *origin_y,
                                            *scale_fonts,
                                        )
                                        .map_err(|e| format!("{prefix}: {e}"))?;
                                        total_leaves += l;
                                        total_fonts += f;
                                        any_dirty |= d;
                                    }
                                    (total_leaves, total_fonts, any_dirty)
                                }
                            };
                            if dirty {
                                lang_dirty = true;
                            }
                            let target_label = object.as_deref().unwrap_or("panel");
                            if *scale_fonts {
                                format!("scaled '{target_label}' by ({scale_x:.3}, {scale_y:.3}): {leaves} object(s), {fonts} font(s)")
                            } else {
                                format!("scaled '{target_label}' by ({scale_x:.3}, {scale_y:.3}): {leaves} object(s)")
                            }
                        }
                        PanelEditOp::SetText { object, old, new } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            let (n, lang_changed) =
                                set_text_offline(panel_node_mut(po, &p), &mut lang, old, new).map_err(|e| format!("{prefix}: {e}"))?;
                            if n == 0 {
                                let resolved: Vec<String> = own_string_ids(panel_node(po, &p))
                                    .into_iter()
                                    .filter_map(|id| lang.text(id).map(str::to_owned))
                                    .collect();
                                return Err(format!("{prefix}: '{object}' does not contain text '{old}' (has: {resolved:?})"));
                            }
                            if lang_changed {
                                lang_dirty = true;
                            }
                            format!("'{object}': text '{old}' → '{new}'")
                        }
                        PanelEditOp::Replace { object, old, new } => {
                            let (n, lang_changed) = match object {
                                Some(o) => {
                                    let p = panel_resolve(po, o).map_err(|e| format!("{prefix}: {e}"))?;
                                    replace_offline_with_groups(panel_node_mut(po, &p), &mut lang, &db, &alarm_groups, old, new)
                                        .map_err(|e| format!("{prefix}: {e}"))?
                                }
                                None => {
                                    let mut total = 0;
                                    let mut any_lang = false;
                                    for (_, node) in &mut po.objects {
                                        let (hits, lc) =
                                            replace_offline_with_groups(node, &mut lang, &db, &alarm_groups, old, new)
                                                .map_err(|e| format!("{prefix}: {e}"))?;
                                        total += hits;
                                        any_lang |= lc;
                                    }
                                    (total, any_lang)
                                }
                            };
                            if n == 0 {
                                return Err(format!(
                                    "{prefix}: '{old}' does not appear in {}",
                                    object.as_deref().map(|o| format!("'{o}'")).unwrap_or_else(|| "the panel".into())
                                ));
                            }
                            if lang_changed {
                                lang_dirty = true;
                            }
                            format!("'{old}' → '{new}' in {n} string(s) of {}", object.as_deref().unwrap_or("the panel"))
                        }
                        PanelEditOp::Delete { object } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            panel_remove(po, &p).map_err(|e| format!("{prefix}: {e}"))?;
                            format!("'{object}' deleted")
                        }
                        PanelEditOp::Animate { object, animations } => {
                            if animations.is_empty() {
                                return Err(format!("{prefix}: no animations specified"));
                            }
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            let node = panel_node_mut(po, &p);
                            let done = build::animate(node, animations).map_err(|e| format!("{prefix}: {e}"))?;
                            resolve_node_links(node, &db).map_err(|e| format!("{prefix}: {e}"))?;
                            crate::validator::rules::hmi::preflight_widget_node(&screen.name, node, &db, &caps)
                                .map_err(|e| format!("{prefix}: {e}"))?;
                            format!("'{object}': {}", done.join(", "))
                        }
                        PanelEditOp::RemoveAnimations { object, kinds } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            let n = build::remove_animations(panel_node_mut(po, &p), kinds).map_err(|e| format!("{prefix}: {e}"))?;
                            if n == 0 {
                                return Err(format!("{prefix}: '{object}' does not have those animations"));
                            }
                            format!("'{object}': {n} animation(s) removed")
                        }
                        PanelEditOp::SetActions { object, on_touch, on_release, while_pressed } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            if on_touch.is_none() && on_release.is_none() && while_pressed.is_none() {
                                return Err(format!("{prefix}: specify `on_touch`, `on_release`, or `while_pressed`"));
                            }
                            let node = panel_node_mut(po, &p);
                            build::set_actions(node, on_touch.as_deref(), on_release.as_deref(), while_pressed.as_deref(), &lookup)
                                .map_err(|e| format!("{prefix}: {e}"))?;
                            resolve_node_links(node, &db).map_err(|e| format!("{prefix}: {e}"))?;
                            crate::validator::rules::hmi::preflight_widget_node(&screen.name, node, &db, &caps)
                                .map_err(|e| format!("{prefix}: {e}"))?;
                            format!("'{object}': actions updated")
                        }
                        PanelEditOp::SetColors { object, fill, line, text, on, off } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            let c = build::ColorChange { fill: fill.as_deref(), line: line.as_deref(), text: text.as_deref(), on: on.as_deref(), off: off.as_deref() };
                            build::set_colors(panel_node_mut(po, &p), &c).map_err(|e| format!("{prefix}: {e}"))?;
                            format!("'{object}': colors updated")
                        }
                        PanelEditOp::SetProperties { object, properties } => {
                            if properties.is_empty() {
                                return Err(format!("{prefix}: no properties specified"));
                            }
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            let mut done = Vec::new();
                            if panel_node(po, &p).kind() == "Switch" {
                                if let Some(from) = properties.get("appearance_from") {
                                    use crate::widgets::switch::Switch;
                                    let path = panel_resolve(po, from).map_err(|e| format!("{prefix}: {e}"))?;
                                    let donor = panel_node(po, &path);
                                    if donor.kind() != "Switch" {
                                        return Err(format!("{prefix}: '{from}' is not a Switch"));
                                    }
                                    let source = Switch::parse(donor.class_data())?;
                                    let dest = panel_node_mut(po, &p);
                                    let mut switch = Switch::parse(dest.class_data())?;
                                    switch.copy_appearance(source).map_err(|e| format!("{prefix}: {e}"))?;
                                    dest.set_class_data(&switch.to_bytes())?;
                                    done.push(format!("appearance from '{from}'"));
                                }
                            }
                            let node = panel_node_mut(po, &p);
                            let is_so = node.kind() == "SmartObject" || smartobj::item_id(node).is_some();
                            let (legacy, extended): (BTreeMap<String, String>, BTreeMap<String, String>) = if is_so {
                                (properties.clone(), BTreeMap::new())
                            } else {
                                let mut leg = BTreeMap::new();
                                let mut ext = BTreeMap::new();
                                for (k, v) in properties {
                                    if k == "appearance_from" && !done.is_empty() { continue; }
                                    if build::is_extended_property_key(k) {
                                        ext.insert(k.clone(), v.clone());
                                    } else {
                                        leg.insert(k.clone(), v.clone());
                                    }
                                }
                                (leg, ext)
                            };
                            if !legacy.is_empty() {
                                let (d, lc) =
                                    set_properties_offline(node, &legacy, &mut lang, &db, &so_items, &alarm_groups)
                                        .map_err(|e| format!("{prefix}: {e}"))?;
                                if lc {
                                    lang_dirty = true;
                                }
                                done.extend(d);
                            }
                            if !extended.is_empty() {
                                let resolve_touch_panel = |is_popup: bool, query: &str| -> Result<u16, String> {
                                    let q = query.trim();
                                    let raw_num = q.strip_prefix('P').or_else(|| q.strip_prefix('p')).unwrap_or(q);
                                    if let Ok(id) = raw_num.parse::<u16>() {
                                        return Ok(id);
                                    }
                                    let grp = if is_popup { screens::POPUP } else { screens::BASE };
                                    let found = screens::find_screen(&all_screens, Some(grp), q)?;
                                    u16::try_from(found.id)
                                        .map_err(|_| format!("panel id {} exceeds u16 range", found.id))
                                };
                                let (ext_done, ext_vars) =
                                    build::apply_extended_properties(node, &extended, &resolve_touch_panel)
                                        .map_err(|e| format!("{prefix}: {e}"))?;
                                for v in &ext_vars {
                                    resolve_var_link(&db, v).map_err(|e| format!("{prefix}: {e}"))?;
                                }
                                resolve_node_links(node, &db).map_err(|e| format!("{prefix}: {e}"))?;
                                done.extend(ext_done);
                            }
                            crate::validator::rules::hmi::preflight_widget_node(&screen.name, node, &db, &caps)
                                .map_err(|e| format!("{prefix}: {e}"))?;
                            format!("'{object}': {}", done.join(", "))
                        }
                        PanelEditOp::BringToFront { object } => {
                            reorder_panel_object(po, object, ZOrderOp::BringToFront).map_err(|e| format!("{prefix}: {e}"))?
                        }
                        PanelEditOp::SendToBack { object } => {
                            reorder_panel_object(po, object, ZOrderOp::SendToBack).map_err(|e| format!("{prefix}: {e}"))?
                        }
                        PanelEditOp::MoveForward { object } => {
                            reorder_panel_object(po, object, ZOrderOp::MoveForward).map_err(|e| format!("{prefix}: {e}"))?
                        }
                        PanelEditOp::MoveBackward { object } => {
                            reorder_panel_object(po, object, ZOrderOp::MoveBackward).map_err(|e| format!("{prefix}: {e}"))?
                        }
                        PanelEditOp::Group { objects, group_name } => {
                            if ids.is_none() {
                                ids = Some(super::status::ObjectIds::read(cfb, &screen.dir, po)?);
                            }
                            let new_id = ids.as_mut().unwrap().allocate()?;
                            let created = group_panel_objects_with_id(po, objects, group_name.as_deref(), new_id)
                                .map_err(|e| format!("{prefix}: {e}"))?;
                            format!("grouped {} object(s) into '{created}'", objects.len())
                        }
                        PanelEditOp::Ungroup { object } => {
                            let children = ungroup_panel_object(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            format!("ungrouped '{object}' into {} object(s): {}", children.len(), children.join(", "))
                        }
                        PanelEditOp::RemapPanelIds { mapping } => {
                            if mapping.is_empty() {
                                return Err(format!("{prefix}: mapping is empty"));
                            }
                            let (mut total_actions, mut total_switches, mut total_touch, mut total_both) = (0, 0, 0, 0);
                            for (_, node) in &mut po.objects {
                                let (a, s, t, b) = remap_node_panel_ids_breakdown(node, mapping)
                                    .map_err(|e| format!("{prefix}: {e}"))?;
                                total_actions += a;
                                total_switches += s;
                                total_touch += t;
                                total_both += b;
                            }
                            format_remap_summary(total_actions, total_switches, total_touch, total_both)
                        }
                        PanelEditOp::SetMasterPanel { .. } => unreachable!(),
                    }
                }
            };
            changes.push(done);
        }
        Ok(())
    })();

    if let Err(e) = apply_res {
        lang.abort_batch();
        return Err(e);
    }
    lang.commit_batch()?;

    // Verify and prepare MasterPanelManagerStream if `SetMasterPanel` was requested.
    let mpm_write = if let Some(new_master) = master_panel_update {
        let (mpm_path, mut mpm) = screens::MasterPanelManager::load(cfb, target_index)?;
        match new_master {
            Some(mid) => mpm.link(mid, screen.id),
            None => mpm.links.retain(|l| l.base_id != screen.id),
        }
        let encoded = mpm.encode();
        screens::MasterPanelManager::parse(&encoded)
            .map_err(|e| format!("internal verification failed after editing MasterPanelManagerStream: {e}"))?;
        Some((mpm_path, encoded))
    } else {
        None
    };

    // Strict binary roundtrip verification before touching the CFB.
    let (go_write, objects) = if let Some(po) = &po {
        let new_go = po.stream();
        PanelObjects::parse(&new_go).map_err(|e| format!("internal verification failed after editing GraphicalObject: {e}"))?;
        let objects = screens::parse_panel_objects_with_alarm_groups(&new_go, Some(&lang), &alarm_groups)?;
        let write_pair = if has_go_ops {
            let var_ids = collect_panel_var_ids(po);
            sf.update_var_deps(&var_ids);
            let new_sf = sf.encode();
            StatusFlags::parse(&new_sf).map_err(|e| format!("internal verification failed after editing StatusFlags: {e}"))?;
            Some((new_go, new_sf))
        } else {
            None
        };
        (write_pair, objects)
    } else {
        (None, Vec::new())
    };
    screen.objects = objects.len();

    if !dry_run {
        if let Some((new_go, new_sf)) = go_write {
            if let Some(ids) = ids {
                ids.commit(cfb)?;
            }
            crate::swx::write_stream(cfb, &go_path, &new_go).map_err(|e| e.to_string())?;
            crate::swx::write_stream(cfb, &sf_path, &new_sf).map_err(|e| e.to_string())?;
            if lang_dirty {
                crate::swx::write_stream(cfb, &lang_path, &lang.b).map_err(|e| e.to_string())?;
            }
        }
        if let Some((mpm_path, encoded_mpm)) = mpm_write {
            crate::swx::write_stream(cfb, &mpm_path, &encoded_mpm).map_err(|e| e.to_string())?;
        }
    }

    Ok(OfflinePanelEditResult {
        screen,
        applied: !dry_run,
        changes,
        objects,
        warnings: Vec::new(),
        notes: Vec::new(),
    })
}

// ---------------------------------------------------------------------------------------------------------------
// Z-order and Group / Ungroup operations
// ---------------------------------------------------------------------------------------------------------------

fn siblings_mut<'a>(po: &'a mut PanelObjects, parent_path: &[usize]) -> &'a mut Vec<([u8; 16], Node)> {
    if parent_path.is_empty() {
        &mut po.objects
    } else {
        match panel_node_mut(po, parent_path) {
            Node::Group { children, .. } => children,
            Node::Leaf(_) => unreachable!("parent path traverses a non-group object"),
        }
    }
}

fn free_group_name(taken_lower: &BTreeSet<String>) -> String {
    let mut n = 1usize;
    loop {
        let cand = if n < 100 { format!("GroupObject{n:02}") } else { format!("GroupObject{n}") };
        if !taken_lower.contains(&cand.to_ascii_lowercase()) {
            return cand;
        }
        n += 1;
    }
}

/// Reorders a single object within its parent container (or panel root) according to `op`.
///
/// In Vijeo-Designer 6.3, sibling index `0` is back-most and `len - 1` is front-most.
/// Returns a human-readable summary of the change.
pub fn reorder_panel_object(po: &mut PanelObjects, object: &str, op: ZOrderOp) -> Result<String, String> {
    let p = panel_resolve(po, object)?;
    let parent_path = &p[..p.len() - 1];
    if !parent_path.is_empty() {
        let parent = panel_node(po, parent_path);
        if parent.kind() == "SmartObject" || smartobj::item_id(parent).is_some() {
            return Err(format!("cannot reorder children inside SmartObject '{}'", parent.name()));
        }
    }
    let idx = *p.last().unwrap();
    let siblings = siblings_mut(po, parent_path);
    let len = siblings.len();
    let name = siblings[idx].1.name();
    let (target_idx, verb) = match op {
        ZOrderOp::BringToFront => (len - 1, "brought to front"),
        ZOrderOp::SendToBack => (0, "sent to back"),
        ZOrderOp::MoveForward => ((idx + 1).min(len - 1), "moved forward"),
        ZOrderOp::MoveBackward => (idx.saturating_sub(1), "moved backward"),
    };
    if target_idx == idx {
        return Ok(format!("'{name}' unchanged (already at z-index {idx}/{len})"));
    }
    let entry = siblings.remove(idx);
    siblings.insert(target_idx, entry);
    Ok(format!("'{name}' {verb} (z-index {idx} → {target_idx})"))
}

/// Wraps two or more sibling objects into a new Vijeo-Designer 6.3 plain `Group` node (`GUID_GROUP`).
///
/// Children preserve their original `ObjectID`s, absolute panel coordinates, and relative Z-order.
/// The new group receives a fresh unique `ObjectID`, an accurate union bounding box, and the
/// on-disk plain v9 group tail (20 zero bytes). Returns the created group's name.
pub fn group_panel_objects(
    po: &mut PanelObjects,
    objects: &[String],
    group_name: Option<&str>,
) -> Result<String, String> {
    let new_id = max_object_id(po).checked_add(1).ok_or("panel object ID counter exhausted")?;
    group_panel_objects_with_id(po, objects, group_name, new_id)
}

fn group_panel_objects_with_id(
    po: &mut PanelObjects,
    objects: &[String],
    group_name: Option<&str>,
    new_id: u32,
) -> Result<String, String> {
    if objects.len() < 2 {
        return Err("group requires at least 2 objects".into());
    }
    let mut resolved = Vec::with_capacity(objects.len());
    let mut seen_paths = BTreeSet::new();
    for obj in objects {
        let p = panel_resolve(po, obj)?;
        if !seen_paths.insert(p.clone()) {
            return Err(format!("duplicate object '{obj}' in group selection"));
        }
        resolved.push(p);
    }

    let parent_path = resolved[0][..resolved[0].len() - 1].to_vec();
    if resolved.iter().any(|p| p[..p.len() - 1] != parent_path[..]) {
        return Err("all grouped objects must be siblings in the same container".into());
    }
    if !parent_path.is_empty() {
        let parent = panel_node(po, &parent_path);
        if parent.kind() == "SmartObject" || smartobj::item_id(parent).is_some() {
            return Err(format!("cannot group objects inside SmartObject '{}'", parent.name()));
        }
    }

    let taken_lower: BTreeSet<String> = panel_walk(po)
        .into_iter()
        .filter_map(|(_, path)| path.rsplit('/').next().map(|s| s.to_ascii_lowercase()))
        .collect();
    let name = match group_name {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err("group_name cannot be empty".into());
            }
            if taken_lower.contains(&trimmed.to_ascii_lowercase()) {
                return Err(format!("another object named '{trimmed}' already exists in the panel"));
            }
            trimmed.to_owned()
        }
        None => free_group_name(&taken_lower),
    };

    let mut indices: Vec<usize> = resolved.iter().map(|p| *p.last().unwrap()).collect();
    indices.sort_unstable();
    let insert_at = indices.last().copied().unwrap() - (indices.len() - 1);

    let siblings = siblings_mut(po, &parent_path);
    let mut selected = Vec::with_capacity(indices.len());
    for &idx in indices.iter().rev() {
        selected.push(siblings.remove(idx));
    }
    selected.reverse();

    let mut u = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    for (_, child) in &selected {
        let r = child.rect();
        u = [u[0].min(r[0]), u[1].min(r[1]), u[2].max(r[2]), u[3].max(r[3])];
    }
    let w = (u[2] - u[0] + 1).max(1);
    let h = (u[3] - u[1] + 1).max(1);
    let mut head_node = Node::new_leaf(
        guid_bytes(GUID_GROUP)?,
        &name,
        [u[0], u[1], w, h],
        &EMPTY_EXTENSION,
        &9u32.to_le_bytes(),
    )?;
    head_node.set_rect(u)?;
    let mut head = match head_node {
        Node::Leaf(v) => v,
        Node::Group { .. } => unreachable!(),
    };
    head[17..21].copy_from_slice(&new_id.to_le_bytes());

    let group_node = Node::Group { head, children: selected, tail: vec![0u8; 20] };
    siblings.insert(insert_at, ([0u8; 16], group_node));

    if !parent_path.is_empty() {
        let mut anc = parent_path;
        anc.push(insert_at);
        panel_refit_ancestors(po, &anc)?;
    }
    Ok(name)
}

/// Unwraps a plain `Group` node back into its parent container, preserving all children in Z-order.
///
/// Refuses to ungroup `SmartObject`s or non-group objects. Returns the unwrapped child names in Z-order.
pub fn ungroup_panel_object(po: &mut PanelObjects, group_object: &str) -> Result<Vec<String>, String> {
    let p = panel_resolve(po, group_object)?;
    let parent_path = p[..p.len() - 1].to_vec();
    if !parent_path.is_empty() {
        let parent = panel_node(po, &parent_path);
        if parent.kind() == "SmartObject" || smartobj::item_id(parent).is_some() {
            return Err(format!("cannot ungroup objects inside SmartObject '{}'", parent.name()));
        }
    }
    {
        let node = panel_node(po, &p);
        if node.kind() == "SmartObject" || smartobj::item_id(node).is_some() {
            return Err(format!("'{}' is a SmartObject and cannot be ungrouped", node.name()));
        }
        if !node.is_group() {
            return Err(format!("'{}' is not a group (kind: {})", node.name(), node.kind()));
        }
    }

    let idx = *p.last().unwrap();
    let siblings = siblings_mut(po, &parent_path);
    let (_, removed) = siblings.remove(idx);
    let Node::Group { children, .. } = removed else { unreachable!() };
    let child_names: Vec<String> = children.iter().map(|(_, c)| c.name()).collect();
    siblings.splice(idx..idx, children);

    if !parent_path.is_empty() {
        let mut anc = parent_path;
        anc.push(idx);
        panel_refit_ancestors(po, &anc)?;
    }
    Ok(child_names)
}

fn run_layout_edit(
    cfb: &mut Cfb,
    target_index: usize,
    panel_group: Option<&str>,
    panel: &str,
    dry_run: bool,
    f: impl FnOnce(&mut PanelObjects) -> Result<String, String>,
) -> Result<OfflinePanelEditResult, String> {
    let all_screens = screens::list_screens(cfb, target_index, false);
    let mut screen = screens::find_screen(&all_screens, panel_group, panel)?.clone();
    let comp_dir = comp_dir_of(&screen.dir);
    let go_path = format!("{}/GraphicalObject", screen.dir);
    let raw = crate::swx::stream(cfb, &go_path)
        .filter(|b| !b.is_empty())
        .ok_or_else(|| format!("panel '{}' has no objects (missing GraphicalObject)", screen.path()))?;
    let mut po = PanelObjects::parse(&raw)?;
    let lang = match crate::langdb::load(cfb, target_index) {
        Some((_, Ok(l))) => Some(l),
        _ => None,
    };
    let alarm_groups = if panel_has_smart_object(&po) {
        load_tagdb(cfb, target_index)
            .map(|db| smartobj::alarm_group_name_ids_with_cfb(cfb, &comp_dir, &db))
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let change = f(&mut po)?;
    let new_go = po.stream();
    PanelObjects::parse(&new_go)
        .map_err(|e| format!("internal verification failed after editing GraphicalObject: {e}"))?;
    let objects = screens::parse_panel_objects_with_alarm_groups(&new_go, lang.as_ref(), &alarm_groups)?;
    screen.objects = objects.len();

    if !dry_run {
        crate::swx::write_stream(cfb, &go_path, &new_go).map_err(|e| e.to_string())?;
    }

    Ok(OfflinePanelEditResult {
        screen,
        applied: !dry_run,
        changes: vec![change],
        objects,
        warnings: Vec::new(),
        notes: Vec::new(),
    })
}

/// Moves `object` to the front-most Z-order position within its parent container or panel root.
pub fn bring_to_front(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    object: &str,
    dry_run: bool,
) -> Result<OfflinePanelEditResult, String> {
    run_layout_edit(cfb, target_index, group, panel, dry_run, |po| {
        reorder_panel_object(po, object, ZOrderOp::BringToFront)
    })
}

/// Moves `object` to the back-most Z-order position within its parent container or panel root.
pub fn send_to_back(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    object: &str,
    dry_run: bool,
) -> Result<OfflinePanelEditResult, String> {
    run_layout_edit(cfb, target_index, group, panel, dry_run, |po| {
        reorder_panel_object(po, object, ZOrderOp::SendToBack)
    })
}

/// Moves `object` one step forward (towards the front) in Z-order within its parent container.
pub fn move_forward(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    object: &str,
    dry_run: bool,
) -> Result<OfflinePanelEditResult, String> {
    run_layout_edit(cfb, target_index, group, panel, dry_run, |po| {
        reorder_panel_object(po, object, ZOrderOp::MoveForward)
    })
}

/// Moves `object` one step backward (towards the back) in Z-order within its parent container.
pub fn move_backward(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    object: &str,
    dry_run: bool,
) -> Result<OfflinePanelEditResult, String> {
    run_layout_edit(cfb, target_index, group, panel, dry_run, |po| {
        reorder_panel_object(po, object, ZOrderOp::MoveBackward)
    })
}

/// Groups 2 or more sibling objects in a panel into a new Vijeo-Designer 6.3 `Group` container.
pub fn group(
    cfb: &mut Cfb,
    target_index: usize,
    panel_group: Option<&str>,
    panel: &str,
    objects: &[String],
    group_name: Option<&str>,
    dry_run: bool,
) -> Result<OfflinePanelEditResult, String> {
    run_layout_edit(cfb, target_index, panel_group, panel, dry_run, |po| {
        let name = group_panel_objects(po, objects, group_name)?;
        Ok(format!("grouped {} objects into '{name}'", objects.len()))
    })
}

/// Unwraps a plain `Group` node back into its parent container, preserving children in Z-order.
pub fn ungroup(
    cfb: &mut Cfb,
    target_index: usize,
    panel_group: Option<&str>,
    panel: &str,
    group_object: &str,
    dry_run: bool,
) -> Result<OfflinePanelEditResult, String> {
    run_layout_edit(cfb, target_index, panel_group, panel, dry_run, |po| {
        let children = ungroup_panel_object(po, group_object)?;
        Ok(format!("ungrouped '{group_object}' into {} object(s): {}", children.len(), children.join(", ")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::{guid_bytes, Node, EMPTY_EXTENSION};
    use crate::widgets::action::touch::{
        popup_action, popup_position, TouchAnimation, TouchOp, TouchPopupPosition, TouchPopupTarget, TouchRow,
        TouchSpecial, VERSION as TOUCH_VERSION,
    };
    use crate::widgets::anim::Extent;
    use crate::widgets::image::{Image, ImagePayload, GUID_IMAGE};
    use crate::widgets::shapes::Color;

    #[test]
    fn offline_remap_panel_ids_updates_image_touch_animation_on_disk() {
        let p = Path::new(
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz",
        );
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let all = screens::list_screens(&mut cfb, 0, false);
        let first_base = all.iter().find(|s| s.group == screens::BASE).unwrap().clone();
        let go_path = format!("{}/GraphicalObject", first_base.dir);
        let raw_go = crate::swx::stream(&mut cfb, &go_path).unwrap();
        let mut po = PanelObjects::parse(&raw_go).unwrap();

        let img = Image {
            version: 15,
            original_path: "modo_lab3.bmp".into(),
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
        let mut img_node =
            Node::new_leaf(guid_bytes(GUID_IMAGE).unwrap(), "ImgModoTest", [10, 10, 48, 48], &EMPTY_EXTENSION, &img.write())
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
        ta.set_on_node(&mut img_node).unwrap();
        po.objects.push(([0xAA; 16], img_node));
        crate::swx::write_stream(&mut cfb, &go_path, &po.stream()).unwrap();

        let ops = vec![PanelEditOp::RemapPanelIds {
            mapping: BTreeMap::from([(10031u32, 10051u32), (12, 52)]),
        }];
        let res = edit_panel_offline(&mut cfb, 0, Some("base"), &first_base.name, &ops, false).unwrap();
        assert!(res.changes[0].contains("2 action(s)"), "{:?}", res.changes);
        let obj = res.objects.iter().find(|o| o.name == "ImgModoTest").unwrap();
        assert!(obj.strings.iter().any(|s| s == "touch=PopupOpen(P10051, Centered)"), "{:?}", obj.strings);
        assert!(obj.strings.iter().any(|s| s == "touch=ChangePanel(P52)"), "{:?}", obj.strings);

        let streams: BTreeMap<String, Vec<u8>> =
            crate::swx::all_streams(&mut cfb).into_iter().map(|(k, v)| (k.replace('\\', "/"), v)).collect();
        let refs = crate::actions::collect_panel_refs(&streams);
        assert!(
            refs.iter().any(|r| r.location.contains("ImgModoTest") && r.kind == "PopupOpenCentered" && r.panel_id == 10051),
            "collect_panel_refs should see remapped popup 10051 on ImgModoTest"
        );
        assert!(
            refs.iter().any(|r| r.location.contains("ImgModoTest") && r.kind == "ChangePanel" && r.panel_id == 52),
            "collect_panel_refs should see remapped ChangePanel 52 on ImgModoTest"
        );
    }

    #[test]
    fn offline_edit_alarm_summary_and_interlocks_via_set_properties_and_replace() {
        let p = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\McpAlarmas.vdz"));
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let db = load_tagdb(&mut cfb, 0).unwrap();
        let all = screens::list_screens(&mut cfb, 0, false);
        let first_base = all.iter().find(|s| s.group == screens::BASE).unwrap().clone();
        let comp_dir = comp_dir_of(&first_base.dir);
        let groups = smartobj::alarm_group_name_ids_with_cfb(&mut cfb, &comp_dir, &db);
        let group_name = groups.first().map(|(_, n)| n.clone()).unwrap_or_else(|| "AlarmGroup1".into());
        let var = db.vars.iter().find(|v| !v.name.starts_with('_')).unwrap().clone();
        let var_name = var.name.clone();

        // Insert Switch, DataDisplay, and AlarmSummary into the base panel.
        let items: Vec<vijeo_core::PanelInsertItem> = serde_json::from_value(serde_json::json!([
            {
                "create": {"type": "switch", "label": "Cmd", "on_touch": [{"op": "toggle", "variable": var_name}]},
                "x": 10, "y": 10, "name": "SwInterlock"
            },
            {
                "create": {"type": "numeric_display", "variable": var_name, "input": true},
                "x": 10, "y": 50, "name": "DispInterlock"
            },
            {
                "create": {"type": "alarm_summary", "alarm_group": group_name},
                "x": 10, "y": 90, "name": "AlmSumTest"
            }
        ]))
        .unwrap();
        crate::panel_ops::insert_panel_offline(&mut cfb, 0, Some("base"), &first_base.name, &items, None, false).unwrap();

        // Also inject an on-disk NativeList into the same panel to cover MessageDisplay interlocks.
        let go_path = format!("{}/GraphicalObject", first_base.dir);
        let mut po = PanelObjects::parse(&crate::swx::stream(&mut cfb, &go_path).unwrap()).unwrap();
        let nl = crate::widgets::nativelist::NativeList {
            version: 3,
            save_flags: 0,
            part: crate::widgets::nativelist::ListNativePart { style_name: "DD00001".into(), ..Default::default() },
            image_library: None,
            color_library: None,
            text_library: None,
            list_kind: 0,
            image_resource_id: String::new(),
            disk_image_ids: Vec::new(),
            disk_image_extra: 0,
            color_resource_id: String::new(),
            text_resource_id: String::new(),
            variable: crate::widgets::expr::Expr::int_value(&var_name),
            num_states: 2,
            direction: 0,
            h_align: 1,
            v_align: 1,
            input_mode: 0,
            input_data: None,
            hold_delay: None,
            visibility: None,
            invisible_when_invalid: 0,
            blink: None,
            interlock: None,
            touch_sound: 0,
            security_group: String::new(),
        };
        let mut nl_node = Node::new_leaf(
            guid_bytes(crate::widgets::nativelist::GUID_NATIVE_LIST).unwrap(),
            "MsgInterlock",
            [10, 310, 120, 30],
            &EMPTY_EXTENSION,
            &nl.write(),
        )
        .unwrap();
        resolve_node_links(&mut nl_node, &db).unwrap();
        po.objects.push(([0xBB; 16], nl_node));
        crate::swx::write_stream(&mut cfb, &go_path, &po.stream()).unwrap();

        let (lang_path, _) = crate::langdb::load(&mut cfb, 0).unwrap();
        let lang_before = crate::swx::stream(&mut cfb, &lang_path).unwrap();

        // 1. Set composite interlock `{var} == 3` via SetProperties on Switch, DataDisplay, NativeList,
        //    and update AlarmSummary properties.
        let cond3 = format!("{var_name} == 3");
        let ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "set_properties", "object": "SwInterlock", "properties": {"interlock": cond3}},
            {"op": "set_properties", "object": "DispInterlock", "properties": {"interlock": cond3}},
            {"op": "set_properties", "object": "MsgInterlock", "properties": {"interlock": cond3}},
            {"op": "set_properties", "object": "AlmSumTest", "properties": {
                "alarm_group": group_name,
                "double_line": "true",
                "show_buttons": "false"
            }}
        ]))
        .unwrap();
        let res = edit_panel_offline(&mut cfb, 0, Some("base"), &first_base.name, &ops, false).unwrap();
        assert!(res.applied);
        assert_eq!(res.changes.len(), 4);

        // LangManagerData must NOT be rewritten when no texts changed.
        assert_eq!(crate::swx::stream(&mut cfb, &lang_path).unwrap(), lang_before);

        // Verify read_panel_objects surfaces interlock=... and alarm_group=...
        let read = screens::read_panel_objects(&mut cfb, 0, Some("base"), &first_base.name).unwrap();
        let expected_tag = format!("interlock={var_name} == 3");
        for name in ["SwInterlock", "DispInterlock", "MsgInterlock"] {
            let o = read.objects.iter().find(|o| o.name == name).unwrap();
            assert!(o.strings.contains(&expected_tag), "{name} missing {expected_tag}: {:?}", o.strings);
        }
        let alm = read.objects.iter().find(|o| o.name == "AlmSumTest").unwrap();
        assert!(alm.strings.contains(&format!("alarm_group={group_name}")), "{:?}", alm.strings);

        // StatusFlags must include the interlock variable OID.
        let sf_raw = crate::swx::stream(&mut cfb, &format!("{}/StatusFlags", first_base.dir)).unwrap();
        let sf = StatusFlags::parse(&sf_raw).unwrap();
        assert!(sf.deps.contains(&format!("(1){}", var.id)), "StatusFlags missing (1){}: {:?}", var.id, sf.deps);

        // 2. Replace full UI expression, partial expression, and overlapping expression (`== 7` -> `== 70`).
        let cond5 = format!("{var_name} == 5");
        let rep_ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "replace", "old": cond3, "new": cond5},
            {"op": "replace", "old": "== 5", "new": "== 7"},
            {"op": "replace", "old": "== 7", "new": "== 70"}
        ]))
        .unwrap();
        let rep_res = edit_panel_offline(&mut cfb, 0, Some("base"), &first_base.name, &rep_ops, false).unwrap();
        assert!(rep_res.applied);
        assert_eq!(crate::swx::stream(&mut cfb, &lang_path).unwrap(), lang_before);

        let expected70 = format!("interlock={var_name} == 70");
        for name in ["SwInterlock", "DispInterlock", "MsgInterlock"] {
            let o = rep_res.objects.iter().find(|o| o.name == name).unwrap();
            assert!(o.strings.contains(&expected70), "{name} expected {expected70}, got {:?}", o.strings);
        }

        // Verify binary Switch compiled expression matches `==70` (not stale `==3` and not double-replaced `==700`).
        let after_po = PanelObjects::parse(&crate::swx::stream(&mut cfb, &go_path).unwrap()).unwrap();
        let sw_node = after_po.objects.iter().find(|(_, n)| n.name() == "SwInterlock").unwrap();
        let sw = crate::widgets::switch::Switch::parse(sw_node.1.class_data()).unwrap();
        let il = sw.interlock.as_ref().unwrap();
        assert!(il.raw.ends_with("== 70"), "raw={}", il.raw);
        assert!(il.compiled.ends_with("==70"), "compiled={}", il.compiled);

        // 3. Clear interlock on Switch via SetProperties.
        let clear_ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "set_properties", "object": "SwInterlock", "properties": {"interlock": ""}}
        ]))
        .unwrap();
        let cleared = edit_panel_offline(&mut cfb, 0, Some("base"), &first_base.name, &clear_ops, false).unwrap();
        let sw_obj = cleared.objects.iter().find(|o| o.name == "SwInterlock").unwrap();
        assert!(sw_obj.strings.iter().all(|s| !s.starts_with("interlock=")), "{:?}", sw_obj.strings);

        // 4. Reject unknown alarm group on AlarmSummary.
        let bad_alm: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "set_properties", "object": "AlmSumTest", "properties": {"alarm_group": "NoSuchAlarmGroup"}}
        ]))
        .unwrap();
        assert!(edit_panel_offline(&mut cfb, 0, Some("base"), &first_base.name, &bad_alm, false).is_err());

        // 5. Usage scan must report 0 broken links.
        let streams = crate::swx::all_streams(&mut cfb);
        let target_streams: Vec<_> = streams
            .into_iter()
            .filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/"))
            .collect();
        let u = crate::usage::scan(&db, &target_streams);
        assert!(u.broken.is_empty(), "broken links: {:?}", u.broken);
    }

    #[test]
    fn offline_edit_smart_object_alarm_banner_on_master_panel() {
        let p = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\McpAlarmas.vdz"));
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let db = load_tagdb(&mut cfb, 0).unwrap();
        let all = screens::list_screens(&mut cfb, 0, false);
        let master = all
            .iter()
            .find(|s| s.group == screens::MASTER)
            .or_else(|| all.iter().find(|s| s.group == screens::BASE))
            .unwrap()
            .clone();
        let comp_dir = comp_dir_of(&master.dir);
        let groups = smartobj::alarm_group_name_ids_with_cfb(&mut cfb, &comp_dir, &db);
        assert!(!groups.is_empty(), "McpAlarmas.vdz must have at least one alarm group");
        let (g0_id, g0_name) = groups[0].clone();

        // Build an on-disk SmartObject (so_flags = 0) with a PropValue::AlarmGroup referencing g0_id.
        let child = Node::new_leaf(
            guid_bytes("{CFD4B0CC-678F-4F78-980C-24C14CBE68E1}").unwrap(),
            "BannerLabel",
            [0, 0, 200, 24],
            &EMPTY_EXTENSION,
            &crate::widgets::shapes::Text::default_text("Banner").write(),
        )
        .unwrap();
        let mut banner = crate::objects::Clip::parse(&crate::objects::tests_support::sample(), Vec::new())
            .unwrap()
            .objects
            .remove(0);
        banner.rename("AlarmBanner01").unwrap();
        if let Node::Group { children, .. } = &mut banner {
            children.clear();
            children.push(([0x11; 16], child));
        }
        let so_anim = crate::widgets::anim::Animation::SmartObject(crate::widgets::anim::SmartObjectAnim {
            extent: Extent::DEFAULT,
            enabled: true,
            item_id: "ALARMBANNER01".into(),
        });
        banner.set_extension(&crate::widgets::anim::write_ext(&[so_anim]).unwrap()).unwrap();
        let mut tail = smartobj::tests::sample(9);
        tail.so_flags = 0;
        tail.item = None;
        tail.flags2 = Some(0);
        tail.props = vec![smartobj::Prop {
            id: "AlarmGroup".into(),
            ptype: 0x15,
            category: 9,
            flags: 0,
            value: smartobj::PropValue::AlarmGroup { id: g0_id, name: None },
        }];
        smartobj::write(&mut banner, &tail).unwrap();

        let go_path = format!("{}/GraphicalObject", master.dir);
        let mut po = match crate::swx::stream(&mut cfb, &go_path) {
            Some(raw) if !raw.is_empty() => PanelObjects::parse(&raw).unwrap(),
            _ => PanelObjects { version: 2, objects: Vec::new(), footer: vec![0, 0, 0, 0, 0] },
        };
        po.objects.push(([0xCC; 16], banner));
        crate::swx::write_stream(&mut cfb, &go_path, &po.stream()).unwrap();

        let grp_arg = if master.group == screens::MASTER { "master" } else { "base" };

        // 1. read_panel_objects must resolve the on-disk numeric ID to the human-readable alarm group name.
        let read = screens::read_panel_objects(&mut cfb, 0, Some(grp_arg), &master.name).unwrap();
        let obj = read.objects.iter().find(|o| o.name == "AlarmBanner01").unwrap();
        assert_eq!(obj.kind, "SmartObject");
        let prop = obj.properties.iter().find(|pr| pr.name == "AlarmGroup").unwrap();
        assert_eq!(prop.kind, "alarm_group");
        assert_eq!(prop.value, g0_name, "must resolve name_id {g0_id} to '{g0_name}', not raw ID");

        // 2. Edit via SetProperties (by name) and verify roundtrip + unknown group rejection.
        let ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "set_properties", "object": "AlarmBanner01", "properties": {"AlarmGroup": g0_name}}
        ]))
        .unwrap();
        let res = edit_panel_offline(&mut cfb, 0, Some(grp_arg), &master.name, &ops, false).unwrap();
        let res_obj = res.objects.iter().find(|o| o.name == "AlarmBanner01").unwrap();
        assert_eq!(res_obj.properties.iter().find(|pr| pr.name == "AlarmGroup").unwrap().value, g0_name);

        let bad_ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "set_properties", "object": "AlarmBanner01", "properties": {"AlarmGroup": "Alarmas_NoExiste"}}
        ]))
        .unwrap();
        assert!(edit_panel_offline(&mut cfb, 0, Some(grp_arg), &master.name, &bad_ops, false).is_err());
    }

    #[test]
    fn offline_edit_real_sample_site_alarm_banners_summaries_and_unifilar_interlocks() {
        let p = Path::new(r"tests/fixtures/SAMPLE_LAB3_B.vdz");
        if !p.is_file() {
            return;
        }
        // Strictly in-memory: open_vdz reads into Cursor<Vec<u8>> and never touches the file on disk.
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let db = load_tagdb(&mut cfb, 0).unwrap();

        // 1. Master panel AlarmBanner01: read resolves "Alarmas_LAB3", SetProperties -> "Alarmas_LAB1", Replace -> "Alarmas_LAB3".
        let before_master = screens::read_panel_objects(&mut cfb, 0, Some("master"), "Modelo_Gral_LAB3").unwrap();
        let banner_before = before_master.objects.iter().find(|o| o.name == "AlarmBanner01").unwrap();
        let ag_prop = banner_before.properties.iter().find(|p| p.kind == "alarm_group").unwrap();
        assert_eq!(ag_prop.value, "Alarmas_LAB3", "master AlarmBanner01 should resolve to Alarmas_LAB3");
        let prop_id = ag_prop.name.clone();

        let set_ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "set_properties", "object": "AlarmBanner01", "properties": {prop_id.clone(): "Alarmas_LAB1"}}
        ]))
        .unwrap();
        let res_set = edit_panel_offline(&mut cfb, 0, Some("master"), "Modelo_Gral_LAB3", &set_ops, false).unwrap();
        assert_eq!(
            res_set.objects.iter().find(|o| o.name == "AlarmBanner01").unwrap().properties.iter().find(|p| p.name == prop_id).unwrap().value,
            "Alarmas_LAB1"
        );
        let reread = screens::read_panel_objects(&mut cfb, 0, Some("master"), "Modelo_Gral_LAB3").unwrap();
        assert_eq!(
            reread.objects.iter().find(|o| o.name == "AlarmBanner01").unwrap().properties.iter().find(|p| p.name == prop_id).unwrap().value,
            "Alarmas_LAB1"
        );

        let rep_banner: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "replace", "old": "Alarmas_LAB1", "new": "Alarmas_LAB3"}
        ]))
        .unwrap();
        let res_rep = edit_panel_offline(&mut cfb, 0, Some("master"), "Modelo_Gral_LAB3", &rep_banner, false).unwrap();
        assert_eq!(
            res_rep.objects.iter().find(|o| o.name == "AlarmBanner01").unwrap().properties.iter().find(|p| p.name == prop_id).unwrap().value,
            "Alarmas_LAB3"
        );

        // 2. Unifilar_LAB3: inspect & edit interlocks on all 4 real switches + real VisualizadorDeMensaje01.
        let unifilar_before = screens::read_panel_objects(&mut cfb, 0, Some("base"), "Unifilar_LAB3").unwrap();
        let interlocked_before: Vec<String> = unifilar_before
            .objects
            .iter()
            .filter(|o| o.strings.iter().any(|s| s == "interlock=HMI_Local_SET == 3"))
            .map(|o| o.name.clone())
            .collect();
        assert_eq!(interlocked_before.len(), 4, "expected 4 interlocked switches in Unifilar_LAB3: {interlocked_before:?}");

        let rep_il: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "replace", "old": "HMI_Local_SET == 3", "new": "HMI_Local_SET == 5"}
        ]))
        .unwrap();
        let res_il = edit_panel_offline(&mut cfb, 0, Some("base"), "Unifilar_LAB3", &rep_il, false).unwrap();
        for name in &interlocked_before {
            let obj = res_il.objects.iter().find(|o| &o.name == name).unwrap();
            assert!(obj.strings.iter().any(|s| s == "interlock=HMI_Local_SET == 5"), "{name}: {:?}", obj.strings);
        }

        // Verify compiled binary field on Interruptor01 matches Vijeo 6.3 exact format (`==5`).
        let go_path = format!("{}/GraphicalObject", res_il.screen.dir);
        let po_after = PanelObjects::parse(&crate::swx::stream(&mut cfb, &go_path).unwrap()).unwrap();
        let sw1_bin = crate::widgets::switch::Switch::parse(
            po_after.objects.iter().find(|(_, n)| n.name() == "Interruptor01").unwrap().1.class_data(),
        )
        .unwrap();
        let il_bin = sw1_bin.interlock.as_ref().unwrap();
        assert_eq!(il_bin.compiled, "(TagDB.HMI_Local_SET.getIntValue(0)) ==5");
        assert!(il_bin.raw.ends_with("HMI_Local_SET} == 5"), "raw={}", il_bin.raw);

        // Also test SetProperties on both Interruptor01 (Switch) and VisualizadorDeMensaje01 (NativeList).
        let set_il: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "set_properties", "object": "Interruptor01", "properties": {"interlock": "HMI_Local_SET == 4"}},
            {"op": "set_properties", "object": "VisualizadorDeMensaje01", "properties": {"interlock": "HMI_Local_SET == 5"}}
        ]))
        .unwrap();
        let res_il2 = edit_panel_offline(&mut cfb, 0, Some("base"), "Unifilar_LAB3", &set_il, false).unwrap();
        assert!(
            res_il2.objects.iter().find(|o| o.name == "Interruptor01").unwrap().strings.iter().any(|s| s == "interlock=HMI_Local_SET == 4")
        );
        assert!(
            res_il2.objects.iter().find(|o| o.name == "VisualizadorDeMensaje01").unwrap().strings.iter().any(|s| s == "interlock=HMI_Local_SET == 5")
        );

        // 3. Real AlarmSummary with custom buttons: edit alarm_group via SetProperties.
        let all = screens::list_screens(&mut cfb, 0, false);
        let (alarm_screen, alm_name) = all
            .iter()
            .filter(|s| s.group == screens::BASE && s.name.contains("Alarma") && s.name.contains("LAB3"))
            .find_map(|s| {
                let r = screens::read_panel_objects(&mut cfb, 0, Some("base"), &s.path()).ok()?;
                let o = r
                    .objects
                    .iter()
                    .find(|o| o.kind == "AlarmSummary" && o.strings.iter().any(|st| st == "alarm_group=Alarmas_LAB3"))?;
                Some((s.clone(), o.name.clone()))
            })
            .expect("expected an AlarmSummary bound to Alarmas_LAB3");
        let alm_ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "set_properties", "object": alm_name, "properties": {"alarm_group": "Alarmas_LAB1"}}
        ]))
        .unwrap();
        let alm_after = edit_panel_offline(&mut cfb, 0, Some("base"), &alarm_screen.path(), &alm_ops, false).unwrap();
        assert!(
            alm_after.objects.iter().find(|o| o.name == alm_name).unwrap().strings.iter().any(|s| s == "alarm_group=Alarmas_LAB1")
        );

        // Sanity check: usage::scan runs cleanly on edited panels (no newly introduced broken links on Unifilar_LAB3).
        let streams = crate::swx::all_streams(&mut cfb);
        let target_streams: Vec<_> = streams
            .into_iter()
            .filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/"))
            .collect();
        let u = crate::usage::scan(&db, &target_streams);
        assert!(
            u.broken.iter().all(|b| !b.location.contains("Unifilar_LAB3") && !b.location.contains("Modelo_Gral_LAB3")),
            "broken links in edited panels: {:?}",
            u.broken
        );
    }

    #[test]
    fn offline_rebind_real_sample_site_lab5_visualizadores_and_widgets() {
        let p = Path::new(r"tests/fixtures/SAMPLE_LAB5_B.vdz");
        if !p.is_file() {
            return;
        }
        // Strictly in-memory: open_vdz reads into Cursor<Vec<u8>> and never touches the file on disk.
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let db = load_tagdb(&mut cfb, 0).unwrap();

        let targets = [
            ("Consolas/DEV1_LAB5", "LAB5_DEV1_Local_Rem", "LAB5_DEV1_Local_Rem"),
            // Lowercase input verifies TagDb canonical casing before compiling `compiled`/`lists` (also uncompiled originally!).
            ("Consolas/DEV2_LAB5", "lab5_dev2_local_rem", "LAB5_DEV2_Local_Rem"),
            ("Consolas/DEV3_LAB5", "LAB5_DEV3_Local_Rem", "LAB5_DEV3_Local_Rem"),
            ("Consolas/DEV4_LAB5", "LAB5_DEV4_Local_Rem", "LAB5_DEV4_Local_Rem"),
        ];

        let all_screens = screens::list_screens(&mut cfb, 0, false);

        // 1. Verify dry_run does not mutate GraphicalObject or StatusFlags.
        let c2_screen = screens::find_screen(&all_screens, Some("popup"), "Consolas/DEV2_LAB5").unwrap().clone();
        let c2_go_before = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", c2_screen.dir)).unwrap();
        let c2_sf_before = crate::swx::stream(&mut cfb, &format!("{}/StatusFlags", c2_screen.dir)).unwrap();
        let dry_ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "set_properties", "object": "VisualizadorDeMensaje01", "properties": {"variable": "lab5_dev2_local_rem"}}
        ]))
        .unwrap();
        let dry_res = edit_panel_offline(&mut cfb, 0, Some("popup"), "Consolas/DEV2_LAB5", &dry_ops, true).unwrap();
        assert!(!dry_res.applied);
        assert_eq!(crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", c2_screen.dir)).unwrap(), c2_go_before);
        assert_eq!(crate::swx::stream(&mut cfb, &format!("{}/StatusFlags", c2_screen.dir)).unwrap(), c2_sf_before);

        // 2. Nonexistent variable is rejected without mutating the panel.
        let bad_var: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
            {"op": "set_properties", "object": "VisualizadorDeMensaje01", "properties": {"variable": "LAB5_DOES_NOT_EXIST"}}
        ]))
        .unwrap();
        assert!(edit_panel_offline(&mut cfb, 0, Some("popup"), "Consolas/DEV2_LAB5", &bad_var, false).is_err());
        assert_eq!(crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", c2_screen.dir)).unwrap(), c2_go_before);

        // 3. Rebind VisualizadorDeMensaje01 on all 4 LAB5 consolas directly (preserving rect, text/color lists, flags).
        for (panel_path, input_var, expected_var) in targets {
            // Even uncompiled NativeList (`DEV2_LAB5`, `DEV4_LAB5`) must expose its bound variable in `read_panel_objects`.
            let before_objs = screens::read_panel_objects(&mut cfb, 0, Some("popup"), panel_path).unwrap();
            let vis_before = before_objs.objects.iter().find(|o| o.name == "VisualizadorDeMensaje01").unwrap();
            assert!(
                !vis_before.variables.is_empty(),
                "{panel_path}: read_panel_objects should expose uncompiled NativeList variable: {:?}",
                vis_before.variables
            );

            let scr = screens::find_screen(&all_screens, Some("popup"), panel_path).unwrap().clone();
            let go_before = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", scr.dir)).unwrap();
            let po_before = PanelObjects::parse(&go_before).unwrap();
            let (_, node_before) = po_before.objects.iter().find(|(_, n)| n.name() == "VisualizadorDeMensaje01").unwrap();
            let rect_before = node_before.rect();
            let nl_before = crate::widgets::nativelist::NativeList::parse(node_before.class_data()).unwrap();
            assert_eq!(nl_before.text_resource_id, "TextoLocRemCompleto");
            assert_eq!(nl_before.color_resource_id, "LocalRem");
            // Even uncompiled NativeList (`DEV2_LAB5`, `DEV4_LAB5`) must report its variable via `variable_name()`.
            assert!(
                nl_before.variable_name().is_some(),
                "{panel_path}: uncompiled NativeList should expose variable_name()"
            );

            let sf_before = StatusFlags::parse(&crate::swx::stream(&mut cfb, &format!("{}/StatusFlags", scr.dir)).unwrap()).unwrap();
            let ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
                {"op": "set_properties", "object": "VisualizadorDeMensaje01", "properties": {"variable": input_var}}
            ]))
            .unwrap();
            let res = edit_panel_offline(&mut cfb, 0, Some("popup"), panel_path, &ops, false).unwrap();
            assert!(res.applied);

            let go_after = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", scr.dir)).unwrap();
            let po_after = PanelObjects::parse(&go_after).unwrap();
            let (_, node_after) = po_after.objects.iter().find(|(_, n)| n.name() == "VisualizadorDeMensaje01").unwrap();
            assert_eq!(node_after.rect(), rect_before, "{panel_path}: rect changed");

            let nl_after = crate::widgets::nativelist::NativeList::parse(node_after.class_data()).unwrap();
            assert_eq!(nl_after.write(), node_after.class_data(), "{panel_path}: NativeList roundtrip");
            assert_eq!(nl_after.text_resource_id, "TextoLocRemCompleto");
            assert_eq!(nl_after.color_resource_id, "LocalRem");
            assert_eq!(nl_after.part, nl_before.part);
            assert_eq!(nl_after.variable.kind, 0);
            assert_eq!(nl_after.variable.l28, 4);
            assert_eq!(nl_after.variable.flags, 0x66);
            assert_eq!(nl_after.variable.compiled, format!("(TagDB.{expected_var}.getIntValue(0))"));
            assert_eq!(nl_after.variable_name().as_deref(), Some(expected_var));

            let (expected_oid, _, _) = resolve_var_link(&db, expected_var).unwrap();
            assert!(
                nl_after.variable.raw.contains(&format!("{{T,2:1.{expected_oid},{expected_var}}}")),
                "{panel_path}: raw={}",
                nl_after.variable.raw
            );

            let sf_after = StatusFlags::parse(&crate::swx::stream(&mut cfb, &format!("{}/StatusFlags", scr.dir)).unwrap()).unwrap();
            assert!(
                sf_after.deps.iter().any(|d| d == &format!("(1){expected_oid}")),
                "{panel_path}: StatusFlags missing (1){expected_oid}: {:?}",
                sf_after.deps
            );
            assert_eq!(sf_after.tail, sf_before.tail, "{panel_path}: StatusFlags tail mutated");
            let tail_strings = crate::objects::strings_in(&sf_after.tail, 0);
            assert!(
                tail_strings.iter().any(|t| t == "RL:TextoLocRemCompleto"),
                "{panel_path}: StatusFlags tail missing RL:TextoLocRemCompleto: {tail_strings:?}"
            );
            assert!(
                tail_strings.iter().any(|t| t == "RL:LocalRem"),
                "{panel_path}: StatusFlags tail missing RL:LocalRem: {tail_strings:?}"
            );
        }

        // 4. Preflight rejects type mismatch (binding a REAL or STRING variable to an INT NativeList).
        if let Some(real_var) = db.vars.iter().find(|v| {
            let code = v.props.iter().find(|p| p.id == crate::tagdb::prop::TYPE).and_then(crate::tagdb::Prop::int);
            let ty = db.data_type_name(code);
            ty == "REAL" || ty == "STRING"
        }) {
            let mismatch_ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
                {"op": "set_properties", "object": "VisualizadorDeMensaje01", "properties": {"variable": real_var.name}}
            ]))
            .unwrap();
            let err = edit_panel_offline(&mut cfb, 0, Some("popup"), "Consolas/DEV1_LAB5", &mismatch_ops, false)
                .expect_err("preflight must reject REAL/STRING on INT NativeList");
            assert!(err.contains("4340"), "expected Error 4340, got: {err}");
        }

        // 5. Rebind a real uncompiled Lamp and a real DataDisplay in SAMPLE_LAB5.
        let mut tested_lamp = false;
        let mut tested_dd = false;
        for scr in &all_screens {
            if tested_lamp && tested_dd {
                break;
            }
            let Some(go) = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", scr.dir)) else { continue };
            let Ok(po) = PanelObjects::parse(&go) else { continue };
            let grp_arg = match scr.group {
                screens::BASE => "base",
                screens::POPUP => "popup",
                _ => "master",
            };
            if !tested_lamp {
                if let Some((_, lamp_node)) = po.objects.iter().find(|(_, n)| {
                    n.kind() == "Lamp"
                        && crate::widgets::lamp::Lamp::parse(n.class_data())
                            .map(|l| matches!(&l.source, crate::widgets::lamp::LampSource::Bits(b) if b.len() == 1 && b[0].kind == 0xFFFF))
                            .unwrap_or(false)
                }) {
                    let lname = lamp_node.name();
                    let ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
                        {"op": "set_properties", "object": lname, "properties": {"variable": "LAB5_DEV1_Local_Rem"}}
                    ]))
                    .unwrap();
                    let res = edit_panel_offline(&mut cfb, 0, Some(grp_arg), &scr.path(), &ops, false).unwrap();
                    assert!(res.applied);
                    let po2 = PanelObjects::parse(&crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", scr.dir)).unwrap()).unwrap();
                    let (_, ln2) = po2.objects.iter().find(|(_, n)| n.name() == lname).unwrap();
                    let parsed = crate::widgets::lamp::Lamp::parse(ln2.class_data()).unwrap();
                    assert_eq!(parsed.to_bytes(), ln2.class_data());
                    let crate::widgets::lamp::LampSource::Bits(bits) = &parsed.source else { panic!() };
                    assert_eq!(bits[0].kind, 0);
                    assert_eq!(bits[0].compiled, "(TagDB.LAB5_DEV1_Local_Rem.getIntValue(0) != 0)");
                    tested_lamp = true;
                }
            }
            if !tested_dd {
                if let Some((_, dd_node)) = po.objects.iter().find(|(_, n)| {
                    n.kind() == "DataDisplay"
                        && crate::widgets::display::DataDisplay::parse(n.class_data())
                            .map(|d| {
                                d.kind == crate::widgets::display::kind::NUMERIC
                                    && d.numeric.as_ref().is_some_and(|nm| nm.data_type == crate::widgets::display::fmt::INTEGER)
                            })
                            .unwrap_or(false)
                }) {
                    let dname = dd_node.name();
                    let ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
                        {"op": "set_properties", "object": dname, "properties": {"variable": "LAB5_DEV1_Local_Rem"}}
                    ]))
                    .unwrap();
                    let res = edit_panel_offline(&mut cfb, 0, Some(grp_arg), &scr.path(), &ops, false).unwrap();
                    assert!(res.applied);
                    let po2 = PanelObjects::parse(&crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", scr.dir)).unwrap()).unwrap();
                    let (_, dn2) = po2.objects.iter().find(|(_, n)| n.name() == dname).unwrap();
                    let parsed = crate::widgets::display::DataDisplay::parse(dn2.class_data()).unwrap();
                    assert_eq!(parsed.to_bytes(), dn2.class_data());
                    assert_eq!(parsed.variable.as_ref().unwrap().compiled, "(TagDB.LAB5_DEV1_Local_Rem.getIntValue(0))");
                    tested_dd = true;
                }
            }
        }
        assert!(tested_lamp, "expected at least one uncompiled 2-state Lamp in SAMPLE_LAB5");

        // 6. Verify usage::scan reports 0 broken links and 0 stale LAB3_*_Local_Rem refs on the 4 LAB5 consolas.
        let streams = crate::swx::all_streams(&mut cfb);
        let target_streams: Vec<_> = streams
            .into_iter()
            .filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/"))
            .collect();
        let u = crate::usage::scan(&db, &target_streams);
        for consola in ["DEV1_LAB5", "DEV2_LAB5", "DEV3_LAB5", "DEV4_LAB5"] {
            assert!(
                u.broken.iter().all(|b| !b.location.contains(consola)),
                "broken link on {consola}: {:?}",
                u.broken
            );
            for (var_name, locs) in &u.references {
                if var_name.starts_with("LAB3_") && var_name.ends_with("_Local_Rem") {
                    assert!(
                        locs.iter().all(|loc| !loc.contains(consola)),
                        "stale reference to {var_name} still present on {consola}: {locs:?}"
                    );
                }
            }
        }
    }
}
