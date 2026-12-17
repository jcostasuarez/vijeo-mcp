//! Offline insertion of new (`create`) or copied (`from_panel`) objects directly into `.SwxCF`.

use std::collections::BTreeMap;
use std::path::Path;

use vijeo_core::{NewObject, PanelInsertItem};

use crate::objects::PanelObjects;
use crate::screens;
use crate::widgets::build::{self, RefKind};

use super::clip::{animate_insert, create_insert, free_name, insert_variables};
use super::disk::{clone_node_lang_strings, convert_new_node_to_disk, replace_offline};
use super::links::{resolve_node_links, resolve_var_link};
use super::status::{
    ObjectIds, collect_panel_var_ids, compile_offline_scripts, load_tagdb, panel_node,
    panel_resolve, panel_walk, resolve_offline_ref, StatusFlags,
};
use super::{Cfb, OfflinePanelInsertResult};

/// Inserts new objects (`create`) or objects copied from another panel in the same target (`from_panel` + `object`)
/// directly into `.SwxCF` (base, popup, or master panels), without opening Vijeo or using the clipboard.
///
/// Resolves real OIDs from `TagDb`, allocates `string_id`s in `LangTable`, assigns per-panel unique `ObjectID`s,
/// updates `StatusFlags`, and verifies exact `PanelObjects::parse` roundtrip before writing.
///
/// Documented limitation: `toolchest` parts (SmartObjects requiring registration in `SOManagerData`,
/// images in `BitmapManager`, or classes without a verified on-disk serializer) are rejected with a clear message
/// directing the user to online `panel_insert`.
#[allow(dead_code)]
pub fn insert_panel_offline(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    items: &[PanelInsertItem],
    frame_dir: Option<&Path>,
    dry_run: bool,
) -> Result<OfflinePanelInsertResult, String> {
    if items.is_empty() {
        return Err("nothing to insert".into());
    }
    let all_screens = screens::list_screens(cfb, target_index, false);
    let mut screen = screens::find_screen(&all_screens, group, panel)?.clone();
    let go_path = format!("{}/GraphicalObject", screen.dir);
    let sf_path = format!("{}/StatusFlags", screen.dir);

    let mut po = match crate::swx::stream(cfb, &go_path) {
        Some(raw) if !raw.is_empty() => PanelObjects::parse(&raw)?,
        _ => PanelObjects { version: 2, objects: Vec::new(), footer: vec![0, 0, 0, 0, 0] },
    };
    let (lang_path, lang_res) = crate::langdb::load(cfb, target_index).ok_or("target is missing LangManager/LangManagerData")?;
    let mut lang = lang_res?;
    let db = load_tagdb(cfb, target_index)?;
    let alarm_groups = crate::widgets::smartobj::alarm_group_name_ids_with_cfb(
        cfb, &super::status::comp_dir_of(&screen.dir), &db,
    );
    let target_model = crate::swx::read_targets(cfb, None)
        .get(target_index)
        .and_then(|t| t.model.clone());
    let caps = crate::validator::rules::hmi::capabilities_for_model(target_model.as_deref());

    // Validate sources and variables, and compile scripts before mutating.
    let mut script_sources = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let field = format!("items[{i}]");
        if item.toolchest.is_some() {
            return Err(format!(
                "{field}: inserting Toolchest parts in offline mode is not yet supported (requires registering SOManagerData/BitmapManager); use online `panel_insert`"
            ));
        }
        match (&item.create, &item.from_panel, &item.object) {
            (Some(o), None, None) => {
                if !item.properties.is_empty() {
                    return Err(format!("{field}: `properties` only applies to smart objects"));
                }
                if let NewObject::Switch { on_touch, on_release, while_pressed, .. } = o {
                    for l in [on_touch, on_release, while_pressed] {
                        script_sources.extend(build::scripts(l));
                    }
                }
            }
            (None, Some(_), Some(_)) => {
                if item.width.is_some() || item.height.is_some() {
                    return Err(format!("{field}: `width` and `height` only apply with `create`"));
                }
                if !item.properties.is_empty() {
                    return Err(format!("{field}: `properties` cannot be used with `from_panel` (use `edit` with `set_properties`)"));
                }
            }
            _ => return Err(format!("{field}: specify `create`, or both `from_panel` and `object`")),
        }
        for v in insert_variables(item) {
            resolve_var_link(&db, &v)?;
        }
    }

    let compiled = compile_offline_scripts(&db, &all_screens, &script_sources, frame_dir)?;
    let lookup = |k: RefKind, q: &str| resolve_offline_ref(&all_screens, &compiled, k, q);

    // Cache source panels for `from_panel`.
    let mut src_panels: BTreeMap<String, PanelObjects> = BTreeMap::new();
    for (i, item) in items.iter().enumerate() {
        if let Some(src_q) = item.from_panel.as_deref() {
            let src_scr = screens::find_screen(&all_screens, None, src_q).map_err(|e| format!("items[{i}].from_panel: {e}"))?;
            if !src_panels.contains_key(&src_scr.dir) {
                let raw = crate::swx::stream(cfb, &format!("{}/GraphicalObject", src_scr.dir))
                    .ok_or_else(|| format!("items[{i}].from_panel: panel '{}' has no objects", src_scr.path()))?;
                src_panels.insert(src_scr.dir.clone(), PanelObjects::parse(&raw)?);
            }
        }
    }

    let mut sf = match crate::swx::stream(cfb, &sf_path) {
        Some(raw) => StatusFlags::parse(&raw)?,
        None => StatusFlags::empty(),
    };

    let mut taken: Vec<String> = panel_walk(&po)
        .into_iter()
        .map(|(_, p)| p.rsplit('/').next().unwrap_or(&p).to_owned())
        .collect();
    let component = super::status::comp_dir_of(&screen.dir);
    let mut parts = super::native_parts::NativeParts::load(cfb, &component)?;
    let mut ids = ObjectIds::read(cfb, &screen.dir, &po)?;
    let mut changes = Vec::new();
    let mut notes = Vec::new();
    let mut used_lang = false;

    lang.begin_batch()?;
    let insert_res: Result<(), String> = (|| {
        for (i, item) in items.iter().enumerate() {
            let field = format!("items[{i}]");
            if item.create.is_some() {
                let mut clip = create_insert(item, &field, &lookup, &mut taken).map_err(|e| e.to_string())?;
                let mut node = clip.objects.remove(0);
                if matches!(node.kind().as_str(), "Text" | "Switch" | "Lamp" | "DataDisplay" | "BarGraph" | "Meter" | "AlarmSummary") {
                    used_lang = true;
                }
                convert_new_node_to_disk(&mut node, &db, &mut lang, &alarm_groups, &mut parts).map_err(|e| format!("{field}: {e}"))?;
                crate::validator::rules::hmi::preflight_widget_node(&screen.name, &node, &db, &caps)
                    .map_err(|e| format!("{field}: {e}"))?;
                ids.assign(&mut node)?;
                changes.push(format!("new {} '{}' at ({}, {})", node.kind(), node.name(), item.x, item.y));
                po.objects.push(([0u8; 16], node));
            } else if let (Some(src_q), Some(obj_q)) = (item.from_panel.as_deref(), item.object.as_deref()) {
                let src_scr = screens::find_screen(&all_screens, None, src_q).map_err(|e| format!("{field}.from_panel: {e}"))?;
                let src_po = &src_panels[&src_scr.dir];
                let at = panel_resolve(src_po, obj_q).map_err(|e| format!("{field}.object: {e}"))?;
                let mut node = panel_node(src_po, &at).clone();
                let r = node.rect();
                node.shift(item.x - r[0], item.y - r[1]).map_err(|e| format!("{field}: {e}"))?;
                let name = match item.name.as_deref().map(str::trim) {
                    Some(n) if !n.is_empty() => {
                        if taken.iter().any(|t| t.eq_ignore_ascii_case(n)) {
                            return Err(format!("{field}: an object named '{n}' already exists in the panel"));
                        }
                        taken.push(n.to_owned());
                        n.to_owned()
                    }
                    _ => {
                        let cur = node.name();
                        if taken.iter().any(|t| t.eq_ignore_ascii_case(&cur)) {
                            free_name(&cur, &mut taken)
                        } else {
                            taken.push(cur.clone());
                            cur
                        }
                    }
                };
                node.rename(&name).map_err(|e| format!("{field}: {e}"))?;
                parts.copy_node(None, &mut node)?;
                clone_node_lang_strings(&mut node, &mut lang).map_err(|e| format!("{field}: {e}"))?;
                used_lang = true;
                for rep in &item.replace {
                    let hits = replace_offline(&mut node, &mut lang, &db, &rep.old, &rep.new).map_err(|e| format!("{field}: {e}"))?;
                    if hits == 0 {
                        return Err(format!("{field}: '{}' does not appear in the object", rep.old));
                    }
                }
                let mut nodes = vec![node];
                animate_insert(&mut nodes, item, item.visibility.as_deref(), &field).map_err(|e| e.to_string())?;
                let mut node = nodes.remove(0);
                resolve_node_links(&mut node, &db).map_err(|e| format!("{field}: {e}"))?;
                crate::validator::rules::hmi::preflight_widget_node(&screen.name, &node, &db, &caps)
                    .map_err(|e| format!("{field}: {e}"))?;
                ids.assign(&mut node)?;
                changes.push(format!("'{obj_q}' from {} inserted as '{}' at ({}, {})", src_scr.path(), node.name(), item.x, item.y));
                po.objects.push(([0u8; 16], node));
            }
        }
        Ok(())
    })();

    if let Err(e) = insert_res {
        lang.abort_batch();
        return Err(e);
    }
    lang.commit_batch()?;

    if used_lang && items.iter().any(|i| i.create.is_some()) {
        notes.push("texts of objects created offline use the default language font in LangManagerData".into());
    }

    // Strict binary roundtrip verification before writing.
    let new_go = po.stream();
    PanelObjects::parse(&new_go).map_err(|e| format!("internal verification failed after inserting into GraphicalObject: {e}"))?;
    let var_ids = collect_panel_var_ids(&po);
    sf.update_var_deps(&var_ids);
    let new_sf = sf.encode();
    StatusFlags::parse(&new_sf).map_err(|e| format!("internal verification failed after updating StatusFlags: {e}"))?;

    let objects = screens::parse_panel_objects(&new_go, Some(&lang))?;
    screen.objects = objects.len();

    if !dry_run {
        parts.commit(cfb, &component)?;
        ids.commit(cfb)?;
        crate::swx::write_stream(cfb, &go_path, &new_go).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &sf_path, &new_sf).map_err(|e| e.to_string())?;
        if used_lang {
            crate::swx::write_stream(cfb, &lang_path, &lang.b).map_err(|e| e.to_string())?;
        }
    }

    Ok(OfflinePanelInsertResult {
        screen,
        applied: !dry_run,
        changes,
        objects,
        warnings: Vec::new(),
        notes,
    })
}

/// Offline insertion specification for a `NativeList` widget (`MessageDisplay` or `ImageDisplay`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OfflineNativeListInsert {
    pub spec: crate::widgets::nativelist::NativeListSpec,
    pub x: i32,
    pub y: i32,
    #[serde(default)]
    pub width: Option<i32>,
    #[serde(default)]
    pub height: Option<i32>,
    #[serde(default)]
    pub name: Option<String>,
}

/// Inserts one or more `NativeList` widgets (`MessageDisplay` or `ImageDisplay`) directly into a
/// panel's `GraphicalObject` stream in `.SwxCF`, resolving TagDatabase OIDs, running HMI preflight
/// checks, updating `StatusFlags`, and verifying exact binary round-trip before writing.
#[allow(dead_code)]
pub fn insert_native_lists_offline(
    cfb: &mut Cfb,
    target_index: usize,
    group: Option<&str>,
    panel: &str,
    items: &[OfflineNativeListInsert],
    dry_run: bool,
) -> Result<OfflinePanelInsertResult, String> {
    if items.is_empty() {
        return Err("nothing to insert".into());
    }
    let all_screens = screens::list_screens(cfb, target_index, false);
    let mut screen = screens::find_screen(&all_screens, group, panel)?.clone();
    let go_path = format!("{}/GraphicalObject", screen.dir);
    let sf_path = format!("{}/StatusFlags", screen.dir);

    let mut po = match crate::swx::stream(cfb, &go_path) {
        Some(raw) if !raw.is_empty() => PanelObjects::parse(&raw)?,
        _ => PanelObjects { version: 2, objects: Vec::new(), footer: vec![0, 0, 0, 0, 0] },
    };
    let lang = crate::langdb::load(cfb, target_index).and_then(|(_, r)| r.ok());
    let db = load_tagdb(cfb, target_index)?;
    let target_model = crate::swx::read_targets(cfb, None)
        .get(target_index)
        .and_then(|t| t.model.clone());
    let caps = crate::validator::rules::hmi::capabilities_for_model(target_model.as_deref());

    // Validate all referenced variables before mutating.
    for (i, item) in items.iter().enumerate() {
        let vars = build::native_list_variables(&item.spec).map_err(|e| format!("items[{i}]: {e}"))?;
        for v in vars {
            resolve_var_link(&db, &v).map_err(|e| format!("items[{i}]: {e}"))?;
        }
    }

    let mut sf = match crate::swx::stream(cfb, &sf_path) {
        Some(raw) => StatusFlags::parse(&raw)?,
        None => StatusFlags::empty(),
    };

    let mut taken: Vec<String> = panel_walk(&po)
        .into_iter()
        .map(|(_, p)| p.rsplit('/').next().unwrap_or(&p).to_owned())
        .collect();
    let component = super::status::comp_dir_of(&screen.dir);
    let mut parts = super::native_parts::NativeParts::load(cfb, &component)?;
    let mut ids = ObjectIds::read(cfb, &screen.dir, &po)?;
    let mut changes = Vec::new();
    let mut notes = Vec::new();

    for (i, item) in items.iter().enumerate() {
        let field = format!("items[{i}]");
        let base = match item.spec.kind {
            crate::widgets::nativelist::NativeListKind::MessageDisplay => "MessageDisplay",
            crate::widgets::nativelist::NativeListKind::ImageDisplay => "ImageDisplay",
        };
        let name = match item.name.as_deref().map(str::trim) {
            Some(n) if !n.is_empty() => {
                if taken.iter().any(|t| t.eq_ignore_ascii_case(n)) {
                    return Err(format!("{field}: an object named '{n}' already exists in the panel"));
                }
                taken.push(n.to_owned());
                n.to_owned()
            }
            _ => free_name(base, &mut taken),
        };
        let mut spec = item.spec.clone();
        let clip = crate::widgets::nativelist::NativeList::build_clipboard(&spec)?;
        spec.style_name = Some(parts.register_list(&clip.part)?);
        let mut node = build::new_native_list(&spec, &name, item.x, item.y, item.width, item.height, true)
            .map_err(|e| format!("{field}: {e}"))?;
        resolve_node_links(&mut node, &db).map_err(|e| format!("{field}: {e}"))?;
        crate::validator::rules::hmi::preflight_widget_node(&screen.name, &node, &db, &caps)
            .map_err(|e| format!("{field}: {e}"))?;
        ids.assign(&mut node)?;
        changes.push(format!("new {base} '{name}' at ({}, {})", item.x, item.y));
        po.objects.push(([0u8; 16], node));
    }

    let has_resource_refs = items.iter().any(|it| {
        !it.spec.text_resource_id.trim().is_empty()
            || !it.spec.color_resource_id.trim().is_empty()
            || !it.spec.image_resource_id.trim().is_empty()
    });
    if has_resource_refs {
        notes.push(
            "ensure referenced TextResourceID/ColorResourceID/ImageResourceID exist in the target's ResourceManagerStream"
                .into(),
        );
    }

    let new_go = po.stream();
    PanelObjects::parse(&new_go)
        .map_err(|e| format!("internal verification failed after inserting NativeList into GraphicalObject: {e}"))?;
    let var_ids = collect_panel_var_ids(&po);
    sf.update_var_deps(&var_ids);
    let new_sf = sf.encode();
    StatusFlags::parse(&new_sf)
        .map_err(|e| format!("internal verification failed after updating StatusFlags: {e}"))?;

    let objects = screens::parse_panel_objects(&new_go, lang.as_ref())?;
    screen.objects = objects.len();

    if !dry_run {
        parts.commit(cfb, &component)?;
        ids.commit(cfb)?;
        crate::swx::write_stream(cfb, &go_path, &new_go).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &sf_path, &new_sf).map_err(|e| e.to_string())?;
    }

    Ok(OfflinePanelInsertResult {
        screen,
        applied: !dry_run,
        changes,
        objects,
        warnings: Vec::new(),
        notes,
    })
}
