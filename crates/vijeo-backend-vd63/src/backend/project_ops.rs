//! Project lifecycle, target management, build, and catalog operations for `Vd63Backend`.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use vijeo_core::*;

use crate::ui_project::{self, NewEquipment, UiProject};
use crate::{drivers, probe, screens, swx, validate, vxml};

use super::{build_result, check_vdz_input, select_target, temp_dir, Instance, Vd63Backend};

impl Vd63Backend {
    /// Probes a model: creates a project with it if none is open (`project`), or adds a target and
    /// deletes it. On a non-model error, the project is discarded as it may be left in a partial state.
    fn probe_one(&self, project: &mut Option<Arc<Instance>>, m: &ModelInfo) -> ModelProbe {
        const PROJECT: &str = "MCP_PROBE";
        const BASE: &str = "Base";
        const TRIAL: &str = "Trial";
        let resolved = ResolvedModel { model: m.clone(), hmi_type: m.hmi_type.clone() };
        let t0 = Instant::now();
        let r = match project.clone() {
            None => self.launch_new(PROJECT, BASE, &resolved).map(|inst| *project = Some(inst)),
            Some(inst) => self.add_resolved(&inst, TRIAL, &resolved).map(|_| {
                // If it cannot be deleted, the model was still created: just discard the project.
                if let Err(e) = inst.with_ui("delete trial target", |u| u.delete_target(TRIAL)) {
                    tracing::warn!(model = %m.internal_name, "failed to delete trial target: {e}");
                    self.discard(&inst);
                    *project = None;
                }
                
            }),
        };
        let (outcome, detail) = match r {
            Ok(()) => (ProbeOutcome::Created, None),
            // Vijeo does not offer the model, creates another one, or rejects it with a warning.
            Err(e @ (VijeoError::InvalidArgument { .. } | VijeoError::ModalDialog { .. })) => {
                if matches!(e, VijeoError::ModalDialog { .. }) {
                    self.drop_probe_project(project);
                }
                (ProbeOutcome::Rejected, Some(e.to_string()))
            }
            Err(e) => {
                self.drop_probe_project(project);
                (ProbeOutcome::Failed, Some(e.to_string()))
            }
        };
        ModelProbe { internal_name: m.internal_name.clone(), hmi_type: m.hmi_type.clone(), outcome, detail, duration_ms: t0.elapsed().as_millis() as u64 }
    }

    fn drop_probe_project(&self, project: &mut Option<Arc<Instance>>) {
        if let Some(inst) = project.take() {
            self.discard(&inst);
        }
    }

    fn build_open(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<BuildResult> {
        self.require(Capability::Build)?;
        let inst = self.get(p)?;
        if let Some(t) = target {
            select_target(self.targets_of(&inst)?, Some(t))?;
        }
        let t0 = Instant::now();
        report_progress(1, 2, "Building in Vijeo-Designer...");
        // Build All: per-target messages are separated by their section in the output.
        let lines = inst.with_ui("Build All", |u| u.build())?;
        report_progress(2, 2, "Build complete");
        Ok(build_result(&lines, target, t0.elapsed().as_millis() as u64, Vec::new()))
    }
}

impl ProjectOps for Vd63Backend {
    fn new_project(&self, name: &str, save_as: &Path, overwrite: bool, target: &str, model: &ModelSelector) -> VijeoResult<ProjectInfo> {
        self.require(Capability::ProjectLifecycle)?;
        self.require(Capability::TargetManage)?;
        validate::name("name", name)?;
        validate::name("target.name", target)?;
        let dest = validate::vdz_path("save_as", save_as, &self.protected)?;
        if dest.exists() && !overwrite {
            return Err(VijeoError::invalid("save_as", format!("{} already exists (use overwrite=true to replace it)", dest.display())));
        }
        if !dest.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid("save_as", "destination directory does not exist"));
        }
        let resolved = self.catalog_ref()?.resolve(model)?;
        report_progress(1, 3, "Creating project in Vijeo-Designer...");
        let inst = self.launch_new(name, target, &resolved)?;
        report_progress(2, 3, "Packaging .vdz...");
        let finish = (|| {
            inst.with_ui("project_save", |u| u.package(&dest, name))?;
            self.swx_cache.invalidate(&dest);
            *inst.path.lock().unwrap_or_else(|e| e.into_inner()) = Some(dest.clone());
            Ok(())
        })();
        if let Err(e) = finish {
            self.discard(&inst);
            return Err(e);
        }
        report_progress(3, 3, "Project created");
        let mut info = self.info_of(&inst)?;
        info.notes = saved_notes(&dest, name);
        info.notes.push(
            "remains open in the MCP (temporary working copy Vijeo-Manager\\MCP_TMP_*, which appears under that name in Vijeo's list and is deleted on project_close)".into(),
        );
        Ok(info)
    }

    fn open(&self, vdz: &Path) -> VijeoResult<ProjectInfo> {
        self.require(Capability::ProjectLifecycle)?;
        let path = validate::vdz_path("path", vdz, &self.protected)?;
        if !path.is_file() {
            return Err(VijeoError::invalid("path", format!("{} does not exist", path.display())));
        }
        let name = swx::project_name(&path)?;
        report_progress(1, 3, "Opening project in Vijeo-Designer...");
        let (frame, ws, src, ui_profile) = (self.inst.frame_dir.clone(), self.workspace.clone(), path.clone(), &self.profile.ui);
        let inst = self.launch(Some(path), name, |work, temp, t| UiProject::open(&frame, &ws, &src, work, temp, t, ui_profile))?;
        report_progress(2, 3, "Reading project targets...");
        let mut info = self.info_of(&inst)?;
        info.notes = inst.with_ui("project_open", |u| Ok(u.notes().to_vec()))?;
        report_progress(3, 3, "Project opened");
        Ok(info)
    }

    fn save(&self, p: ProjectId, to: Option<&Path>, overwrite: bool) -> VijeoResult<ProjectInfo> {
        self.require(Capability::ProjectLifecycle)?;
        let inst = self.get(p)?;
        let current = inst.path();
        let dest = match to {
            Some(t) => {
                let d = validate::vdz_path("save_as", t, &self.protected)?;
                let same = current.as_deref().is_some_and(|c| c.to_string_lossy().eq_ignore_ascii_case(&d.to_string_lossy()));
                if d.exists() && !same && !overwrite {
                    return Err(VijeoError::invalid("save_as", format!("{} already exists (use overwrite=true to replace it)", d.display())));
                }
                d
            }
            None => current.ok_or_else(|| VijeoError::invalid("save_as", "project has no path yet: specify save_as"))?,
        };
        // Re-validate in case the current path came from another configuration.
        validate::vdz_path("save_as", &dest, &self.protected)?;
        if !dest.parent().is_some_and(Path::is_dir) {
            return Err(VijeoError::invalid("save_as", format!("parent directory of {} does not exist", dest.display())));
        }
        let name = inst.name();
        report_progress(1, 2, "Saving and packaging .vdz...");
        inst.with_ui("project_save", |u| {
            // Anything the user edited manually in the Vijeo window is also saved.
            u.save()?;
            u.package(&dest, &name)
        })?;
        inst.clear_needs_ui_sync();
        self.swx_cache.invalidate(&inst.swx_path);
        self.swx_cache.invalidate(&dest);
        let notes = saved_notes(&dest, &name);
        *inst.path.lock().unwrap_or_else(|e| e.into_inner()) = Some(dest);
        inst.unsaved.store(false, Ordering::SeqCst);
        let mut info = self.info_of(&inst)?;
        info.notes = notes;
        report_progress(2, 2, "Project saved");
        Ok(info)
    }

    fn close(&self, p: ProjectId, discard: bool) -> VijeoResult<()> {
        let inst = self.get(p)?;
        // Only tracks changes made through the MCP: manual edits in the Vijeo window are not detected.
        if !discard && inst.unsaved.load(Ordering::SeqCst) {
            return Err(VijeoError::Refused("the project has unsaved changes: save it with project_save or close with discard=true".into()));
        }
        self.discard(&inst);
        Ok(())
    }

    fn info(&self, p: ProjectId) -> VijeoResult<ProjectInfo> {
        let inst = self.get(p)?;
        self.info_of(&inst)
    }

    fn list(&self) -> Vec<ProjectSummary> {
        self.pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map
            .values()
            .map(|i| ProjectSummary { id: i.id, name: i.name(), path: i.path(), pid: Some(i.pid) })
            .collect()
    }

    fn rename(&self, p: ProjectId, name: &str) -> VijeoResult<ProjectInfo> {
        self.require(Capability::ProjectLifecycle)?;
        validate::name("name", name)?;
        let inst = self.get(p)?;
        // The project name only exists inside the .vdz (the .SwxCF entry): applied on save.
        if inst.name() != name {
            *inst.name.lock().unwrap_or_else(|e| e.into_inner()) = name.to_owned();
            inst.mark_unsaved();
        }
        self.info_of(&inst)
    }

    fn show_in_vijeo(&self, path: Option<&Path>, project: Option<ProjectId>) -> VijeoResult<ShownProject> {
        self.require(Capability::ProjectLifecycle)?;
        let mut notes = Vec::new();
        let (field, vdz) = match (path, project) {
            (Some(p), None) => ("path", p.to_path_buf()),
            (None, Some(id)) => {
                let inst = self.get(id)?;
                let p = inst.path().ok_or_else(|| VijeoError::invalid("project", "project has no .vdz yet: save it with project_save"))?;
                if inst.unsaved.load(Ordering::SeqCst) {
                    notes.push("the project has unsaved MCP changes that are not in the .vdz (call project_save first to see them)".to_owned());
                }
                ("project", p)
            }
            _ => return Err(VijeoError::invalid("path", "specify either path (a .vdz) or project (an open project), not both")),
        };
        let vdz = validate::vdz_path(field, &vdz, &self.protected)?;
        if !vdz.is_file() {
            return Err(VijeoError::invalid(field, format!("{} does not exist", vdz.display())));
        }
        let name = swx::project_name(&vdz)?;
        if self.workspace.join(&name).exists() {
            return Err(VijeoError::Refused(format!(
                "Vijeo already has a project \"{name}\" in its list (Vijeo-Manager): importing this one would prompt to replace it. \
                 Open it from Vijeo if it is the same project, or rename it (project_open + project_rename + project_save) and try again"
            )));
        }
        let exe = self.inst.frame_dir.join("Vijeo-Frame.exe");
        let pid = vijeo_ui::process::launch_detached(&exe, &[std::ffi::OsStr::new("/Import"), vdz.as_os_str()])?;
        notes.insert(0, format!("Vijeo imports the project into its project list as \"{name}\" and opens it in a new window owned by the user: the MCP does not control or close it"));
        notes.push("changes saved in that window stay in Vijeo's project list (Vijeo-Manager), not in the .vdz".to_owned());
        Ok(ShownProject { path: vdz, name, pid, notes })
    }
}

/// Notes for a newly saved `.vdz` project: where it lives and that Vijeo does not list it until opened.
fn saved_notes(dest: &Path, name: &str) -> Vec<String> {
    vec![format!(
        "project \"{name}\" is saved at {}: Vijeo does not show it in its project list (Vijeo-Manager) until that .vdz is opened; \
         project_show_in_vijeo opens it in Vijeo for the user",
        dest.display()
    )]
}

impl TargetOps for Vd63Backend {
    fn list(&self, p: ProjectId) -> VijeoResult<Vec<TargetInfo>> {
        self.require(Capability::TargetManage)?;
        let inst = self.get(p)?;
        Ok(self.targets_of(&inst)?.iter().map(|t| self.target_info(t)).collect())
    }

    fn add(&self, p: ProjectId, name: &str, model: &ModelSelector) -> VijeoResult<TargetInfo> {
        self.require(Capability::TargetManage)?;
        validate::name("name", name)?;
        let resolved = self.catalog_ref()?.resolve(model)?;
        let inst = self.get(p)?;
        self.add_resolved(&inst, name, &resolved)
    }

    fn delete(&self, p: ProjectId, target: &str) -> VijeoResult<()> {
        self.require(Capability::TargetManage)?;
        let inst = self.get(p)?;
        let t = select_target(self.targets_of(&inst)?, Some(target))?.remove(0);
        inst.with_ui("Delete Target", |u| u.delete_target(&t.name))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        Ok(())
    }

    fn rename(&self, p: ProjectId, target: &str, new_name: &str) -> VijeoResult<TargetInfo> {
        self.require(Capability::TargetManage)?;
        validate::name("new_name", new_name)?;
        let inst = self.get(p)?;
        let targets = self.targets_of(&inst)?;
        let old = select_target(targets.clone(), Some(target))?.remove(0);
        if old.name == new_name {
            return Ok(self.target_info(&old));
        }
        if targets.iter().any(|x| x.name != old.name && x.name.eq_ignore_ascii_case(new_name)) {
            return Err(VijeoError::invalid("new_name", format!("a target named \"{new_name}\" already exists")));
        }
        let got = inst.with_ui("Rename Target", |u| u.rename_target(&old.name, new_name))?;
        self.swx_cache.invalidate(&inst.swx_path);
        if got != new_name {
            return Err(VijeoError::invalid("new_name", format!("Vijeo kept the name \"{got}\" instead of \"{new_name}\"")));
        }
        inst.mark_unsaved();
        let t = select_target(self.targets_of(&inst)?, Some(new_name))?.remove(0);
        Ok(self.target_info(&t))
    }

    fn open_panel(&self, p: ProjectId, target: &str, panel: &str) -> VijeoResult<PanelRef> {
        self.open_panel_in_group(p, target, None, panel)
    }

    fn open_panel_in_group(&self, p: ProjectId, target: &str, group: Option<&str>, panel: &str) -> VijeoResult<PanelRef> {
        self.require(Capability::PanelOpen)?;
        let (inst, t, found) = self.resolve_panel_in_group(p, target, group, panel, "panel")?;
        inst.with_ui("open panel", |u| u.open_panel_target(&t, &found.target))?;
        Ok(found.panel_ref)
    }

    fn create_panel(&self, p: ProjectId, target: &str, kind: PanelKind, name: Option<&str>) -> VijeoResult<CreatedPanel> {
        self.require(Capability::PanelCreate)?;
        if kind == PanelKind::Master {
            return Err(VijeoError::invalid(
                "kind",
                "creating master panels is supported in offline mode (pass `path` instead of `project`)",
            ));
        }
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        if let Some(n) = name {
            validate::identifier("name", n)?;
        }
        let inst = self.get(p)?;
        let t = select_target(self.targets_of(&inst)?, Some(target))?.remove(0).name;
        let popup = kind == PanelKind::Popup;
        if let Some(n) = name {
            let (_, existing) = self.swx_screens_of_target(&inst, &t)?;
            if let Some(s) = existing.iter().find(|s| s.popup == popup && s.name.eq_ignore_ascii_case(n)) {
                return Err(VijeoError::invalid("name", format!("{} with that name already exists: {}", kind_label(kind), screen_path(kind, &s.path))));
            }
        }
        let (panel_id, got) = inst.with_ui("create panel", |u| u.new_panel(&t, name, popup))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        Ok(CreatedPanel { path: screen_path(kind, &got), name: got, panel_id })
    }

    fn add_equipment(&self, req: &EquipmentAddRequest) -> VijeoResult<EquipmentAddResult> {
        self.require(Capability::EquipmentAdd)?;
        let opt = |s: &Option<String>| s.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let (name, driver_name) = (opt(&req.name), opt(&req.driver_name));
        for (field, v) in [("name", &name), ("driver_name", &driver_name)] {
            if let Some(v) = v {
                validate::identifier(field, v)?;
            }
        }
        let driver = req.driver.trim();
        if driver.is_empty() {
            return Err(VijeoError::invalid("driver", "cannot be empty"));
        }
        let ip = match opt(&req.ip_address) {
            Some(s) => Some(s.parse::<std::net::Ipv4Addr>().map_err(|_| VijeoError::invalid("ip_address", format!("\"{s}\" is not a valid IPv4 address")))?.octets()),
            None => None,
        };
        let inst = self.get(req.project)?;
        let t = select_target(self.targets_of(&inst)?, Some(&req.target))?.remove(0);
        if let Some(n) = &name {
            if let Some(d) = t.drivers.iter().find(|d| d.equipment.iter().any(|e| e.name.eq_ignore_ascii_case(n))) {
                return Err(VijeoError::invalid("name", format!("equipment \"{n}\" already exists (driver \"{}\")", d.name)));
            }
        }
        let existing = t.drivers.iter().find(|d| d.name.eq_ignore_ascii_case(driver)).map(|d| d.name.clone());
        if let (Some(e), Some(_)) = (&existing, &driver_name) {
            return Err(VijeoError::invalid("driver_name", format!("\"{e}\" already exists: driver_name only applies when creating a new driver")));
        }
        if let Some(n) = &driver_name {
            if t.drivers.iter().any(|d| d.name.eq_ignore_ascii_case(n)) {
                return Err(VijeoError::invalid("driver_name", format!("driver \"{n}\" already exists")));
            }
        }
        let spec = NewEquipment {
            existing_driver: existing.clone(),
            manufacturer: opt(&req.manufacturer).unwrap_or_else(|| "Schneider Electric Industries SAS".into()),
            driver: driver.to_owned(),
            equipment_type: opt(&req.equipment_type),
            driver_name,
            name,
            ip,
            unit_id: req.unit_id,
        };
        let (drv, eq) = inst.with_ui("add equipment", |u| u.add_equipment(&t.name, &spec))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        let after = select_target(self.targets_of(&inst)?, Some(&t.name))?.remove(0);
        let config = after.drivers.into_iter().find(|d| d.name.eq_ignore_ascii_case(&drv)).ok_or_else(|| VijeoError::Internal(format!("driver \"{drv}\" does not appear in project configuration")))?;
        let mut notes = Vec::new();
        if existing.is_none() {
            notes.push("the new driver was created with its default settings (serial port, baud rate, etc.): change them in Vijeo if needed".into());
        }
        notes.push("the project has unsaved changes not yet in the .vdz: call project_save to keep them".into());
        Ok(EquipmentAddResult { target: t.name, created_driver: existing.is_none(), equipment: eq, driver: config, notes })
    }

    fn rename_panel(&self, p: ProjectId, target: &str, kind: PanelKind, panel: &str, new_name: &str) -> VijeoResult<RenamedPanel> {
        self.require(Capability::PanelManage)?;
        if kind == PanelKind::Master {
            return Err(VijeoError::invalid(
                "kind",
                "renaming master panels is supported in offline mode (pass `path` instead of `project`)",
            ));
        }
        let new = new_name.trim();
        validate::identifier("new_name", new)?;
        if kind == PanelKind::Popup && vijeo_core::validate::is_reserved_word(new) {
            return Err(VijeoError::invalid("new_name", format!("'{new}' is a Vijeo-Designer reserved word (Error 2003)")));
        }
        let inst = self.get(p)?;
        let t = select_target(self.targets_of(&inst)?, Some(target))?.remove(0).name;
        let (_, screens) = self.swx_screens_of_target(&inst, &t)?;
        let s = find_screen(&screens, kind, panel)?;
        if s.name == new {
            return Err(VijeoError::invalid("new_name", format!("\"{}\" already has that name", screen_path(kind, &s.path))));
        }
        if let Some(o) = screens.iter().find(|o| o.popup == s.popup && o.number != s.number && !o.name.is_empty() && o.name.eq_ignore_ascii_case(new)) {
            return Err(VijeoError::invalid("new_name", format!("{} with that name already exists: {}", kind_label(kind), screen_path(kind, &o.path))));
        }
        let got = inst.with_ui("rename screen", |u| u.rename_screen(&t, s.popup, &s.path, Some(s.number), new))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        let path = match s.path.rsplit_once('\\') {
            Some((folder, _)) => format!("{folder}\\{got}"),
            None => got.clone(),
        };
        let notes = vec![
            "actions that open the screen (change panel, open/close popup, initial panel) store its ID, which does not change, so they remain valid".into(),
            "the project has unsaved changes not yet in the .vdz: call project_save to keep them".into(),
        ];
        Ok(RenamedPanel { target: t, kind, old_path: screen_path(kind, &s.path), path: screen_path(kind, &path), name: got, id: s.number, notes })
    }

    fn delete_panel(&self, p: ProjectId, target: &str, kind: PanelKind, panel: &str, force: bool) -> VijeoResult<DeletedPanel> {
        self.require(Capability::PanelManage)?;
        if kind == PanelKind::Master {
            return Err(VijeoError::invalid(
                "kind",
                "deleting master panels is supported in offline mode (pass `path` instead of `project`)",
            ));
        }
        let inst = self.get(p)?;
        let t = select_target(self.targets_of(&inst)?, Some(target))?.remove(0).name;
        let (target_idx, screens) = self.swx_screens_of_target(&inst, &t)?;
        let s = find_screen(&screens, kind, panel)?;
        let path = screen_path(kind, &s.path);
        if !s.popup && screens.iter().filter(|o| !o.popup).count() == 1 {
            return Err(VijeoError::invalid("panel", format!("\"{path}\" is the only base panel in the target")));
        }
        let ids: Vec<u32> = s.panel_ids.iter().filter_map(|id| id.strip_prefix('P').and_then(|n| n.parse::<u32>().ok())).collect();
        let refs = {
            let mut cfb = self.swx_cache.open_swx(&inst.swx_path)?;
            screens::panel_id_references(&mut cfb, target_idx, &ids)
        };
        if !refs.is_empty() && !force {
            return Err(VijeoError::invalid(
                "panel",
                format!(
                    "\"{path}\" is referenced in {} place(s): {}. Update those references first, or delete with force: true to leave them dangling (project_build reports error 2010 \"invalid selection\" for each)",
                    refs.len(),
                    refs.join("; ")
                ),
            ));
        }
        inst.with_ui("delete screen", |u| u.delete_screen(&t, s.popup, &s.path, Some(s.number)))?;
        self.swx_cache.invalidate(&inst.swx_path);
        inst.mark_unsaved();
        let mut notes = Vec::new();
        if !refs.is_empty() {
            notes.push("dangling references remain (dangling_references): update them with panel_edit; project_build reports error 2010 \"invalid selection\" for each".into());
        }
        notes.push("scripts that switch screens by writing a panel number (_CurPanelID…) are not checked".into());
        notes.push("the project has unsaved changes not yet in the .vdz: call project_save to keep them".into());
        Ok(DeletedPanel { target: t, kind, path, dangling_references: refs, notes })
    }
}

/// Screen path as displayed by tools: `BP:\Folder\Panel`, `MP:\Folder\Panel`, or, for popups, `Folder\Window`.
pub(super) fn screen_path(kind: PanelKind, path: &str) -> String {
    match kind {
        PanelKind::Base => format!("BP:\\{path}"),
        PanelKind::Popup => path.to_owned(),
        PanelKind::Master => format!("MP:\\{path}"),
    }
}

fn kind_label(kind: PanelKind) -> &'static str {
    match kind {
        PanelKind::Base => "a base panel",
        PanelKind::Popup => "a popup window",
        PanelKind::Master => "a master panel",
    }
}

/// Finds a screen of `kind` by its path (`BP:\Folder\Panel`, `Folder\Panel`; for popups, window name, `W<number>`, `<number>`, or unique `""`)
/// or by its name if unique.
pub(super) fn find_screen(screens: &[vxml::Screen], kind: PanelKind, want: &str) -> VijeoResult<vxml::Screen> {
    let popup = kind == PanelKind::Popup;
    let mut w = want.trim();
    if !popup && w.len() >= 3 && w[..3].eq_ignore_ascii_case("BP:") {
        w = &w[3..];
    }
    let w = w.trim_matches('\\');
    let all: Vec<&vxml::Screen> = screens.iter().filter(|s| s.popup == popup).collect();
    if popup && w.is_empty() {
        let empty: Vec<&&vxml::Screen> = all.iter().filter(|s| s.name.trim().is_empty()).collect();
        return match empty.as_slice() {
            [s] => Ok((**s).clone()),
            [] => Err(VijeoError::invalid("panel", "no unnamed popup window exists in the target")),
            many => Err(VijeoError::invalid(
                "panel",
                format!(
                    "multiple unnamed popup windows exist; specify by WindowID: {}",
                    many.iter().map(|s| format!("W{}", s.number)).collect::<Vec<_>>().join(", ")
                ),
            )),
        };
    }
    if !w.is_empty() {
        let exact: Vec<&&vxml::Screen> = all.iter().filter(|s| s.path.eq_ignore_ascii_case(w)).collect();
        if exact.len() == 1 {
            return Ok((*exact[0]).clone());
        }
        let by_name: Vec<&&vxml::Screen> = all.iter().filter(|s| s.name.eq_ignore_ascii_case(w)).collect();
        if by_name.len() == 1 {
            return Ok((*by_name[0]).clone());
        }
        if by_name.len() > 1 {
            return Err(VijeoError::invalid(
                "panel",
                format!(
                    "\"{want}\" is ambiguous, specify the full path: {}",
                    by_name.iter().map(|s| screen_path(kind, &s.path)).collect::<Vec<_>>().join(", ")
                ),
            ));
        }
        if popup {
            let num_part = w.strip_prefix(['W', 'w']).unwrap_or(w);
            if !num_part.is_empty() && num_part.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(num) = num_part.parse::<u32>() {
                    let by_id: Vec<&&vxml::Screen> = all.iter().filter(|s| s.number == num).collect();
                    if by_id.len() == 1 {
                        return Ok((*by_id[0]).clone());
                    }
                }
            }
        }
    }
    if all.is_empty() {
        return Err(VijeoError::invalid("panel", format!("\"{want}\" is not {}: the target has none", kind_label(kind))));
    }
    let avail = all
        .iter()
        .map(|s| {
            if popup && s.path.is_empty() {
                format!("W{} (unnamed)", s.number)
            } else {
                screen_path(kind, &s.path)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    Err(VijeoError::invalid("panel", format!("\"{want}\" is not {} (available: {avail})", kind_label(kind))))
}

impl BuildOps for Vd63Backend {
    fn build_project(&self, p: ProjectId) -> VijeoResult<BuildResult> {
        self.build_open(p, None)
    }

    fn build_target(&self, p: ProjectId, target: &str) -> VijeoResult<BuildResult> {
        self.build_open(p, Some(target))
    }

    fn build_file(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<BuildResult> {
        self.require(Capability::Build)?;
        // Builds a copy: the original is read-only and may live in any directory.
        check_vdz_input("path", vdz)?;
        if let Some(t) = target {
            select_target(swx::read_targets(&mut self.swx_cache.open_vdz(vdz)?, None), Some(t))?;
        }
        let name = self.temp_name()?;
        let _slot = self.reserve("building a .vdz")?;
        let _one_at_a_time = self.launching.lock().unwrap_or_else(|e| e.into_inner());
        let t0 = Instant::now();
        report_progress(1, 2, "Opening copy and building in Vijeo-Designer...");
        let b = temp_dir("build").and_then(|work| {
            let r = ui_project::build_copy(&self.inst.frame_dir, &self.workspace, vdz, &work, &name, self.timeouts(), &self.profile.ui);
            let _ = std::fs::remove_dir_all(&work);
            r
        })?;
        report_progress(2, 2, "Build complete");
        Ok(build_result(&b.lines, target, t0.elapsed().as_millis() as u64, b.notes))
    }

    fn feedback(&self, p: ProjectId) -> VijeoResult<FeedbackLog> {
        self.require(Capability::Build)?;
        self.get(p)?.with_ui("project_messages", |u| u.feedback())
    }
}

impl CatalogOps for Vd63Backend {
    fn families(&self) -> Vec<FamilyInfo> {
        self.catalog.get().ok().map(|c| c.families.clone()).unwrap_or_default()
    }

    fn models(&self, filter: &ModelFilter) -> Vec<ModelInfo> {
        self.catalog.get().ok().map(|c| c.filter(filter)).unwrap_or_default()
    }

    fn resolve(&self, selector: &ModelSelector) -> VijeoResult<ResolvedModel> {
        self.catalog_ref()?.resolve(selector)
    }

    fn identify(&self, hmi_type: &str) -> Option<ModelRef> {
        self.catalog.get().ok()?.identify(hmi_type)
    }

    fn drivers(&self, filter: &DriverFilter) -> Vec<DriverInfo> {
        drivers::filter(&self.drivers, filter)
    }

    fn probe_models(&self, filter: &ModelFilter, progress: &mut dyn FnMut(&ModelProbe)) -> VijeoResult<ModelProbeReport> {
        self.require(Capability::TargetManage)?;
        let cache = self.probe_cache.clone().ok_or_else(|| VijeoError::invalid("cache_dir", "no cache directory (%LOCALAPPDATA% is not set): pass --cache-dir"))?;
        let t0 = Instant::now();
        // `creatable` is ignored: models excluded by the license rule are also probed.
        let models = self.catalog_ref()?.filter(&ModelFilter { creatable: None, ..filter.clone() });
        // The wizard only offers active families in Targets.dat (the only ones with a family name).
        let (todo, inactive): (Vec<ModelInfo>, Vec<ModelInfo>) = models.into_iter().partition(|m| m.family_name.is_some());
        let skipped = inactive.iter().map(|m| format!("{}: its family is disabled in Targets.dat", m.internal_name)).collect();
        let mut project = None;
        let mut probed = Vec::new();
        for m in &todo {
            let mut p = self.probe_one(&mut project, m);
            if p.outcome == ProbeOutcome::Failed {
                // A failure says nothing about the model: retry with a fresh project.
                tracing::warn!(model = %m.internal_name, "probe failed ({}): retrying", p.detail.as_deref().unwrap_or(""));
                p = self.probe_one(&mut project, m);
            }
            progress(&p);
            probed.push(p);
            // Persist progress incrementally so partial runs are not lost.
            if let Err(e) = probe::store(&cache, &self.inst, &probed) {
                tracing::warn!("failed to save --probe-models cache: {e}");
            }
        }
        self.drop_probe_project(&mut project);
        probe::store(&cache, &self.inst, &probed)?;
        Ok(ModelProbeReport { cache, probed, skipped, duration_ms: t0.elapsed().as_millis() as u64 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_screen_resolves_popup_by_name_window_id_and_unique_empty() {
        let screens = vec![
            vxml::Screen { popup: false, path: "Start".into(), name: "Start".into(), number: 1, panel_ids: vec!["P1".into()] },
            vxml::Screen { popup: true, path: "Confirmaciones".into(), name: "Confirmaciones".into(), number: 1, panel_ids: vec!["P10001".into()] },
            vxml::Screen { popup: true, path: "".into(), name: "".into(), number: 3, panel_ids: vec!["P11301".into(), "P11302".into()] },
        ];
        assert_eq!(find_screen(&screens, PanelKind::Popup, "Confirmaciones").unwrap().number, 1);
        assert_eq!(find_screen(&screens, PanelKind::Popup, "W3").unwrap().number, 3);
        assert_eq!(find_screen(&screens, PanelKind::Popup, "w3").unwrap().number, 3);
        assert_eq!(find_screen(&screens, PanelKind::Popup, "3").unwrap().number, 3);
        assert_eq!(find_screen(&screens, PanelKind::Popup, "").unwrap().number, 3);
        assert!(find_screen(&screens, PanelKind::Base, "").is_err());
    }
}
