//! Panel operations over the Vijeo-Frame UI (clipboard, Toolchest, and diagnostics).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use vijeo_core::*;

use crate::widgets::build::{self, RefKind};
use crate::{objects, panel_ops, probe, script, screens, swx, toolchest, vxml};

use super::offline_ops::{read_tagdb, target_index};
use super::{select_target, Instance, Vd63Backend};

/// Base panel path without `BP:\` (`Folder\Panel`), as used in the Navigator.
pub(super) fn panel_path(r: &PanelRef) -> String {
    r.path.trim_start_matches("BP:\\").to_owned()
}

/// PanelID as text (`P2` → `2`, `P10001` → `10001`) of a base panel ("change panel") or a popup window
/// (open/close popup), looked up by path (`Folder\Panel`; for popups `Folder\Window\Panel`) or by
/// name if unique. A popup can also be found by its window name if that window has a single panel.
fn find_panel(ids: &[vxml::PanelId], kind: RefKind, want: &str) -> Result<String, String> {
    let (group, what) = match kind {
        RefKind::Base => ("Base Panels", "a base panel"),
        RefKind::Popup => ("Popup Windows", "a popup window panel"),
        RefKind::Script => return Err("find_panel does not look up scripts".into()),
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
        Some(p) => p.id.strip_prefix('P').map(str::to_owned).ok_or_else(|| format!("unexpected panel id \"{}\"", p.id)),
        None if all.is_empty() => Err(format!("\"{want}\" is not {what}: the target has none")),
        None => Err(format!("\"{want}\" is not {what} (available: {})", all.iter().map(|p| p.path.as_str()).collect::<Vec<_>>().join(", "))),
    }
}

/// Action references: panels by their ID ([`find_panel`]) and scripts by their already-compiled Java.
fn resolve_ref(ids: &[vxml::PanelId], compiled: &BTreeMap<String, String>, kind: RefKind, want: &str) -> Result<String, String> {
    match kind {
        RefKind::Script => compiled.get(want).cloned().ok_or_else(|| "uncompiled script".to_owned()),
        _ => find_panel(ids, kind, want),
    }
}

fn uses_change_panel(l: &[SwitchAction]) -> bool {
    build::uses_panels(l)
}

/// The clipboard is system-wide: serialize object operations one at a time.
static CLIPBOARD: Mutex<()> = Mutex::new(());

fn clip_error(e: String) -> VijeoError {
    VijeoError::Internal(format!("could not parse Vijeo clipboard payload: {e}"))
}

/// Verifies that `vars` exist among the target's `known` variables (from XML). System variables (`_CurPanelID`…)
/// do not appear in XML, and array indices (`Var[3]`) are not checked.
fn check_variables(known: &[String], vars: &[String], target: &str) -> VijeoResult<()> {
    let exists = |v: &str| known.iter().any(|k| *k == v.split('[').next().unwrap_or(v));
    let missing: Vec<String> = vars
        .iter()
        .filter(|v| !v.starts_with('_') && !exists(v))
        .map(|v| match known.iter().find(|k| k.eq_ignore_ascii_case(v)) {
            Some(k) => format!("{v} (did you mean {k}?)"),
            None => v.to_string(),
        })
        .collect();
    if !missing.is_empty() {
        return Err(VijeoError::invalid("variables", format!("do not exist in \"{target}\": {} (use vdz_variable_list to list them)", missing.join(", "))));
    }
    Ok(())
}

fn read_clip(raw: Option<Vec<u8>>) -> VijeoResult<Option<objects::Clip>> {
    raw.map(|b| objects::Clip::from_bytes(&b).map_err(clip_error)).transpose()
}

/// Pixel offset Vijeo applies to each Paste relative to the previous one after a Copy (verified live: +5, +10…;
/// after a Cut, the first Paste is not shifted).
const PASTE_STEP: i32 = 5;

/// Maximum number of parts returned in a single toolchest_list response.
const MAX_TOOLCHEST_PARTS: usize = 300;

/// Merges several `Clip`s into one for a single Paste when they share a compatible `DetachedTagSet`
/// (all empty or a single shared non-empty block).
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
    /// Screens of `target` read directly from `.SwxCF` (without Export Project `.vxml`),
    /// in the same format as `vxml::screens` (one `Screen` per base panel and one per popup window).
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

    /// All `PanelId`s (base panels and popups) of the target read directly from `.SwxCF`.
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

    /// Fast load (`<10ms`) of the target's `TagDb` + `HmiCapabilities` from `.SwxCF` to pre-flight validate
    /// expressions and actions before executing Cut+Paste in the Vijeo UI.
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

    /// Names of all variables (including structure members) in the target read from `TagDatabase`.
    fn swx_variable_names(&self, inst: &Instance, target: &str) -> VijeoResult<Vec<String>> {
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        let (db, _) = read_tagdb(&mut cfb, Some(target))?;
        Ok(db.variables(target, true, true).into_iter().map(|v| v.name).collect())
    }

    /// Resolves the project, canonical target name, and base panel (read from `.SwxCF`, without Export Project).
    /// `field` is the argument name providing the panel, used in error messages.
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
            // Bare name only, if no other folder has a panel with the same name.
            let by_name: Vec<&PanelRef> = panels.iter().filter(|r| r.path.rsplit('\\').next().is_some_and(|n| n.eq_ignore_ascii_case(&want))).collect();
            (by_name.len() == 1).then(|| by_name[0])
        });
        let Some(found) = found.cloned() else {
            let all: Vec<&str> = panels.iter().map(|r| r.path.as_str()).collect();
            return Err(VijeoError::invalid(field, format!("\"{panel}\" is not a base panel of \"{}\" (available: {})", t.name, all.join(", "))));
        };
        Ok((inst, t.name, found))
    }

    /// Checks against the project's `.SwxCF` that `vars` exist and returns panels (for "change panel") if
    /// `need_panels` is true. Does not export `.vxml`.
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

    /// Compiles action scripts for an operation with Vijeo's compiler (normalized source → Java), using target
    /// variables from `TagDatabase` (without `.vxml`). If any script fails to compile, nothing is touched and errors are returned.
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
            return Err(VijeoError::invalid("script", format!("failed to compile with Vijeo script compiler: {}", bad.join(" | "))));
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

    /// Controls of dialogs opened by menu command `cmd` with the target's `node` selected
    /// (diagnostic helper for live tests; dialogs are cancelled).
    pub fn probe_command(&self, p: ProjectId, target: &str, node: &str, cmd: u16) -> VijeoResult<Vec<String>> {
        self.get(p)?.with_ui("probe command", |u| u.probe_command(target, node, cmd))
    }

    #[doc(hidden)]
    pub fn cancel_dialogs(&self, p: ProjectId) -> VijeoResult<()> {
        self.get(p)?.with_ui("cancel dialogs", |u| {
            u.cancel_dialogs();
            Ok(())
        })
    }

    /// Diagnostics (live tests): see `UiProject::probe_node_command`.
    #[doc(hidden)]
    pub fn probe_node_command(&self, p: ProjectId, target: &str, path: &[&str], cmd: u16) -> VijeoResult<Vec<String>> {
        let inst = self.get(p)?;
        let out = inst.with_ui("probe command", |u| u.probe_node_command(target, path, cmd))?;
        inst.mark_needs_ui_sync();
        Ok(out)
    }

    /// Navigator outline under a target (`depth` levels), to diagnose `open_panel` in live tests.
    pub fn navigator_outline(&self, p: ProjectId, target: &str, depth: usize) -> VijeoResult<Vec<String>> {
        self.get(p)?.with_ui("Navigator", |u| u.navigator_outline(target, depth))
    }

    /// Raw object clipboard payload (compound file) after Select All + Copy on `panel`, unparsed:
    /// diagnostic helper for live tests and expanding the corpus. Saves and restores clipboard text
    /// like `panel_objects`.
    #[doc(hidden)]
    pub fn copy_panel_raw(&self, p: ProjectId, target: &str, panel: &str) -> VijeoResult<Option<Vec<u8>>> {
        let (inst, t, found) = self.resolve_panel(p, target, panel, "panel")?;
        let path = panel_path(&found);
        let _one = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
        let mut backup = vijeo_ui::clipboard::TextBackup::take();
        let raw = inst.with_ui("copy panel objects", |u| u.copy_objects(&t, &path, false));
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
            let r = inst.with_ui("copy panel objects", |u| u.copy_objects(&t, &path, false));
            backup.restore();
            r
        };
        let objects = raw?.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()?.map(|c| panel_ops::to_objects(&c)).unwrap_or_default();
        let mut notes = Vec::new();
        if objects.is_empty() {
            notes.push("the panel has no objects".into());
        }
        Ok(PanelObjectsResult { target: t, panel: found.path, count: panel_ops::count(&objects), objects, notes })
    }

    fn edit(&self, req: &PanelEditRequest) -> VijeoResult<PanelChangeResult> {
        self.require(Capability::PanelObjects)?;
        if req.operations.is_empty() {
            return Err(VijeoError::invalid("operations", "no operations specified"));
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
        // Whether smart object properties are variables is only known after copying the panel: check
        // against TagDatabase (.SwxCF), without exporting .vxml.
        let known = if panel_ops::has_property_edits(&req.operations) { Some(self.swx_variable_names(&inst, &t)?) } else { None };
        let mut touched = false;
        let preflight_ctx = self.load_preflight_context(&inst, &t);
        let r = {
            let _one = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
            let mut backup = vijeo_ui::clipboard::TextBackup::take();
            let res = inst.with_ui("edit panel objects", |u| {
                // 1. Copy once, validate, and apply operations in memory (single apply).
                let orig_bytes = u.copy_objects(&t, &path, false)?.ok_or_else(|| VijeoError::invalid("panel", "the panel has no objects"))?;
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
                // 2. Cut everything and paste the edited Clip directly (no second apply/parse).
                touched = true;
                let cut = u.copy_objects(&t, &path, true)?;
                let rollback = cut.as_deref().unwrap_or(&orig_bytes);
                let pasted = u.paste_objects(&edited_cfb);
                // 3. Verify what remains; if the panel ended up empty, paste back the original.
                let after = u.copy_objects(&t, &path, false)?;
                let Some(after) = after.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()? else {
                    let _ = u.paste_objects(rollback);
                    return Err(pasted.err().unwrap_or_else(|| VijeoError::Internal("Vijeo did not paste the edited objects: restored the original panel contents".into())));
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
            inst.with_ui("save after panel edit", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        } else if applied && req.defer_save {
            inst.mark_needs_ui_sync();
        }
        let mut notes = Vec::new();
        if applied {
            notes.push("Vijeo renumbers ObjectIDs of panel objects when pasting".into());
            if req.defer_save {
                notes.push("defer_save=true: changes are not yet Ctrl+S saved in the working copy (save when finished with project_save or an edit without defer_save)".into());
            } else {
                notes.push("the project has unsaved changes not yet in the .vdz: call project_save to keep them".into());
            }
        }
        Ok(PanelChangeResult { target: t, panel: found.path, applied, changes, objects, warnings, notes })
    }

    fn insert(&self, req: &PanelInsertRequest) -> VijeoResult<PanelChangeResult> {
        self.require(Capability::PanelObjects)?;
        if req.items.is_empty() {
            return Err(VijeoError::invalid("items", "nothing to insert"));
        }
        let (inst, t, found) = self.resolve_panel(req.project, &req.target, &req.panel, "panel")?;
        let path = panel_path(&found);
        // Resolve everything that does not need Vijeo upfront: Toolchest parts and source panel paths.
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
                _ => return Err(VijeoError::invalid(&field, "specify `create`, `toolchest`, or `from_panel` and `object`")),
            };
            if item.create.is_none() && (item.width.is_some() || item.height.is_some()) {
                return Err(VijeoError::invalid(&field, "`width` and `height` are only valid with `create`"));
            }
            if item.toolchest.is_none() && !item.properties.is_empty() {
                return Err(VijeoError::invalid(&field, "`properties` is only valid with `toolchest` (for other smart objects, use panel_edit with set_properties)"));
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
            let res = inst.with_ui("insert objects into panel", |u| {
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
                        Source::Part(id, clip) => (clip.objects, clip.tags, format!("part {id}")),
                        Source::Panel(src_path, object) => {
                            if !copied.iter().any(|(p, _)| *p == src_path) {
                                let c = read_clip(u.copy_objects(&t, &src_path, false)?)?.ok_or_else(|| VijeoError::invalid(format!("{field}.from_panel"), "the panel has no objects"))?;
                                copied.push((src_path.clone(), c));
                            }
                            let c = &copied.iter().find(|(p, _)| *p == src_path).unwrap().1;
                            let at = c.resolve(&object).map_err(|e| VijeoError::invalid(format!("{field}.object"), e))?;
                            (vec![c.node(&at).clone()], c.tags.clone(), format!("\"{object}\" from {src_path}"))
                        }
                    };
                    let clip = panel_ops::prepare_insert(nodes, tags, item, &field)?;
                    let names: Vec<String> = clip.objects.iter().map(|n| n.name()).collect();
                    changes.push(Some(format!("{what} inserted as \"{}\" at ({}, {})", names.join(", "), item.x, item.y)));
                    slots.push(Some(clip));
                }
                // Existing objects in the panel (copied last so the destination panel stays active for pasting).
                let current = read_clip(u.copy_objects(&t, &path, false)?)?;
                let before = current.as_ref().map(|c| c.objects.len()).unwrap_or(0);
                let mut taken: Vec<String> = current.as_ref().map(|c| c.walk().into_iter().map(|(_, p)| p.rsplit('/').next().unwrap_or(&p).to_owned()).collect()).unwrap_or_default();
                for (i, item) in req.items.iter().enumerate() {
                    if slots[i].is_none() {
                        let field = format!("items[{i}]");
                        let clip = panel_ops::create_insert(item, &field, &lookup, &mut taken)?;
                        let o = &clip.objects[0];
                        changes[i] = Some(format!("new {} \"{}\" at ({}, {})", o.kind(), o.name(), item.x, item.y));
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
                // Batch into a single Paste when all clips share a compatible DetachedTagSet.
                if let Some(merged) = merge_clips(&prepared) {
                    u.paste_objects(&panel_ops::shifted(&merged, -PASTE_STEP, -PASTE_STEP)?.to_cfb().map_err(clip_error)?)?;
                } else {
                    // After a Copy, Vijeo shifts each Paste 5 px further than the previous one (+5, +10…): compensate.
                    for (i, clip) in prepared.iter().enumerate() {
                        let k = PASTE_STEP * (i as i32 + 1);
                        u.paste_objects(&panel_ops::shifted(clip, -k, -k)?.to_cfb().map_err(clip_error)?)?;
                    }
                }
                let want: Vec<objects::Node> = prepared.iter().flat_map(|c| c.objects.iter().cloned()).collect();
                let mut after = u.copy_objects(&t, &path, false)?.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()?.ok_or_else(|| VijeoError::Internal("panel has no objects after pasting".into()))?;
                let mut notes = Vec::new();
                if after.objects.len() >= before && !panel_ops::differences(&want, &after.objects[before..]).is_empty() {
                    // If anything is still misaligned: cut all, realign, and paste once (after a Cut, the
                    // first Paste is not shifted).
                    let cut = u.copy_objects(&t, &path, true)?.ok_or_else(|| VijeoError::Internal("Vijeo did not cut the panel objects".into()))?;
                    let mut fixed = objects::Clip::from_bytes(&cut).map_err(clip_error)?;
                    if panel_ops::realign(&mut fixed, before, &want)? {
                        notes.push("Vijeo shifted the pasted objects; they were realigned (by cutting and re-pasting the panel)".to_string());
                        let pasted = fixed.to_cfb().map_err(clip_error).and_then(|b| u.paste_objects(&b));
                        match u.copy_objects(&t, &path, false)?.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()? {
                            Some(c) => after = c,
                            None => {
                                u.paste_objects(&cut)?;
                                return Err(pasted.err().unwrap_or_else(|| VijeoError::Internal("Vijeo did not paste the realigned objects: restored previous panel contents".into())));
                            }
                        }
                        pasted?;
                    } else {
                        u.paste_objects(&cut)?;
                        after = u.copy_objects(&t, &path, false)?.map(|b| objects::Clip::from_bytes_fast(&b).map_err(clip_error)).transpose()?.unwrap_or(fixed);
                    }
                }
                let warnings = if after.objects.len() >= before { panel_ops::differences(&want, &after.objects[before..]) } else { vec!["the panel has fewer objects than before pasting".into()] };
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
            inst.with_ui("save after inserting objects", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        } else {
            inst.mark_needs_ui_sync();
        }
        if req.items.iter().any(|i| i.toolchest.is_some() && i.properties.is_empty()) {
            notes.push("Toolchest parts without `properties` arrive as if dragged in (smart objects have empty variables): panel_objects shows their properties and panel_edit set_properties updates them".into());
        }
        if req.items.iter().any(|i| !i.properties.is_empty()) {
            notes.push("property variables are bound by name on paste: project_build confirms the smart object compiles".into());
        }
        if req.items.iter().any(|i| i.create.is_some()) {
            notes.push("new objects bind their variables by name on paste: project_build confirms everything compiles".into());
        }
        if req.defer_save {
            notes.push("defer_save=true: changes are not yet Ctrl+S saved in the working copy (save when finished with project_save or an edit without defer_save)".into());
        } else {
            notes.push("the project has unsaved changes not yet in the .vdz: call project_save to keep them".into());
        }
        Ok(PanelChangeResult { target: t, panel: found.path, applied: true, changes, objects, warnings, notes })
    }

    fn toolchest(&self, f: &ToolchestFilter) -> VijeoResult<ToolchestResult> {
        let idx = self.toolchest_index()?;
        let lib_f = f.library.as_deref().map(|s| s.trim().replace('/', "\\")).filter(|s| !s.is_empty());
        let text_f = f.text.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let mut notes = Vec::new();
        if lib_f.is_none() && text_f.is_none() {
            notes.push("specify `library` or `text` to list parts".into());
            return Ok(ToolchestResult { libraries: idx.libraries(), parts: Vec::new(), notes });
        }
        let res = idx.search(lib_f.as_deref(), text_f, MAX_TOOLCHEST_PARTS);
        if res.legacy > 0 {
            notes.push(format!("{} part(s) with a legacy format (Image Library and some templates) are omitted: they cannot be inserted", res.legacy));
        }
        if res.panels > 0 {
            notes.push(format!("{} part(s) are whole panels: omitted", res.panels));
        }
        if res.failed > 0 {
            notes.push(format!("{} part(s) could not be read", res.failed));
        }
        if res.total_matching > MAX_TOOLCHEST_PARTS {
            notes.push(format!("found {} parts: showing the first {MAX_TOOLCHEST_PARTS} (narrow with library or text)", res.total_matching));
        }
        Ok(ToolchestResult { libraries: Vec::new(), parts: res.parts, notes })
    }
}
