//! Operaciones de paneles sobre la UI de Vijeo-Frame (portapapeles, Toolchest y diagnóstico).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use vijeo_core::*;

use crate::widgets::build::{self, RefKind};
use crate::{objects, panel_ops, probe, script, screens, swx, toolchest, vxml};

use super::offline_ops::{read_tagdb, target_index};
use super::{select_target, Instance, Vd63Backend};

/// Ruta de un panel base sin `BP:\` (`Carpeta\Panel`), como la usa el Navigator.
pub(super) fn panel_path(r: &PanelRef) -> String {
    r.path.trim_start_matches("BP:\\").to_owned()
}

/// PanelID como texto (`P2` → `2`, `P10001` → `10001`) de un panel base («cambiar de panel») o de una ventana
/// emergente (abrir/cerrar popup), buscado por ruta (`Carpeta\Panel`; en los popups `Carpeta\Ventana\Panel`) o por
/// nombre si no hay otro igual. Un popup también se encuentra por el nombre de su ventana si ésta tiene un solo panel.
fn find_panel(ids: &[vxml::PanelId], kind: RefKind, want: &str) -> Result<String, String> {
    let (group, what) = match kind {
        RefKind::Base => ("Base Panels", "un panel base"),
        RefKind::Popup => ("Popup Windows", "un panel de ventana emergente"),
        RefKind::Script => return Err("find_panel no busca scripts".into()),
    };
    let w = want.trim();
    let w = if kind == RefKind::Base { w.trim_start_matches("BP:").trim_start_matches("bp:") } else { w }.trim_matches('\\');
    let all: Vec<&vxml::PanelId> = ids.iter().filter(|p| p.group == group).collect();
    let unique = |f: &dyn Fn(&vxml::PanelId) -> bool| {
        let m: Vec<&vxml::PanelId> = all.iter().copied().filter(|p| f(p)).collect();
        (m.len() == 1).then(|| m[0])
    };
    let hit = all
        .iter()
        .copied()
        .find(|p| p.path.eq_ignore_ascii_case(w))
        .or_else(|| unique(&|p| p.name.eq_ignore_ascii_case(w)))
        .or_else(|| unique(&|p| !p.window.is_empty() && p.window.eq_ignore_ascii_case(w)));
    match hit {
        Some(p) => p.id.strip_prefix('P').map(str::to_owned).ok_or_else(|| format!("id de panel inesperado «{}»", p.id)),
        None if all.is_empty() => Err(format!("«{want}» no es {what}: el target no tiene ninguna")),
        None => Err(format!("«{want}» no es {what} (hay: {})", all.iter().map(|p| p.path.as_str()).collect::<Vec<_>>().join(", "))),
    }
}

/// Referencias de las acciones: paneles por su id ([`find_panel`]) y scripts por su Java ya compilado.
fn resolve_ref(ids: &[vxml::PanelId], compiled: &BTreeMap<String, String>, kind: RefKind, want: &str) -> Result<String, String> {
    match kind {
        RefKind::Script => compiled.get(want).cloned().ok_or_else(|| "script sin compilar".to_owned()),
        _ => find_panel(ids, kind, want),
    }
}

fn uses_change_panel(l: &[SwitchAction]) -> bool {
    build::uses_panels(l)
}

/// El portapapeles es uno para todo el sistema: una operación de objetos a la vez.
static CLIPBOARD: Mutex<()> = Mutex::new(());

fn clip_error(e: String) -> VijeoError {
    VijeoError::Internal(format!("no se entendió el contenido del portapapeles de Vijeo: {e}"))
}

/// Comprueba que existen `vars` entre las variables `known` del target (del XML). Las del sistema (`_CurPanelID`…)
/// no salen en el XML y los índices de matriz (`Var[3]`) no se comprueban.
fn check_variables(known: &[String], vars: &[String], target: &str) -> VijeoResult<()> {
    let exists = |v: &str| known.iter().any(|k| *k == v.split('[').next().unwrap_or(v));
    let missing: Vec<String> = vars
        .iter()
        .filter(|v| !v.starts_with('_') && !exists(v))
        .map(|v| match known.iter().find(|k| k.eq_ignore_ascii_case(v)) {
            Some(k) => format!("{v} (¿{k}?)"),
            None => v.to_string(),
        })
        .collect();
    if !missing.is_empty() {
        return Err(VijeoError::invalid("variables", format!("no existen en «{target}»: {} (vdz_variable_list las lista)", missing.join(", "))));
    }
    Ok(())
}

fn read_clip(raw: Option<Vec<u8>>) -> VijeoResult<Option<objects::Clip>> {
    raw.map(|b| objects::Clip::from_bytes(&b).map_err(clip_error)).transpose()
}

/// Lo que Vijeo desplaza cada Paste respecto al anterior después de un Copy (verificado en vivo: +5, +10…;
/// tras un Cut, el primer Paste no se desplaza).
const PASTE_STEP: i32 = 5;

/// Piezas como mucho en una respuesta de toolchest_list.
const MAX_TOOLCHEST_PARTS: usize = 300;

/// Combina varios `Clip` en uno solo para un único Paste cuando comparten un `DetachedTagSet` compatible
/// (todos vacíos o un único bloque no vacío compartido).
fn merge_clips(clips: &[objects::Clip]) -> Option<objects::Clip> {
    if clips.is_empty() {
        return None;
    }
    let mut non_empty_tags: Option<&[u8]> = None;
    for c in clips {
        if c.tags.as_slice() != objects::EMPTY_TAGS {
            match non_empty_tags {
                None => non_empty_tags = Some(&c.tags),
                Some(prev) if prev == c.tags.as_slice() => {}
                Some(_) => return None,
            }
        }
    }
    let tags = non_empty_tags.map(|b| b.to_vec()).unwrap_or_else(|| objects::EMPTY_TAGS.to_vec());
    let objects: Vec<objects::Node> = clips.iter().flat_map(|c| c.objects.iter().cloned()).collect();
    let mut merged = objects::Clip { anchor: (0, 0), objects, tags };
    merged.reanchor();
    Some(merged)
}

impl Vd63Backend {
    /// Pantallas del target `target` leídas directamente del `.SwxCF` (sin Export Project `.vxml`),
    /// en el mismo formato que `vxml::screens` (un `Screen` por panel base y uno por ventana popup).
    pub(super) fn swx_screens_of_target(&self, inst: &Instance, target: &str) -> VijeoResult<(usize, Vec<vxml::Screen>)> {
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, Some(target))?;
        let raw = screens::list_screens(&mut cfb, k, false);
        let mut out = Vec::new();
        let mut popups: BTreeMap<String, vxml::Screen> = BTreeMap::new();
        for s in raw {
            match s.group {
                screens::BASE => {
                    out.push(vxml::Screen {
                        popup: false,
                        path: s.path(),
                        name: s.name.clone(),
                        number: s.id,
                        panel_ids: vec![format!("P{}", s.id)],
                    });
                }
                screens::POPUP => {
                    if let Some((wname, wid)) = &s.window {
                        let mut parts = s.folders.clone();
                        parts.push(wname.clone());
                        let wpath = parts.join("\\");
                        let key = wpath.to_ascii_lowercase();
                        let entry = popups.entry(key).or_insert_with(|| vxml::Screen {
                            popup: true,
                            path: wpath,
                            name: wname.clone(),
                            number: *wid,
                            panel_ids: Vec::new(),
                        });
                        entry.panel_ids.push(format!("P{}", s.id));
                    }
                }
                _ => {}
            }
        }
        out.extend(popups.into_values());
        Ok((k, out))
    }

    /// Todos los `PanelId` (paneles base y popups) del target leídos directamente del `.SwxCF`.
    fn swx_panel_ids(&self, inst: &Instance, target: &str) -> VijeoResult<Vec<vxml::PanelId>> {
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, Some(target))?;
        Ok(screens::list_screens(&mut cfb, k, false)
            .into_iter()
            .map(|s| vxml::PanelId {
                group: s.group.to_owned(),
                path: s.path(),
                name: s.name.clone(),
                window: s.window.map(|(w, _)| w).unwrap_or_default(),
                id: format!("P{}", s.id),
            })
            .collect())
    }

    /// Carga rápida (`<10ms`) de `TagDb` + `HmiCapabilities` del target desde `.SwxCF` para validar
    /// expresiones y acciones en pre-flight antes de ejecutar Cut+Paste en la UI de Vijeo.
    fn load_preflight_context(
        &self,
        inst: &Instance,
        target: &str,
    ) -> Option<(vijeo_vdz::tagdb::TagDb, vijeo_vdz::validator::rules::hmi::HmiCapabilities)> {
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path).ok()?;
        let targets = swx::read_targets(&mut cfb, None);
        let tcfg = targets
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(target))?;
        let caps = vijeo_vdz::validator::rules::hmi::capabilities_for_model(tcfg.model.as_deref());
        let (db, _) = read_tagdb(&mut cfb, Some(target)).ok()?;
        Some((db, caps))
    }

    /// Nombres de todas las variables (incluyendo miembros de estructuras) del target leídos de `TagDatabase`.
    fn swx_variable_names(&self, inst: &Instance, target: &str) -> VijeoResult<Vec<String>> {
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        let (db, _) = read_tagdb(&mut cfb, Some(target))?;
        Ok(db.variables(target, true, true).into_iter().map(|v| v.name).collect())
    }

    /// Proyecto, nombre real del target y panel base (leído del `.SwxCF`, sin Export Project).
    /// `field` es el argumento que da el panel, para el error.
    pub(super) fn resolve_panel(&self, p: ProjectId, target: &str, panel: &str, field: &str) -> VijeoResult<(Arc<Instance>, String, PanelRef)> {
        let inst = self.get(p)?;
        let t = select_target(self.targets_of(&inst)?, Some(target))?.remove(0);
        let want = panel.trim().trim_start_matches("BP:").trim_start_matches("bp:").trim_matches('\\').to_lowercase();
        let (_, all_screens) = self.swx_screens_of_target(&inst, &t.name)?;
        let panels: Vec<PanelRef> = all_screens
            .into_iter()
            .filter(|s| !s.popup)
            .map(|s| PanelRef { path: format!("BP:\\{}", s.path) })
            .collect();
        let found = panels.iter().find(|r| r.path.trim_start_matches("BP:\\").eq_ignore_ascii_case(&want)).or_else(|| {
            // Sólo el nombre, si no hay otro igual en otra carpeta.
            let by_name: Vec<&PanelRef> = panels.iter().filter(|r| r.path.rsplit('\\').next().is_some_and(|n| n.eq_ignore_ascii_case(&want))).collect();
            (by_name.len() == 1).then(|| by_name[0])
        });
        let Some(found) = found.cloned() else {
            let all: Vec<&str> = panels.iter().map(|r| r.path.as_str()).collect();
            return Err(VijeoError::invalid(field, format!("«{panel}» no es un panel base de «{}» (hay: {})", t.name, all.join(", "))));
        };
        Ok((inst, t.name, found))
    }

    /// Comprueba en el `.SwxCF` del proyecto que existen `vars` y devuelve los paneles (para «cambiar de panel») si
    /// `need_panels`. Sin exportar `.vxml`.
    fn object_context(&self, p: ProjectId, target: &str, vars: &[String], need_panels: bool) -> VijeoResult<Vec<vxml::PanelId>> {
        let inst = self.get(p)?;
        if vars.iter().any(|v| !v.starts_with('_')) {
            check_variables(&self.swx_variable_names(&inst, target)?, vars, target)?;
        }
        if need_panels {
            self.swx_panel_ids(&inst, target)
        } else {
            Ok(Vec::new())
        }
    }

    /// Compila con el compilador de Vijeo los scripts de acción de una operación (fuente normalizada → Java), con las
    /// variables del target sacadas de `TagDatabase` (sin `.vxml`). Si alguno no compila, nada se toca y se devuelven sus errores.
    fn compile_scripts(&self, p: ProjectId, target: &str, sources: &[String]) -> VijeoResult<BTreeMap<String, String>> {
        let mut out = BTreeMap::new();
        if sources.is_empty() {
            return Ok(out);
        }
        let inst = self.get(p)?;
        let symbols = {
            let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
            let (db, _) = read_tagdb(&mut cfb, Some(target))?;
            script::symbols_from_tagdb(&db)
        };
        let results = script::compile(&self.inst.frame_dir, &symbols, sources)?;
        let mut bad = Vec::new();
        for (i, (src, r)) in sources.iter().zip(results).enumerate() {
            match r.compiled {
                Some(c) if r.errors.is_empty() => {
                    out.insert(src.clone(), c);
                }
                _ => bad.push(format!("script {}: {}", i + 1, script::describe(&r.errors))),
            }
        }
        if !bad.is_empty() {
            return Err(VijeoError::invalid("script", format!("no compila con el compilador de Vijeo: {}", bad.join(" | "))));
        }
        Ok(out)
    }

    fn toolchest_index(&self) -> VijeoResult<&toolchest::ToolchestIndex> {
        self.require(Capability::Toolchest)?;
        Ok(self.toolchest.get_or_init(|| {
            let cache_file = self.cfg.cache_dir.clone().or_else(probe::default_dir).map(|d| probe::toolchest_cache_file(&d, &self.inst));
            toolchest::ToolchestIndex::load(&self.inst.frame_dir, cache_file)
        }))
    }

    /// Controles de los diálogos que abre el comando de menú `cmd` con el nodo `node` del target seleccionado
    /// (diagnóstico para las pruebas en vivo; los diálogos se cancelan).
    pub fn probe_command(&self, p: ProjectId, target: &str, node: &str, cmd: u16) -> VijeoResult<Vec<String>> {
        self.get(p)?.with_ui("probar un comando", |u| u.probe_command(target, node, cmd))
    }

    #[doc(hidden)]
    pub fn cancel_dialogs(&self, p: ProjectId) -> VijeoResult<()> {
        self.get(p)?.with_ui("cancelar diálogos", |u| {
            u.cancel_dialogs();
            Ok(())
        })
    }

    /// Diagnóstico (pruebas en vivo): ver `UiProject::probe_node_command`.
    #[doc(hidden)]
    pub fn probe_node_command(&self, p: ProjectId, target: &str, path: &[&str], cmd: u16) -> VijeoResult<Vec<String>> {
        let inst = self.get(p)?;
        let out = inst.with_ui("probar un comando", |u| u.probe_node_command(target, path, cmd))?;
        inst.mark_needs_ui_sync();
        Ok(out)
    }

    /// Navigator bajo un target (`depth` niveles), para diagnosticar `open_panel` en las pruebas en vivo.
    pub fn navigator_outline(&self, p: ProjectId, target: &str, depth: usize) -> VijeoResult<Vec<String>> {
        self.get(p)?.with_ui("Navigator", |u| u.navigator_outline(target, depth))
    }

    /// Contenido del portapapeles de objetos (compound file) tras Select All + Copy en el panel `panel`, sin
    /// interpretar: diagnóstico para las pruebas en vivo y para ampliar el corpus. Guarda y devuelve el texto
    /// del portapapeles como `panel_objects`.
    #[doc(hidden)]
    pub fn copy_panel_raw(&self, p: ProjectId, target: &str, panel: &str) -> VijeoResult<Option<Vec<u8>>> {
        let (inst, t, found) = self.resolve_panel(p, target, panel, "panel")?;
        let path = panel_path(&found);
        let _one = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
        let mut backup = vijeo_ui::clipboard::TextBackup::take();
        let raw = inst.with_ui("copiar los objetos del panel", |u| u.copy_objects(&t, &path, false));
        backup.restore();
        raw
    }
}

impl PanelOps for Vd63Backend {
    fn objects(&self, p: ProjectId, target: &str, panel: &str) -> VijeoResult<PanelObjectsResult> {
        self.require(Capability::PanelObjects)?;
        let (inst, t, found) = self.resolve_panel(p, target, panel, "panel")?;
        let path = panel_path(&found);
        let raw = {
            let _one = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
            let mut backup = vijeo_ui::clipboard::TextBackup::take();
            let r = inst.with_ui("copiar los objetos del panel", |u| u.copy_objects(&t, &path, false));
            backup.restore();
            r
        };
        let objects = raw?.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()?.map(|c| panel_ops::to_objects(&c)).unwrap_or_default();
        let mut notes = Vec::new();
        if objects.is_empty() {
            notes.push("el panel no tiene objetos".into());
        }
        Ok(PanelObjectsResult { target: t, panel: found.path, count: panel_ops::count(&objects), objects, notes })
    }

    fn edit(&self, req: &PanelEditRequest) -> VijeoResult<PanelChangeResult> {
        self.require(Capability::PanelObjects)?;
        if req.operations.is_empty() {
            return Err(VijeoError::invalid("operations", "no hay ninguna operación"));
        }
        let (inst, t, found) = self.resolve_panel(req.project, &req.target, &req.panel, "panel")?;
        let path = panel_path(&found);
        let need_panels = req.operations.iter().any(|op| match op {
            PanelEditOp::SetActions { on_touch, on_release, while_pressed, .. } => {
                [on_touch, on_release, while_pressed].into_iter().flatten().any(|l| uses_change_panel(l))
            }
            _ => false,
        });
        let ids = self.object_context(req.project, &t, &panel_ops::edit_variables(&req.operations), need_panels)?;
        let sources: Vec<String> = req
            .operations
            .iter()
            .flat_map(|op| match op {
                PanelEditOp::SetActions { on_touch, on_release, while_pressed, .. } => {
                    [on_touch, on_release, while_pressed].into_iter().flatten().flat_map(|l| build::scripts(l)).collect()
                }
                _ => Vec::new(),
            })
            .collect();
        let compiled = self.compile_scripts(req.project, &t, &sources)?;
        let lookup = |k: RefKind, p: &str| resolve_ref(&ids, &compiled, k, p);
        // Las propiedades de los smart objects sólo se sabe si son variables tras copiar el panel: se comprueban
        // contra TagDatabase (.SwxCF), sin exportar .vxml.
        let known = if panel_ops::has_property_edits(&req.operations) { Some(self.swx_variable_names(&inst, &t)?) } else { None };
        let mut touched = false;
        let preflight_ctx = self.load_preflight_context(&inst, &t);
        let r = {
            let _one = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
            let mut backup = vijeo_ui::clipboard::TextBackup::take();
            let res = inst.with_ui("editar los objetos del panel", |u| {
                // 1. Copiar una vez, validar y aplicar las operaciones en memoria (un solo apply).
                let orig_bytes = u.copy_objects(&t, &path, false)?.ok_or_else(|| VijeoError::invalid("panel", "el panel no tiene objetos"))?;
                let mut edited = objects::Clip::from_bytes(&orig_bytes).map_err(clip_error)?;
                if let Some(known) = &known {
                    check_variables(known, &panel_ops::edit_property_variables(&edited, &req.operations)?, &t)?;
                }
                let changes = panel_ops::apply(&mut edited, &req.operations, &lookup)?;
                if let Some((ref db, ref caps)) = preflight_ctx {
                    for node in &edited.objects {
                        vijeo_vdz::validator::rules::hmi::preflight_widget_node(&found.path, node, db, caps)
                            .map_err(|e| VijeoError::invalid("preflight", e))?;
                    }
                }
                if req.dry_run {
                    let objs = if req.return_objects { panel_ops::to_objects(&edited) } else { Vec::new() };
                    return Ok((false, changes, objs, Vec::new()));
                }
                let edited_cfb = edited.to_cfb().map_err(clip_error)?;
                // 2. Cortar todo y pegar directamente el Clip editado (sin segundo apply/parse).
                touched = true;
                let cut = u.copy_objects(&t, &path, true)?;
                let rollback = cut.as_deref().unwrap_or(&orig_bytes);
                let pasted = u.paste_objects(&edited_cfb);
                // 3. Comprobar lo que quedó; si el panel quedó vacío, se vuelve a pegar el original.
                let after = u.copy_objects(&t, &path, false)?;
                let Some(after) = after.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()? else {
                    let _ = u.paste_objects(rollback);
                    return Err(pasted.err().unwrap_or_else(|| VijeoError::Internal("Vijeo no pegó los objetos editados: se volvió a pegar el contenido original del panel".into())));
                };
                pasted?;
                let warnings = panel_ops::differences(&edited.objects, &after.objects);
                let objs = if req.return_objects { panel_ops::to_objects(&after) } else { Vec::new() };
                Ok((true, changes, objs, warnings))
            });
            backup.restore();
            res
        };
        if touched {
            inst.mark_unsaved();
        }
        let (applied, changes, objects, warnings) = r?;
        if applied && !req.defer_save {
            inst.with_ui("guardar tras editar el panel", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        } else if applied && req.defer_save {
            inst.mark_needs_ui_sync();
        }
        let mut notes = Vec::new();
        if applied {
            notes.push("Vijeo renumera los ObjectID de los objetos del panel al pegarlos".into());
            if req.defer_save {
                notes.push("defer_save=true: cambios sin Ctrl+S todavía en la copia de trabajo (guarda al terminar con project_save o una edición sin defer_save)".into());
            } else {
                notes.push("el proyecto queda con cambios sin guardar en el .vdz: project_save para conservarlos".into());
            }
        }
        Ok(PanelChangeResult { target: t, panel: found.path, applied, changes, objects, warnings, notes })
    }

    fn insert(&self, req: &PanelInsertRequest) -> VijeoResult<PanelChangeResult> {
        self.require(Capability::PanelObjects)?;
        if req.items.is_empty() {
            return Err(VijeoError::invalid("items", "no hay nada que insertar"));
        }
        let (inst, t, found) = self.resolve_panel(req.project, &req.target, &req.panel, "panel")?;
        let path = panel_path(&found);
        // Lo que no necesita Vijeo se resuelve antes: piezas de la Toolchest y rutas de los paneles de origen.
        enum Source {
            Part(String, objects::Clip),
            Panel(String, String),
            New,
        }
        let mut sources = Vec::new();
        let mut vars = Vec::new();
        let mut need_panels = false;
        let tc_libs = if req.items.iter().any(|i| i.toolchest.is_some()) {
            Some(self.toolchest_index()?.as_libraries())
        } else {
            None
        };
        for (i, item) in req.items.iter().enumerate() {
            let field = format!("items[{i}]");
            vars.extend(panel_ops::insert_variables(item));
            let s = match (&item.create, &item.toolchest, &item.from_panel, &item.object) {
                (Some(o), None, None, None) => {
                    if let NewObject::Switch { on_touch, on_release, while_pressed, .. } = o {
                        need_panels |= uses_change_panel(on_touch) || uses_change_panel(on_release) || uses_change_panel(while_pressed);
                    }
                    Source::New
                }
                (None, Some(id), None, None) => {
                    let (d, clip) = toolchest::find(tc_libs.as_deref().unwrap_or(&[]), id).map_err(|e| VijeoError::invalid(&field, e))?;
                    vars.extend(panel_ops::insert_property_variables(&clip.objects, &item.properties).map_err(|e| VijeoError::invalid(format!("{field}.properties"), e))?);
                    Source::Part(d.id, clip)
                }
                (None, None, Some(panel), Some(object)) => {
                    let (_, _, src) = self.resolve_panel(req.project, &t, panel, &format!("{field}.from_panel"))?;
                    Source::Panel(panel_path(&src), object.clone())
                }
                _ => return Err(VijeoError::invalid(&field, "indica `create`, `toolchest`, o `from_panel` y `object`")),
            };
            if item.create.is_none() && (item.width.is_some() || item.height.is_some()) {
                return Err(VijeoError::invalid(&field, "`width` y `height` sólo valen con `create`"));
            }
            if item.toolchest.is_none() && !item.properties.is_empty() {
                return Err(VijeoError::invalid(&field, "`properties` sólo vale con `toolchest` (para otro smart object, panel_edit con set_properties)"));
            }
            sources.push(s);
        }
        let ids = self.object_context(req.project, &t, &vars, need_panels)?;
        let scripts: Vec<String> = req
            .items
            .iter()
            .filter_map(|i| match &i.create {
                Some(NewObject::Switch { on_touch, on_release, while_pressed, .. }) => {
                    Some([on_touch, on_release, while_pressed].into_iter().flat_map(|l| build::scripts(l)).collect::<Vec<_>>())
                }
                _ => None,
            })
            .flatten()
            .collect();
        let compiled = self.compile_scripts(req.project, &t, &scripts)?;
        let lookup = |k: RefKind, p: &str| resolve_ref(&ids, &compiled, k, p);
        let mut touched = false;
        let preflight_ctx = self.load_preflight_context(&inst, &t);
        let r = {
            let _one = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
            let mut backup = vijeo_ui::clipboard::TextBackup::take();
            let res = inst.with_ui("insertar objetos en el panel", |u| {
                let mut slots: Vec<Option<objects::Clip>> = Vec::new();
                let mut changes: Vec<Option<String>> = Vec::new();
                let mut copied: Vec<(String, objects::Clip)> = Vec::new();
                for (i, (item, src)) in req.items.iter().zip(sources).enumerate() {
                    let field = format!("items[{i}]");
                    let (nodes, tags, what) = match src {
                        Source::New => {
                            slots.push(None);
                            changes.push(None);
                            continue;
                        }
                        Source::Part(id, clip) => (clip.objects, clip.tags, format!("pieza {id}")),
                        Source::Panel(src_path, object) => {
                            if !copied.iter().any(|(p, _)| *p == src_path) {
                                let c = read_clip(u.copy_objects(&t, &src_path, false)?)?.ok_or_else(|| VijeoError::invalid(format!("{field}.from_panel"), "el panel no tiene objetos"))?;
                                copied.push((src_path.clone(), c));
                            }
                            let c = &copied.iter().find(|(p, _)| *p == src_path).unwrap().1;
                            let at = c.resolve(&object).map_err(|e| VijeoError::invalid(format!("{field}.object"), e))?;
                            (vec![c.node(&at).clone()], c.tags.clone(), format!("«{object}» de {src_path}"))
                        }
                    };
                    let clip = panel_ops::prepare_insert(nodes, tags, item, &field)?;
                    let names: Vec<String> = clip.objects.iter().map(|n| n.name()).collect();
                    changes.push(Some(format!("{what} insertada como «{}» en ({}, {})", names.join(", "), item.x, item.y)));
                    slots.push(Some(clip));
                }
                // Lo que ya hay en el panel (copiado al final: el panel de destino queda activo para pegar).
                let current = read_clip(u.copy_objects(&t, &path, false)?)?;
                let before = current.as_ref().map(|c| c.objects.len()).unwrap_or(0);
                let mut taken: Vec<String> = current.as_ref().map(|c| c.walk().into_iter().map(|(_, p)| p.rsplit('/').next().unwrap_or(&p).to_owned()).collect()).unwrap_or_default();
                for (i, item) in req.items.iter().enumerate() {
                    if slots[i].is_none() {
                        let field = format!("items[{i}]");
                        let clip = panel_ops::create_insert(item, &field, &lookup, &mut taken)?;
                        let o = &clip.objects[0];
                        changes[i] = Some(format!("{} nuevo «{}» en ({}, {})", o.kind(), o.name(), item.x, item.y));
                        slots[i] = Some(clip);
                    }
                }
                let prepared: Vec<objects::Clip> = slots.into_iter().flatten().collect();
                if let Some((ref db, ref caps)) = preflight_ctx {
                    for clip in &prepared {
                        for node in &clip.objects {
                            vijeo_vdz::validator::rules::hmi::preflight_widget_node(&found.path, node, db, caps)
                                .map_err(|e| VijeoError::invalid("preflight", e))?;
                        }
                    }
                }
                let changes: Vec<String> = changes.into_iter().flatten().collect();
                touched = true;
                // Agrupación en un solo Paste cuando todos los clips comparten un DetachedTagSet compatible.
                if let Some(merged) = merge_clips(&prepared) {
                    u.paste_objects(&panel_ops::shifted(&merged, -PASTE_STEP, -PASTE_STEP)?.to_cfb().map_err(clip_error)?)?;
                } else {
                    // Tras un Copy, Vijeo desplaza cada Paste 5 px más que el anterior (+5, +10…): se compensa.
                    for (i, clip) in prepared.iter().enumerate() {
                        let k = PASTE_STEP * (i as i32 + 1);
                        u.paste_objects(&panel_ops::shifted(clip, -k, -k)?.to_cfb().map_err(clip_error)?)?;
                    }
                }
                let want: Vec<objects::Node> = prepared.iter().flat_map(|c| c.objects.iter().cloned()).collect();
                let mut after = u.copy_objects(&t, &path, false)?.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()?.ok_or_else(|| VijeoError::Internal("tras pegar, el panel no tiene objetos".into()))?;
                let mut notes = Vec::new();
                if after.objects.len() >= before && !panel_ops::differences(&want, &after.objects[before..]).is_empty() {
                    // Si aún quedó algo fuera de sitio: cortar todo, recolocarlo y pegarlo de una vez (tras un Cut, el
                    // primer Paste no se desplaza).
                    let cut = u.copy_objects(&t, &path, true)?.ok_or_else(|| VijeoError::Internal("Vijeo no cortó los objetos del panel".into()))?;
                    let mut fixed = objects::Clip::from_bytes(&cut).map_err(clip_error)?;
                    if panel_ops::realign(&mut fixed, before, &want)? {
                        notes.push("Vijeo dejó desplazado lo pegado y se recolocó (cortando y pegando el panel)".to_string());
                        let pasted = fixed.to_cfb().map_err(clip_error).and_then(|b| u.paste_objects(&b));
                        match u.copy_objects(&t, &path, false)?.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()? {
                            Some(c) => after = c,
                            None => {
                                u.paste_objects(&cut)?;
                                return Err(pasted.err().unwrap_or_else(|| VijeoError::Internal("Vijeo no pegó los objetos recolocados: se volvió a pegar lo que había".into())));
                            }
                        }
                        pasted?;
                    } else {
                        u.paste_objects(&cut)?;
                        after = u.copy_objects(&t, &path, false)?.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()?.unwrap_or(fixed);
                    }
                }
                let warnings = if after.objects.len() >= before { panel_ops::differences(&want, &after.objects[before..]) } else { vec!["el panel tiene menos objetos que antes de pegar".into()] };
                let objs = if req.return_objects { panel_ops::to_objects(&after) } else { Vec::new() };
                Ok((changes, objs, warnings, notes))
            });
            backup.restore();
            res
        };
        if touched {
            inst.mark_unsaved();
        }
        let (changes, objects, warnings, mut notes) = r?;
        if !req.defer_save {
            inst.with_ui("guardar tras insertar objetos", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        } else {
            inst.mark_needs_ui_sync();
        }
        if req.items.iter().any(|i| i.toolchest.is_some() && i.properties.is_empty()) {
            notes.push("las piezas de la Toolchest sin `properties` llegan como al arrastrarlas (los smart objects, con las variables vacías): panel_objects muestra sus propiedades y panel_edit set_properties las cambia".into());
        }
        if req.items.iter().any(|i| !i.properties.is_empty()) {
            notes.push("las variables de las propiedades se enlazan por nombre al pegar: project_build confirma que el smart object compila".into());
        }
        if req.items.iter().any(|i| i.create.is_some()) {
            notes.push("los objetos nuevos enlazan sus variables por nombre al pegarlos: project_build confirma que todo compila".into());
        }
        if req.defer_save {
            notes.push("defer_save=true: cambios sin Ctrl+S todavía en la copia de trabajo (guarda al terminar con project_save o una edición sin defer_save)".into());
        } else {
            notes.push("el proyecto queda con cambios sin guardar en el .vdz: project_save para conservarlos".into());
        }
        Ok(PanelChangeResult { target: t, panel: found.path, applied: true, changes, objects, warnings, notes })
    }

    fn toolchest(&self, f: &ToolchestFilter) -> VijeoResult<ToolchestResult> {
        let idx = self.toolchest_index()?;
        let lib_f = f.library.as_deref().map(|s| s.trim().replace('/', "\\")).filter(|s| !s.is_empty());
        let text_f = f.text.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let mut notes = Vec::new();
        if lib_f.is_none() && text_f.is_none() {
            notes.push("indica `library` o `text` para ver las piezas".into());
            return Ok(ToolchestResult { libraries: idx.libraries(), parts: Vec::new(), notes });
        }
        let res = idx.search(lib_f.as_deref(), text_f, MAX_TOOLCHEST_PARTS);
        if res.legacy > 0 {
            notes.push(format!("{} pieza(s) con un formato antiguo (Image Library y algunas plantillas) no se listan: no se pueden insertar", res.legacy));
        }
        if res.panels > 0 {
            notes.push(format!("{} pieza(s) son paneles enteros: no se listan", res.panels));
        }
        if res.failed > 0 {
            notes.push(format!("{} pieza(s) no se pudieron leer", res.failed));
        }
        if res.total_matching > MAX_TOOLCHEST_PARTS {
            notes.push(format!("hay {} piezas: se muestran las {MAX_TOOLCHEST_PARTS} primeras (afina con library o text)", res.total_matching));
        }
        Ok(ToolchestResult { libraries: Vec::new(), parts: res.parts, notes })
    }
}
