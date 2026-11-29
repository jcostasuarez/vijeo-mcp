//! Edición offline de paneles (base, popup y maestro) directamente sobre .SwxCF.

use std::collections::BTreeMap;
use std::path::Path;

use vijeo_core::PanelEditOp;

use crate::objects::PanelObjects;
use crate::screens;
use crate::widgets::build::{self, RefKind};

use super::clip::{edit_variables, has_property_edits, remap_panel_ids_in_node};
use super::disk::{load_so_items, own_string_ids, replace_offline, set_properties_offline, set_text_offline};
use super::links::{resolve_node_links, resolve_var_link};
use super::status::{
    collect_panel_var_ids, comp_dir_of, compile_offline_scripts, load_tagdb, panel_node, panel_node_mut,
    panel_refit_ancestors, panel_remove, panel_resolve, panel_walk, resolve_offline_ref, StatusFlags,
};
use super::{Cfb, OfflinePanelEditResult};

// ---------------------------------------------------------------------------------------------------------------
// Entradas públicas: `edit_panel_offline`, `edit_panel_offline_with_frame`, `insert_panel_offline`
// ---------------------------------------------------------------------------------------------------------------

/// Edita objetos de cualquier panel (base, ventana emergente o panel maestro) directamente en el `.SwxCF`,
/// sin abrir Vijeo ni usar el portapapeles.
///
/// Actualiza `GraphicalObject`, `LangManagerData` y `StatusFlags`, manteniendo los `ObjectID` originales y
/// verificando la ida y vuelta exacta de `PanelObjects::parse` antes de escribir.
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

/// Igual que [`edit_panel_offline`], aceptando `frame_dir` opcional para compilar acciones `Script` con
/// `ScriptEngine.dll` en `SetActions`.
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
        return Err("no hay ninguna operación".into());
    }
    let all_screens = screens::list_screens(cfb, target_index, false);
    let mut screen = screens::find_screen(&all_screens, group, panel)?.clone();
    let comp_dir = comp_dir_of(&screen.dir);
    let go_path = format!("{}/GraphicalObject", screen.dir);
    let sf_path = format!("{}/StatusFlags", screen.dir);
    let has_go_ops = ops.iter().any(|op| !matches!(op, PanelEditOp::SetMasterPanel { .. }));

    let mut po = match crate::swx::stream(cfb, &go_path) {
        Some(raw) if !raw.is_empty() => Some(PanelObjects::parse(&raw)?),
        _ if !has_go_ops => None,
        _ => return Err(format!("el panel «{}» no tiene objetos (falta GraphicalObject)", screen.path())),
    };
    let (lang_path, lang_res) = crate::langdb::load(cfb, target_index).ok_or("el target no tiene LangManager/LangManagerData")?;
    let mut lang = lang_res?;
    let db = load_tagdb(cfb, target_index)?;
    let target_model = crate::swx::read_targets(cfb, None)
        .get(target_index)
        .and_then(|t| t.model.clone());
    let caps = crate::validator::rules::hmi::capabilities_for_model(target_model.as_deref());
    let so_items = if has_property_edits(ops) { load_so_items(cfb, &comp_dir) } else { BTreeMap::new() };

    // Validar variables declaradas en Animate / SetActions y compilar scripts antes de mutar.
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
                        return Err(format!("{prefix}: set_master_panel sólo aplica a paneles base (no a «{}»)", screen.group));
                    }
                    if let Some(mid) = *master_panel_id {
                        if !all_screens.iter().any(|s| s.group == screens::MASTER && s.id == mid) {
                            let avail: Vec<String> = all_screens
                                .iter()
                                .filter(|s| s.group == screens::MASTER)
                                .map(|s| format!("{} ({})", s.id, s.name))
                                .collect();
                            return Err(format!(
                                "{prefix}: no existe ningún panel maestro con PanelID {mid} (disponibles: {})",
                                if avail.is_empty() { "ninguno".into() } else { avail.join(", ") }
                            ));
                        }
                        master_panel_update = Some(Some(mid));
                        format!("panel maestro → {mid}")
                    } else {
                        master_panel_update = Some(None);
                        "panel maestro desenlazado".to_owned()
                    }
                }
                _ => {
                    let po = po.as_mut().expect("has_go_ops garantiza PanelObjects cargado");
                    match op {
                        PanelEditOp::Rename { object, new_name } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            let new_name = new_name.trim();
                            if panel_walk(po).iter().any(|(q, path)| *q != p && path.rsplit('/').next() == Some(new_name)) {
                                return Err(format!("{prefix}: ya hay otro objeto «{new_name}» en el panel"));
                            }
                            let old = panel_node(po, &p).name();
                            panel_node_mut(po, &p).rename(new_name).map_err(|e| format!("{prefix}: {e}"))?;
                            format!("«{old}» → «{new_name}»")
                        }
                        PanelEditOp::Move { object, dx, dy } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            panel_node_mut(po, &p).shift(*dx, *dy).map_err(|e| format!("{prefix}: {e}"))?;
                            panel_refit_ancestors(po, &p).map_err(|e| format!("{prefix}: {e}"))?;
                            format!("«{object}» desplazado ({dx}, {dy})")
                        }
                        PanelEditOp::MoveTo { object, x, y } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            let r = panel_node(po, &p).rect();
                            panel_node_mut(po, &p).shift(x - r[0], y - r[1]).map_err(|e| format!("{prefix}: {e}"))?;
                            panel_refit_ancestors(po, &p).map_err(|e| format!("{prefix}: {e}"))?;
                            format!("«{object}» llevado a ({x}, {y})")
                        }
                        PanelEditOp::Resize { object, width, height } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            if panel_node(po, &p).is_group() {
                                return Err(format!("{prefix}: «{object}» es un grupo: cambia el tamaño de sus objetos"));
                            }
                            if *width < 1 || *height < 1 {
                                return Err(format!("{prefix}: el ancho y el alto tienen que ser al menos 1"));
                            }
                            let r = panel_node(po, &p).rect();
                            panel_node_mut(po, &p)
                                .resize([r[0], r[1], r[0] + width - 1, r[1] + height - 1])
                                .map_err(|e| format!("{prefix}: {e}"))?;
                            panel_refit_ancestors(po, &p).map_err(|e| format!("{prefix}: {e}"))?;
                            format!("«{object}» ahora mide {width} × {height}")
                        }
                        PanelEditOp::SetText { object, old, new } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            let n = set_text_offline(panel_node_mut(po, &p), &mut lang, old, new).map_err(|e| format!("{prefix}: {e}"))?;
                            if n == 0 {
                                let resolved: Vec<String> = own_string_ids(panel_node(po, &p))
                                    .into_iter()
                                    .filter_map(|id| lang.text(id).map(str::to_owned))
                                    .collect();
                                return Err(format!("{prefix}: «{object}» no tiene el texto «{old}» (tiene: {resolved:?})"));
                            }
                            lang_dirty = true;
                            format!("«{object}»: texto «{old}» → «{new}»")
                        }
                        PanelEditOp::Replace { object, old, new } => {
                            let n = match object {
                                Some(o) => {
                                    let p = panel_resolve(po, o).map_err(|e| format!("{prefix}: {e}"))?;
                                    replace_offline(panel_node_mut(po, &p), &mut lang, &db, old, new).map_err(|e| format!("{prefix}: {e}"))?
                                }
                                None => {
                                    let mut total = 0;
                                    for (_, node) in &mut po.objects {
                                        total += replace_offline(node, &mut lang, &db, old, new).map_err(|e| format!("{prefix}: {e}"))?;
                                    }
                                    total
                                }
                            };
                            if n == 0 {
                                return Err(format!(
                                    "{prefix}: «{old}» no aparece en {}",
                                    object.as_deref().map(|o| format!("«{o}»")).unwrap_or_else(|| "el panel".into())
                                ));
                            }
                            lang_dirty = true;
                            format!("«{old}» → «{new}» en {n} cadena(s) de {}", object.as_deref().unwrap_or("el panel"))
                        }
                        PanelEditOp::Delete { object } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            panel_remove(po, &p).map_err(|e| format!("{prefix}: {e}"))?;
                            format!("«{object}» borrado")
                        }
                        PanelEditOp::Animate { object, animations } => {
                            if animations.is_empty() {
                                return Err(format!("{prefix}: no hay ninguna animación"));
                            }
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            let node = panel_node_mut(po, &p);
                            let done = build::animate(node, animations).map_err(|e| format!("{prefix}: {e}"))?;
                            resolve_node_links(node, &db).map_err(|e| format!("{prefix}: {e}"))?;
                            crate::validator::rules::hmi::preflight_widget_node(&screen.name, node, &db, &caps)
                                .map_err(|e| format!("{prefix}: {e}"))?;
                            format!("«{object}»: {}", done.join(", "))
                        }
                        PanelEditOp::RemoveAnimations { object, kinds } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            let n = build::remove_animations(panel_node_mut(po, &p), kinds).map_err(|e| format!("{prefix}: {e}"))?;
                            if n == 0 {
                                return Err(format!("{prefix}: «{object}» no tiene esas animaciones"));
                            }
                            format!("«{object}»: {n} animación(es) quitada(s)")
                        }
                        PanelEditOp::SetActions { object, on_touch, on_release, while_pressed } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            if on_touch.is_none() && on_release.is_none() && while_pressed.is_none() {
                                return Err(format!("{prefix}: indica `on_touch`, `on_release` o `while_pressed`"));
                            }
                            let node = panel_node_mut(po, &p);
                            build::set_actions(node, on_touch.as_deref(), on_release.as_deref(), while_pressed.as_deref(), &lookup)
                                .map_err(|e| format!("{prefix}: {e}"))?;
                            resolve_node_links(node, &db).map_err(|e| format!("{prefix}: {e}"))?;
                            crate::validator::rules::hmi::preflight_widget_node(&screen.name, node, &db, &caps)
                                .map_err(|e| format!("{prefix}: {e}"))?;
                            format!("«{object}»: acciones cambiadas")
                        }
                        PanelEditOp::SetColors { object, fill, line, text, on, off } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            let c = build::ColorChange { fill: fill.as_deref(), line: line.as_deref(), text: text.as_deref(), on: on.as_deref(), off: off.as_deref() };
                            build::set_colors(panel_node_mut(po, &p), &c).map_err(|e| format!("{prefix}: {e}"))?;
                            format!("«{object}»: colores cambiados")
                        }
                        PanelEditOp::SetProperties { object, properties } => {
                            let p = panel_resolve(po, object).map_err(|e| format!("{prefix}: {e}"))?;
                            let done = set_properties_offline(panel_node_mut(po, &p), properties, &db, &so_items)
                                .map_err(|e| format!("{prefix}: {e}"))?;
                            format!("«{object}»: {}", done.join(", "))
                        }
                        PanelEditOp::RemapPanelIds { mapping } => {
                            if mapping.is_empty() {
                                return Err(format!("{prefix}: mapping está vacío"));
                            }
                            let mut total_actions = 0;
                            let mut total_switches = 0;
                            for (_, node) in &mut po.objects {
                                let (a, s) = remap_panel_ids_in_node(node, mapping).map_err(|e| format!("{prefix}: {e}"))?;
                                total_actions += a;
                                total_switches += s;
                            }
                            format!("remap_panel_ids: {total_actions} acción(es) en {total_switches} botón(es)")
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

    // Verificar y preparar MasterPanelManagerStream si hubo `SetMasterPanel`.
    let mpm_write = if let Some(new_master) = master_panel_update {
        let (mpm_path, mut mpm) = screens::MasterPanelManager::load(cfb, target_index)?;
        match new_master {
            Some(mid) => mpm.link(mid, screen.id),
            None => mpm.links.retain(|l| l.base_id != screen.id),
        }
        let encoded = mpm.encode();
        screens::MasterPanelManager::parse(&encoded)
            .map_err(|e| format!("verificación interna fallida tras editar MasterPanelManagerStream: {e}"))?;
        Some((mpm_path, encoded))
    } else {
        None
    };

    // Verificación estricta de roundtrip binario antes de tocar el CFB.
    let (go_write, objects) = if let Some(po) = &po {
        let new_go = po.stream();
        PanelObjects::parse(&new_go).map_err(|e| format!("verificación interna fallida tras editar GraphicalObject: {e}"))?;
        let objects = screens::parse_panel_objects(&new_go, Some(&lang))?;
        let write_pair = if has_go_ops {
            let var_ids = collect_panel_var_ids(po);
            sf.update_var_deps(&var_ids);
            let new_sf = sf.encode();
            StatusFlags::parse(&new_sf).map_err(|e| format!("verificación interna fallida tras editar StatusFlags: {e}"))?;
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
