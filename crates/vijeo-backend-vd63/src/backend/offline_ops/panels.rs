//! Offline OfflinePanelOps implementation: screens, objects, reports, panel/folder/popup CRUD, and SVG/PNG rendering.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::Ordering;

use vijeo_core::*;

use crate::{actions, panel_ops, render, screens, swx, vdz, widgets};

use crate::backend::{check_vdz_input, Cfb, Vd63Backend};

use super::{check_vdz_or_swx_input, resolve_src_vdz_target_index, target_index};

impl OfflinePanelOps for Vd63Backend {
    fn file_screens(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<Vec<ScreenInfo>> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", vdz)?;
        screens_of(&mut self.swx_cache.open_vdz(vdz)?, target)
    }

    fn project_screens(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<Vec<ScreenInfo>> {
        self.project_screens_sync(p, target, false)
    }

    fn project_screens_sync(&self, p: ProjectId, target: Option<&str>, sync_from_ui: bool) -> VijeoResult<Vec<ScreenInfo>> {
        self.require(Capability::OfflinePanels)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_panel_list", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        screens_of(&mut self.swx_cache.open_swx(&inst.swx_path)?, target)
    }

    fn file_panel_objects(&self, vdz: &Path, target: Option<&str>, group: Option<&str>, panel: &str) -> VijeoResult<PanelObjectsResult> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        panel_objects_of(&mut cfb, target, group, panel)
    }

    fn project_panel_objects_sync(
        &self,
        p: ProjectId,
        target: Option<&str>,
        group: Option<&str>,
        panel: &str,
        sync_from_ui: bool,
    ) -> VijeoResult<PanelObjectsResult> {
        self.require(Capability::OfflinePanels)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_panel_objects", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        panel_objects_of(&mut cfb, target, group, panel)
    }

    fn file_panel_reports(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<Vec<PanelReport>> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", vdz)?;
        let mut cfb = self.swx_cache.open_vdz(vdz)?;
        panel_reports_of(&mut cfb, target)
    }

    fn project_panel_reports_sync(&self, p: ProjectId, target: Option<&str>, sync_from_ui: bool) -> VijeoResult<Vec<PanelReport>> {
        self.require(Capability::OfflinePanels)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_panel_report", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        panel_reports_of(&mut cfb, target)
    }

    fn vdz_panel_create(&self, req: &VdzPanelCreateRequest) -> VijeoResult<VdzPanelCreateResult> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let created = match req.kind {
            PanelKind::Base => screens::create_panel(&mut cfb, k, &req.name, req.folder.as_deref())
                .map_err(|e| VijeoError::invalid("name", e))?,
            PanelKind::Master => screens::create_master_panel(&mut cfb, k, &req.name, req.folder.as_deref())
                .map_err(|e| VijeoError::invalid("name", e))?,
            PanelKind::Popup => {
                if req.folder.as_deref().is_some_and(|f| !f.trim().is_empty()) {
                    return Err(VijeoError::invalid(
                        "folder",
                        "folder is only supported when creating base or master panels (not popup windows)",
                    ));
                }
                screens::create_popup_window(&mut cfb, k, &req.name)
                    .map_err(|e| VijeoError::invalid("name", e))?
            }
        };
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        let panel_path = if created.group == screens::BASE {
            format!("BP:\\{}", created.path)
        } else {
            created.path
        };
        Ok(VdzPanelCreateResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: created.group,
            panel_path,
            name: created.name,
            id: created.id,
            notes,
        })
    }

    fn vdz_panel_clone(&self, req: &VdzPanelCloneRequest) -> VijeoResult<VdzPanelCreateResult> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let created = clone_panel_dispatch(
            &mut cfb,
            k,
            req.group.as_deref(),
            &req.source_panel,
            &req.new_name,
            req.dest_folder.as_deref(),
            req.empty,
            req.panel_id,
            req.master_panel_id,
        )
        .map_err(|e| VijeoError::invalid("source_panel", e))?;
        notes.extend(screens::configure_clone(&mut cfb, &created, &req.panel_id_map, req.skip_on_open_scripts)
            .map_err(|e| VijeoError::invalid("source_panel", e))?);
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        let panel_path = if created.group == screens::BASE {
            format!("BP:\\{}", created.path)
        } else {
            created.path
        };
        Ok(VdzPanelCreateResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: created.group,
            panel_path,
            name: created.name,
            id: created.id,
            notes,
        })
    }

    fn vdz_panel_rename(&self, req: &VdzPanelRenameRequest) -> VijeoResult<VdzPanelRenameResult> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let popup_window = req.kind == Some(PanelKind::Popup) && !req.panel.contains('\\') && !req.panel.contains('/');
        let renamed = screens::rename_panel_with_kind(&mut cfb, k, req.group.as_deref(), popup_window, &req.panel, &req.new_name)
            .map_err(|e| VijeoError::invalid("panel", e))?;
        if renamed.group == screens::POPUP && !renamed.path.contains('\\') && !renamed.old_path.is_empty() {
            let script_hits = screens::popup_window_script_references(&mut cfb, k, &renamed.old_path);
            if !script_hits.is_empty() {
                notes.push(format!(
                    "warning: script(s) still reference old popup window Â«{}Â» (LPopupWindow, not rewritten): {}",
                    renamed.old_path,
                    script_hits.join("; ")
                ));
            }
        }
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("PanelID/WindowID does not change: actions that open the panel remain valid".into());
            true
        };
        Ok(VdzPanelRenameResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: renamed.group,
            old_path: renamed.old_path,
            panel_path: renamed.path,
            name: renamed.name,
            id: renamed.id,
            notes,
        })
    }

    fn vdz_panel_delete(&self, req: &VdzPanelDeleteRequest) -> VijeoResult<VdzPanelDeleteResult> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let deleted = screens::delete_panel(&mut cfb, k, req.group.as_deref(), &req.panel, req.force).map_err(|e| VijeoError::invalid("panel", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            if !deleted.dangling_references.is_empty() {
                notes.push("dangling references remain (dangling_references): project_build will report error 2010 for each".into());
            }
            true
        };
        Ok(VdzPanelDeleteResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: deleted.group,
            panel_path: deleted.path,
            name: deleted.name,
            id: deleted.id,
            dangling_references: deleted.dangling_references,
            notes,
        })
    }

    fn vdz_panel_folder_create(&self, req: &VdzPanelFolderCreateRequest) -> VijeoResult<VdzPanelFolderResult> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let created = screens::create_folder(&mut cfb, k, &req.folder).map_err(|e| VijeoError::invalid("folder", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            true
        };
        Ok(VdzPanelFolderResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: Some(screens::BASE.to_owned()),
            old_folder: None,
            folder: created.path,
            name: created.name,
            notes,
        })
    }

    fn vdz_panel_folder_rename(&self, req: &VdzPanelFolderRenameRequest) -> VijeoResult<VdzPanelFolderResult> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let renamed = screens::rename_folder(&mut cfb, k, req.group.as_deref(), &req.folder, &req.new_name)
            .map_err(|e| VijeoError::invalid("folder", e))?;
        let group = match req.group.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_lowercase).as_deref() {
            Some(g) if g.starts_with("master") => screens::MASTER,
            Some(g) if g.starts_with("popup") => screens::POPUP,
            _ => screens::BASE,
        };
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            true
        };
        Ok(VdzPanelFolderResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: Some(group.to_owned()),
            old_folder: Some(req.folder.trim().replace('/', "\\")),
            folder: renamed.path,
            name: renamed.name,
            notes,
        })
    }

    fn vdz_panel_edit(&self, req: &VdzPanelEditRequest) -> VijeoResult<VdzPanelEditResult> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", &req.path)?;
        if req.operations.is_empty() {
            return Err(VijeoError::invalid("operations", "no operations specified"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let res = panel_ops::edit_panel_offline_with_frame(
            &mut cfb,
            k,
            req.group.as_deref(),
            &req.panel,
            &req.operations,
            Some(&self.inst.frame_dir),
            req.dry_run,
        )
        .map_err(|e| VijeoError::invalid("operations", e))?;
        let written = if req.dry_run || !res.applied {
            if req.dry_run {
                notes.push("dry_run: nothing was written".into());
            }
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        notes.extend(res.notes);
        let panel_path = if res.screen.group == screens::BASE {
            format!("BP:\\{}", res.screen.path())
        } else {
            res.screen.path()
        };
        let objects = if req.return_objects { res.objects } else { Vec::new() };
        Ok(VdzPanelEditResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: res.screen.group.to_owned(),
            panel: panel_path,
            applied: res.applied,
            changes: res.changes,
            objects,
            warnings: res.warnings,
            notes,
        })
    }

    fn vdz_panel_insert(&self, req: &VdzPanelInsertRequest) -> VijeoResult<VdzPanelInsertResult> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", &req.path)?;
        if req.items.is_empty() {
            return Err(VijeoError::invalid("items", "nothing to insert"));
        }
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let res = insert_panel_items_offline(
            &mut cfb,
            k,
            req.group.as_deref(),
            &req.panel,
            &req.items,
            Some(&self.inst.frame_dir),
            req.dry_run,
        )?;
        let written = if req.dry_run || !res.applied {
            if req.dry_run {
                notes.push("dry_run: nothing was written".into());
            }
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        notes.extend(res.notes);
        let panel_path = if res.screen.group == screens::BASE {
            format!("BP:\\{}", res.screen.path())
        } else {
            res.screen.path()
        };
        let objects = if req.return_objects { res.objects } else { Vec::new() };
        Ok(VdzPanelInsertResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: res.screen.group.to_owned(),
            panel: panel_path,
            applied: res.applied,
            changes: res.changes,
            objects,
            warnings: res.warnings,
            notes,
        })
    }

    fn render_file_panel(&self, vdz: &Path, opts: &PanelRenderOptions) -> VijeoResult<VdzPanelRenderResult> {
        self.require(Capability::OfflineRender)?;
        check_vdz_or_swx_input("path", vdz)?;
        let mut cfb = self.open_vdz_or_swx(vdz)?;
        self.render_cfb_panel(&mut cfb, opts)
    }

    fn render_project_panel(&self, p: ProjectId, opts: &PanelRenderOptions, sync_from_ui: bool) -> VijeoResult<VdzPanelRenderResult> {
        self.require(Capability::OfflineRender)?;
        let inst = self.get(p)?;
        if sync_from_ui || inst.needs_ui_sync.load(Ordering::SeqCst) {
            inst.with_ui("vdz_panel_render", |u| u.save())?;
            inst.clear_needs_ui_sync();
            self.swx_cache.invalidate(&inst.swx_path);
        }
        let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
        self.render_cfb_panel(&mut cfb, opts)
    }

    fn vdz_popup_window_edit(&self, req: &VdzPopupWindowEditRequest) -> VijeoResult<VdzPopupWindowEditResult> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", &req.path)?;
        let (dest, _notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let mode = match &req.mode {
            Some(m) => Some(screens::PageListProps::parse_mode(m).map_err(|e| VijeoError::invalid("mode", e))?),
            None => None,
        };
        let window_style = match &req.window_style {
            Some(s) => Some(screens::PageListProps::parse_style(s).map_err(|e| VijeoError::invalid("window_style", e))?),
            None => None,
        };
        let changes_spec = screens::PopupWindowEditChanges {
            width: req.width,
            height: req.height,
            top: req.top,
            left: req.left,
            mode,
            always_on_top: req.always_on_top,
            window_style,
            lock_out_base_panel: req.lock_out_base_panel,
            description: req.description.clone(),
        };
        let edited = screens::edit_popup_window(&mut cfb, k, &req.window, &changes_spec, req.dry_run)
            .map_err(|e| VijeoError::invalid("window", e))?;
        let written = if req.dry_run || edited.changes.is_empty() {
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            true
        };
        Ok(VdzPopupWindowEditResult {
            path: dest,
            written,
            target: names[k].clone(),
            window_name: edited.window.name,
            window_id: edited.window.window_id,
            width: edited.window.width,
            height: edited.window.height,
            top: edited.window.top,
            left: edited.window.left,
            mode: screens::PageListProps::mode_name(edited.window.mode).to_owned(),
            always_on_top: edited.window.always_on_top,
            window_style: screens::PageListProps::style_name(edited.window.window_style).to_owned(),
            lock_out_base_panel: edited.window.lock_out_base_panel,
            description: edited.window.description,
            changes: edited.changes,
        })
    }

    fn vdz_panel_props_edit(&self, req: &VdzPanelPropsEditRequest) -> VijeoResult<VdzPanelPropsEditResult> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", &req.path)?;
        let is_read_only = req.back_color.is_none()
            && req.description.is_none()
            && req.security_group.is_none()
            && req.publish_to_webgate.is_none()
            && req.publish_to.is_none()
            && req.panel_id.is_none();
        let (dest, mut notes) = if is_read_only {
            (req.path.clone(), Vec::new())
        } else {
            self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?
        };
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        if is_read_only {
            let info = screens::read_panel_props(&mut cfb, k, req.group.as_deref(), &req.panel)
                .map_err(|e| VijeoError::invalid("panel", e))?;
            let panel_path = if info.group == screens::BASE {
                format!("BP:\\{}", info.path)
            } else {
                info.path
            };
            return Ok(VdzPanelPropsEditResult {
                path: dest,
                written: false,
                target: names[k].clone(),
                group: info.group,
                panel_path,
                name: info.name,
                panel_id: info.panel_id,
                back_color: info.back_color,
                description: info.description,
                security_group: info.security_group,
                publish_to: screens::publish_to_name(info.publish_to).to_owned(),
                publish_to_webgate: info.publish_to_webgate,
                master_panel_id: info.master_panel_id,
                changes: Vec::new(),
                notes,
            });
        }
        let changes_spec = build_panel_props_edit_changes(
            req.back_color.as_deref(),
            req.description.as_deref(),
            req.security_group.as_deref(),
            req.publish_to_webgate,
            req.publish_to.as_deref(),
            req.panel_id,
        )?;
        let edited = screens::edit_panel_props(&mut cfb, k, req.group.as_deref(), &req.panel, &changes_spec, req.dry_run)
            .map_err(|e| VijeoError::invalid("panel", e))?;
        let written = if req.dry_run || edited.changes.is_empty() {
            if req.dry_run {
                notes.push("dry_run: nothing was written".into());
            } else {
                notes.push("already had those values: nothing was written".into());
            }
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        let info = edited.panel;
        let panel_path = if info.group == screens::BASE {
            format!("BP:\\{}", info.path)
        } else {
            info.path
        };
        Ok(VdzPanelPropsEditResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: info.group,
            panel_path,
            name: info.name,
            panel_id: info.panel_id,
            back_color: info.back_color,
            description: info.description,
            security_group: info.security_group,
            publish_to: screens::publish_to_name(info.publish_to).to_owned(),
            publish_to_webgate: info.publish_to_webgate,
            master_panel_id: info.master_panel_id,
            changes: edited.changes,
            notes,
        })
    }

    fn vdz_panel_move(&self, req: &VdzPanelMoveRequest) -> VijeoResult<VdzPanelMoveResult> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let dest_folder = req.dest_folder.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let moved = screens::move_panel(&mut cfb, k, req.group.as_deref(), &req.panel, dest_folder)
            .map_err(|e| VijeoError::invalid("panel", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("PanelID does not change: actions that open the panel remain valid".into());
            true
        };
        let panel_path = if moved.group == screens::BASE {
            format!("BP:\\{}", moved.path)
        } else {
            moved.path
        };
        let old_path = if moved.group == screens::BASE {
            format!("BP:\\{}", moved.old_path)
        } else {
            moved.old_path
        };
        Ok(VdzPanelMoveResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: moved.group,
            old_path,
            panel_path,
            name: moved.name,
            id: moved.id,
            notes,
        })
    }

    fn vdz_panel_folder_delete(&self, req: &VdzPanelFolderDeleteRequest) -> VijeoResult<VdzPanelFolderDeleteResult> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", &req.path)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let deleted = screens::delete_panel_folder(&mut cfb, k, req.group.as_deref(), &req.folder, req.recursive, req.force)
            .map_err(|e| VijeoError::invalid("folder", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            if !deleted.dangling_references.is_empty() {
                notes.push("dangling references remain (dangling_references): project_build will report error 2010 for each".into());
            }
            true
        };
        Ok(VdzPanelFolderDeleteResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: deleted.group,
            folder: deleted.path,
            name: deleted.name,
            deleted_panels: deleted.deleted_panels,
            deleted_subfolders: deleted.deleted_subfolders,
            dangling_references: deleted.dangling_references,
            notes,
        })
    }

    fn vdz_panel_import(&self, req: &VdzPanelImportRequest) -> VijeoResult<VdzPanelImportResult> {
        self.require(Capability::OfflinePanels)?;
        check_vdz_input("path", &req.path)?;
        check_vdz_or_swx_input("from_vdz", &req.from_vdz)?;
        let (dest, mut notes) = self.prepare_vdz_write(&req.path, req.save_as.as_deref(), req.overwrite)?;
        let mut cfb = self.swx_cache.open_vdz(&req.path)?;
        let names = swx::target_names(&mut cfb).unwrap_or_default();
        let k = target_index(&names, req.target.as_deref())?;
        let src_k = resolve_src_vdz_target_index(&req.from_vdz, req.from_target.as_deref(), "from_target")?;
        let replacements: Vec<(String, String)> = req.replace.iter().map(|r| (r.old.clone(), r.new.clone())).collect();
        let opts = panel_ops::CrossVdzPanelImportOptions {
            src_vdz_path: &req.from_vdz,
            src_target_index: src_k,
            src_group: req.from_group.as_deref(),
            src_panel: &req.from_panel,
            dst_name: req.name.as_deref(),
            dst_folder: req.folder.as_deref(),
            replacements: &replacements,
            dry_run: req.dry_run,
        };
        let res = panel_ops::import_panel_from_vdz(&mut cfb, k, &opts)
            .map_err(|e| VijeoError::invalid("from_panel", e))?;
        let written = if req.dry_run {
            notes.push("dry_run: nothing was written".into());
            false
        } else {
            self.write_modified_vdz(&req.path, &dest, cfb)?;
            notes.push("build it with project_build (path) to verify that Vijeo accepts it".into());
            true
        };
        notes.extend(res.insert.notes);
        let panel_path = if res.created.group == screens::BASE {
            format!("BP:\\{}", res.created.path)
        } else {
            res.created.path
        };
        Ok(VdzPanelImportResult {
            path: dest,
            written,
            target: names[k].clone(),
            group: res.created.group,
            panel_path,
            name: res.created.name,
            id: res.created.id,
            objects_imported: res.insert.objects.len(),
            changes: res.insert.changes,
            warnings: res.insert.warnings,
            notes,
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::backend) fn clone_panel_dispatch(
    cfb: &mut Cfb,
    k: usize,
    group: Option<&str>,
    source_panel: &str,
    new_name: &str,
    dest_folder: Option<&str>,
    empty: bool,
    panel_id: Option<u32>,
    master_panel_id: Option<u32>,
) -> Result<screens::CreatedScreen, String> {
    let g = group.map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_lowercase);
    match g.as_deref() {
        None | Some("base") | Some("base panels") => {
            let created = screens::clone_panel_with_id(cfb, k, source_panel, new_name, dest_folder, empty, panel_id)?;
            if let Some(mid) = master_panel_id {
                let (mpm_path, mut mpm) = screens::MasterPanelManager::load(cfb, k)?;
                mpm.link(mid, created.id);
                mpm.save(cfb, &mpm_path)?;
            }
            Ok(created)
        }
        Some("master") | Some("master panels") => {
            let created = screens::clone_master_panel(cfb, k, source_panel, new_name, panel_id)?;
            if let Ok((mpm_path, mut mpm)) = screens::MasterPanelManager::load(cfb, k) {
                mpm.add_master_panel(created.id);
                mpm.save(cfb, &mpm_path)?;
            }
            Ok(created)
        }
        Some("popup") | Some("popup windows") => {
            let norm = source_panel.trim().replace('/', "\\");
            let norm = norm.trim_matches('\\');
            let (win_name, src_pnl) = if let Some((w, p)) = norm.rsplit_once('\\') {
                (w.to_owned(), p.to_owned())
            } else if let Some(df) = dest_folder.map(str::trim).filter(|s| !s.is_empty()) {
                (df.to_owned(), norm.to_owned())
            } else {
                let all = screens::list_screens(cfb, k, false);
                let found = screens::find_screen(&all, Some(screens::POPUP), norm)?;
                let (w, _) = found.window.clone().ok_or("source panel does not belong to a popup window")?;
                (w, found.name.clone())
            };
            screens::clone_popup_panel(cfb, k, &win_name, &src_pnl, new_name, panel_id)
        }
        Some(other) => Err(format!("invalid group \"{other}\" (use \"Base Panels\", \"Popup Windows\", or \"Master Panels\")")),
    }
}


fn panel_objects_of(cfb: &mut Cfb, target: Option<&str>, group: Option<&str>, panel: &str) -> VijeoResult<PanelObjectsResult> {
    let names = swx::target_names(cfb).unwrap_or_default();
    let k = target_index(&names, target)?;
    let res = screens::read_panel_objects(cfb, k, group, panel).map_err(|e| VijeoError::invalid("panel", e))?;
    let panel_path = if res.screen.group == screens::BASE {
        format!("BP:\\{}", res.screen.path())
    } else {
        res.screen.path()
    };
    let mut notes = Vec::new();
    if res.objects.is_empty() {
        notes.push("the panel has no objects".into());
    }
    Ok(PanelObjectsResult { target: names[k].clone(), panel: panel_path, count: res.count, objects: res.objects, notes })
}

pub(in crate::backend) fn build_panel_props_edit_changes(
    back_color: Option<&str>,
    description: Option<&str>,
    security_group: Option<&str>,
    publish_to_webgate: Option<bool>,
    publish_to: Option<&str>,
    panel_id: Option<u32>,
) -> VijeoResult<screens::PanelPropsEditChanges> {
    let parsed_color = match back_color {
        Some(raw) => Some(screens::parse_rrggbb_to_colorref(raw).map_err(|e| VijeoError::invalid("back_color", e))?),
        None => None,
    };
    let parsed_pub = match publish_to {
        Some(raw) => Some(screens::parse_publish_to(raw).map_err(|e| VijeoError::invalid("publish_to", e))?),
        None => None,
    };
    Ok(screens::PanelPropsEditChanges {
        back_color: parsed_color,
        description: description.map(str::to_owned),
        security_group: security_group.map(str::to_owned),
        publish_to_webgate,
        publish_to: parsed_pub,
        panel_id,
    })
}


pub(in crate::backend) fn insert_panel_items_offline(
    cfb: &mut Cfb,
    k: usize,
    group: Option<&str>,
    panel: &str,
    items: &[PanelInsertItem],
    frame_dir: Option<&Path>,
    dry_run: bool,
) -> VijeoResult<panel_ops::OfflinePanelInsertResult> {
    let has_media_or_cross = items.iter().any(|it| {
        it.image_path.is_some()
            || it.from_vdz.is_some()
            || it.toolchest_part.is_some()
            || it.create.as_ref().is_some_and(|c| matches!(c, NewObject::MessageDisplay { .. } | NewObject::ImageDisplay { .. }))
    });
    if !has_media_or_cross {
        return panel_ops::insert_panel_offline(cfb, k, group, panel, items, frame_dir, dry_run)
            .map_err(|e| VijeoError::invalid("items", e));
    }

    let mut all_changes = Vec::new();
    let mut all_warnings = Vec::new();
    let mut all_notes = Vec::new();
    let mut last_screen = None;
    let mut last_objects = Vec::new();

    // When `dry_run` is true and there are multiple items, execute on the caller's disposable
    // in-memory CFB copy so name collisions and combined object lists are accurately validated
    // across items; the caller never writes to disk on `dry_run`.
    let step_dry_run = dry_run && items.len() == 1;

    for (i, item) in items.iter().enumerate() {
        let field = format!("items[{i}]");
        let res = if let Some(mut spec) = item.create.as_ref().and_then(widgets::build::native_list_spec_from_new_object) {
            if item.image_path.is_some()
                || item.toolchest.is_some()
                || item.toolchest_part.is_some()
                || item.from_panel.is_some()
                || item.from_vdz.is_some()
                || item.object.is_some()
                || !item.objects.is_empty()
            {
                return Err(VijeoError::invalid(
                    &field,
                    "`create` (message_display/image_display) cannot be combined with `image_path`, `toolchest`, `toolchest_part`, `from_panel`, or `from_vdz`",
                ));
            }
            if !item.properties.is_empty() || !item.replace.is_empty() {
                return Err(VijeoError::invalid(&field, "`properties` and `replace` do not apply with `create`"));
            }
            if spec.visibility.is_none() {
                spec.visibility = item.visibility.clone();
            }
            let nl = panel_ops::OfflineNativeListInsert {
                spec,
                x: item.x,
                y: item.y,
                width: item.width,
                height: item.height,
                name: item.name.clone(),
            };
            panel_ops::insert_native_lists_offline(cfb, k, group, panel, &[nl], step_dry_run)
                .map_err(|e| VijeoError::invalid(&field, e))?
        } else if let Some(img_path) = &item.image_path {
            if item.create.is_some()
                || item.toolchest.is_some()
                || item.toolchest_part.is_some()
                || item.from_panel.is_some()
                || item.from_vdz.is_some()
                || item.object.is_some()
                || !item.objects.is_empty()
            {
                return Err(VijeoError::invalid(
                    &field,
                    "`image_path` cannot be combined with `create`, `toolchest`, `toolchest_part`, `from_panel`, or `from_vdz`",
                ));
            }
            if !item.properties.is_empty() || !item.replace.is_empty() {
                return Err(VijeoError::invalid(&field, "`properties` and `replace` do not apply with `image_path`"));
            }
            if !img_path.is_file() {
                return Err(VijeoError::invalid(
                    format!("{field}.image_path"),
                    format!("image file does not exist: {}", img_path.display()),
                ));
            }
            panel_ops::insert_image_offline(
                cfb,
                k,
                group,
                panel,
                img_path,
                item.name.as_deref(),
                item.x,
                item.y,
                item.width,
                item.height,
                step_dry_run,
            )
            .map_err(|e| VijeoError::invalid(&field, e))?
        } else if let Some(src_vdz) = &item.from_vdz {
            if item.create.is_some() || item.toolchest.is_some() || item.toolchest_part.is_some() {
                return Err(VijeoError::invalid(
                    &field,
                    "`from_vdz` cannot be combined with `create`, `toolchest`, or `toolchest_part`",
                ));
            }
            if item.width.is_some() || item.height.is_some() {
                return Err(VijeoError::invalid(&field, "`width` and `height` do not apply with `from_vdz`"));
            }
            if !item.properties.is_empty() {
                return Err(VijeoError::invalid(&field, "`properties` does not apply with `from_vdz`"));
            }
            check_vdz_or_swx_input(&format!("{field}.from_vdz"), src_vdz)?;
            let src_panel = item
                .from_panel
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| VijeoError::invalid(format!("{field}.from_panel"), "`from_panel` is required with `from_vdz`"))?;
            let src_k = resolve_src_vdz_target_index(src_vdz, item.from_vdz_target.as_deref(), &format!("{field}.from_vdz_target"))?;
            let mut obj_paths: Vec<String> = Vec::new();
            if let Some(o) = item.object.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                obj_paths.push(o.to_owned());
            }
            for o in &item.objects {
                let t = o.trim();
                if !t.is_empty() {
                    obj_paths.push(t.to_owned());
                }
            }
            let replacements: Vec<(String, String)> = item.replace.iter().map(|r| (r.old.clone(), r.new.clone())).collect();
            let offset = (item.x != 0 || item.y != 0).then_some((item.x, item.y));
            let opts = panel_ops::CrossVdzCopyOptions {
                src_vdz_path: src_vdz,
                src_target_index: src_k,
                src_group: item.from_vdz_group.as_deref(),
                src_panel,
                object_paths: &obj_paths,
                replacements: &replacements,
                offset,
                dry_run: step_dry_run,
            };
            panel_ops::copy_objects_from_vdz(cfb, k, group, panel, &opts).map_err(|e| VijeoError::invalid(&field, e))?
        } else if let Some(tc_query) = &item.toolchest_part {
            if item.create.is_some()
                || item.image_path.is_some()
                || item.toolchest.is_some()
                || item.from_panel.is_some()
                || item.from_vdz.is_some()
                || item.object.is_some()
                || !item.objects.is_empty()
            {
                return Err(VijeoError::invalid(
                    &field,
                    "`toolchest_part` cannot be combined with `create`, `image_path`, `toolchest`, `from_panel`, or `from_vdz`",
                ));
            }
            let fd = frame_dir.filter(|p| !p.as_os_str().is_empty());
            let roots = crate::backend::p2_ops::resolve_toolchest_roots(&[], fd);
            let part_path = crate::backend::p2_ops::resolve_toolchest_part(&roots, tc_query, &format!("{field}.toolchest_part"))?;
            let bindings = crate::backend::p2_ops::merge_toolchest_bindings(&item.properties, &item.bindings);
            let opts = panel_ops::ToolchestInsertOptions {
                part_path: &part_path,
                x: item.x,
                y: item.y,
                width: item.width,
                height: item.height,
                name: item.name.as_deref(),
                bindings: &bindings,
                dry_run: step_dry_run,
            };
            panel_ops::insert_toolchest_part_offline(cfb, k, group, panel, &opts)
                .map_err(|e| VijeoError::invalid(&field, e.to_string()))?
        } else {
            panel_ops::insert_panel_offline(cfb, k, group, panel, std::slice::from_ref(item), frame_dir, step_dry_run)
                .map_err(|e| VijeoError::invalid(&field, e))?
        };
        all_changes.extend(res.changes);
        all_warnings.extend(res.warnings);
        all_notes.extend(res.notes);
        last_screen = Some(res.screen);
        last_objects = res.objects;
    }

    let screen = last_screen.ok_or_else(|| VijeoError::invalid("items", "nothing to insert"))?;
    Ok(panel_ops::OfflinePanelInsertResult {
        screen,
        applied: !dry_run,
        changes: all_changes,
        objects: last_objects,
        warnings: all_warnings,
        notes: all_notes,
    })
}


impl Vd63Backend {
    fn render_cfb_panel(&self, cfb: &mut Cfb, opts: &PanelRenderOptions) -> VijeoResult<VdzPanelRenderResult> {
        let save_dest = match &opts.save_svg {
            Some(p) => Some(self.validate_safe_output_path("save_svg", p, Some("svg"), opts.overwrite)?),
            None => None,
        };
        let png_dest = match &opts.save_png {
            Some(p) => Some(self.validate_safe_output_path("save_png", p, Some("png"), opts.overwrite)?),
            None => None,
        };
        let names = swx::target_names(cfb).unwrap_or_default();
        let k = target_index(&names, opts.target.as_deref())?;
        let ropts = render::RenderOptions {
            width: opts.width,
            height: opts.height,
            show_labels: opts.show_labels,
            show_variables: opts.show_variables,
            show_grid: opts.show_grid,
            highlight_issues: opts.highlight_issues,
        };
        let rendered = render::render_panel_svg(cfb, k, opts.group.as_deref(), &opts.panel, self.catalog.get().ok(), &ropts)
            .map_err(|e| VijeoError::invalid("panel", e))?;
        let svg_bytes = rendered.svg.len();
        if let Some(dest) = &save_dest {
            Self::write_atomic_bytes(dest, rendered.svg.as_bytes())?;
        }
        let png_base64 = if png_dest.is_some() || opts.include_image {
            let png_bytes = crate::render_png::svg_to_png(&rendered.svg)
                .map_err(|e| VijeoError::Internal(format!("failed to rasterize PNG: {e}")))?;
            if let Some(dest) = &png_dest {
                Self::write_atomic_bytes(dest, &png_bytes)?;
            }
            opts.include_image
                .then(|| crate::render_png::encode_png_base64(&png_bytes))
        } else {
            None
        };
        let include_svg = opts
            .include_svg
            .unwrap_or(save_dest.is_none() && png_dest.is_none() && !opts.include_image);
        let layout_issues = rendered
            .layout_issues
            .into_iter()
            .map(|i| LayoutIssue { kind: i.kind, object: i.object, detail: i.detail })
            .collect();
        Ok(VdzPanelRenderResult {
            target: rendered.target,
            group: rendered.group,
            panel: rendered.panel,
            width: rendered.width,
            height: rendered.height,
            object_count: rendered.object_count,
            svg_bytes,
            saved_path: save_dest,
            png_path: png_dest,
            svg: include_svg.then_some(rendered.svg),
            png_base64,
            layout_issues,
        })
    }

}

pub(in crate::backend) fn screens_of(cfb: &mut Cfb, target: Option<&str>) -> VijeoResult<Vec<ScreenInfo>> {
    let names = swx::target_names(cfb).unwrap_or_default();
    let wanted: Vec<usize> = match target {
        Some(t) => vec![target_index(&names, Some(t))?],
        None => (0..names.len()).collect(),
    };
    let mut out = Vec::new();
    for k in wanted {
        for s in screens::list_screens(cfb, k, true) {
            out.push(ScreenInfo {
                target: names[k].clone(),
                group: s.group.to_owned(),
                path: s.path(),
                name: s.name.clone(),
                number: s.id,
                panel_ref: (s.group == screens::BASE).then(|| format!("BP:\\{}", s.path())),
                window_number: s.window.as_ref().map(|w| w.1),
                window: s.window.map(|w| w.0),
                window_width: s.window_width,
                window_height: s.window_height,
                objects: s.objects,
            });
        }
    }
    Ok(out)
}

pub(in crate::backend) fn panel_reports_of(cfb: &mut Cfb, target: Option<&str>) -> VijeoResult<Vec<PanelReport>> {
    let names = swx::target_names(cfb).unwrap_or_default();
    let wanted: Vec<usize> = match target {
        Some(t) => vec![target_index(&names, Some(t))?],
        None => (0..names.len()).collect(),
    };
    let mut out = Vec::new();
    for k in wanted {
        let streams: BTreeMap<String, Vec<u8>> = vdz::target_streams_matching(cfb, k, |p| {
            let in_screens = p.contains("/WindowList/") || p.contains("/PopupWindowList/");
            if !in_screens {
                return false;
            }
            let name = p.rsplit('/').next().unwrap_or("");
            matches!(name, "WindowList" | "FolderList" | "WindowEditorProperties" | "WindowObject" | "PopupWindows" | "PageListProperties" | "ActionsManagerStream")
        })
        .into_iter()
        .collect();
        out.extend(actions::panel_reports(&streams, &names[k]));
    }
    Ok(out)
}
