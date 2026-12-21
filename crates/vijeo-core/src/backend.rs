use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use schemars::JsonSchema;
use serde::Serialize;

use crate::*;

/// Optional progress callback for long-running operations (`progress`, `total`, `message`).
pub type ProgressCallback = Arc<dyn Fn(u64, u64, &str) + Send + Sync>;

thread_local! {
    static PROGRESS_CB: RefCell<Option<ProgressCallback>> = const { RefCell::new(None) };
}

/// Executes `f` on the current thread with an active progress callback (restoring the previous one on exit).
pub fn with_progress<R>(cb: ProgressCallback, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<ProgressCallback>);
    impl Drop for Reset {
        fn drop(&mut self) {
            PROGRESS_CB.with(|cell| *cell.borrow_mut() = self.0.take());
        }
    }
    let prev = PROGRESS_CB.with(|cell| cell.borrow_mut().replace(cb));
    let _reset = Reset(prev);
    f()
}

/// Reports progress to the active callback on the current thread, if any.
pub fn report_progress(progress: u64, total: u64, message: &str) {
    PROGRESS_CB.with(|cell| {
        if let Some(cb) = cell.borrow().as_ref() {
            cb(progress, total, message);
        }
    });
}

/// Configuration common to all backends (sourced from the MCP command line).
#[derive(Debug, Clone)]
pub struct BackendConfig {
    /// Maximum number of simultaneously open projects (one Vijeo instance per project).
    pub max_instances: usize,
    /// Maximum wait time for Vijeo to start (opening a project also has its own minimum in the backend).
    pub start_timeout: Duration,
    /// Default timeout for a single operation (saving, exporting, running a wizard, etc.).
    pub call_timeout: Duration,
    /// Timeout for build operations.
    pub build_timeout: Duration,
    /// Grace period a `MessageBox` may remain open before aborting the call.
    pub dialog_grace: Duration,
    /// Directories where files are never opened or saved (in addition to the Vijeo-Manager workspace).
    pub protected_dirs: Vec<PathBuf>,
    /// Cache directory (e.g. results from live model probing).
    pub cache_dir: Option<PathBuf>,
}

impl Default for BackendConfig {
    fn default() -> Self {
        Self {
            max_instances: 3,
            start_timeout: Duration::from_secs(30),
            call_timeout: Duration::from_secs(60),
            build_timeout: Duration::from_secs(600),
            dialog_grace: Duration::from_millis(1500),
            protected_dirs: Vec::new(),
            cache_dir: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BackendInfo {
    /// Backend identifier (`vd63`).
    pub id: String,
    pub product_version: Version,
    pub support: Support,
    pub frame_dir: PathBuf,
    /// Effective protected directories (including the Vijeo-Manager workspace).
    pub protected_dirs: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InstanceState {
    Starting,
    Ready,
    Busy,
    Crashed,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct InstanceStatus {
    pub project: Option<ProjectId>,
    pub project_name: Option<String>,
    pub pid: Option<u32>,
    pub state: InstanceState,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BackendStatus {
    pub instances: Vec<InstanceStatus>,
    pub max_instances: usize,
    /// `M5DTemPHolder*` directories from dead processes (Vijeo cleans them up on its next startup).
    pub orphan_temp_dirs: Vec<PathBuf>,
}

/// A backend implements support for a specific Vijeo version. Methods are synchronous: the MCP layer
/// runs them via `spawn_blocking`. Each operation group is optional depending on supported capabilities.
pub trait Backend: Send + Sync {
    fn info(&self) -> BackendInfo;
    fn capabilities(&self) -> &CapabilitySet;
    fn status(&self) -> BackendStatus;
    fn projects(&self) -> Option<&dyn ProjectOps> {
        None
    }
    fn targets(&self) -> Option<&dyn TargetOps> {
        None
    }
    fn build(&self) -> Option<&dyn BuildOps> {
        None
    }
    fn reports(&self) -> Option<&dyn ReportOps> {
        None
    }
    fn variables(&self) -> Option<&dyn VariableOps> {
        None
    }
    fn catalog(&self) -> Option<&dyn CatalogOps> {
        None
    }
    fn config(&self) -> Option<&dyn ConfigOps> {
        None
    }
    fn offline_variables(&self) -> Option<&dyn OfflineVariableOps> {
        None
    }
    fn offline_panels(&self) -> Option<&dyn OfflinePanelOps> {
        None
    }
    fn offline_io(&self) -> Option<&dyn OfflineIoOps> {
        None
    }
    fn offline_subsystems(&self) -> Option<&dyn OfflineSubsystemOps> {
        None
    }
    fn offline_analysis(&self) -> Option<&dyn OfflineAnalysisOps> {
        None
    }
    fn files(&self) -> Option<&dyn FileOps> {
        None
    }
    fn panels(&self) -> Option<&dyn PanelOps> {
        None
    }
    /// Clears in-memory caches (e.g. `.SwxCF` read caches) for reproducible benchmarking or memory reclamation.
    fn clear_caches(&self) {}
    /// Closes all projects (without saving) and terminates all Vijeo instances.
    fn shutdown(&self) -> VijeoResult<()>;
}

pub trait ProjectOps: Send + Sync {
    /// Creates a project with one target (Vijeo does not allow targetless projects) and saves it to `save_as` (`.vdz`).
    fn new_project(&self, name: &str, save_as: &Path, overwrite: bool, target: &str, model: &ModelSelector) -> VijeoResult<ProjectInfo>;
    fn open(&self, vdz: &Path) -> VijeoResult<ProjectInfo>;
    /// Saves to the current path or to `to` (save as).
    fn save(&self, p: ProjectId, to: Option<&Path>, overwrite: bool) -> VijeoResult<ProjectInfo>;
    /// Closes the project and its instance. Fails if there are unsaved changes unless `discard` is true.
    fn close(&self, p: ProjectId, discard: bool) -> VijeoResult<()>;
    fn info(&self, p: ProjectId) -> VijeoResult<ProjectInfo>;
    fn list(&self) -> Vec<ProjectSummary>;
    /// Renames the project (not the `.vdz` file).
    fn rename(&self, p: ProjectId, name: &str) -> VijeoResult<ProjectInfo>;
    /// Opens a `.vdz` (`path`, or that of an open project) in a user-facing Vijeo window, like double-clicking it:
    /// Vijeo imports it into its project list. Refuses if a project with that name already exists in the list.
    fn show_in_vijeo(&self, path: Option<&Path>, project: Option<ProjectId>) -> VijeoResult<ShownProject>;
}

pub trait TargetOps: Send + Sync {
    fn list(&self, p: ProjectId) -> VijeoResult<Vec<TargetInfo>>;
    fn add(&self, p: ProjectId, name: &str, model: &ModelSelector) -> VijeoResult<TargetInfo>;
    fn delete(&self, p: ProjectId, target: &str) -> VijeoResult<()>;
    fn rename(&self, p: ProjectId, target: &str, new_name: &str) -> VijeoResult<TargetInfo>;
    /// Opens the panel (base, popup, or master/model) in the Vijeo window, like double-clicking it in the Navigator.
    /// `panel` may be a path (`BP:\Folder\Panel`, `Window\Panel`, `MP:\Panel`, `PW:\Window\Panel`), unique name,
    /// single-panel popup window name, or PanelID (`P10001` / `10001`).
    fn open_panel(&self, p: ProjectId, target: &str, panel: &str) -> VijeoResult<PanelRef>;
    /// Like [`Self::open_panel`], with an optional `group` (`base`, `master`/`model`/`template`, or `popup`) for disambiguation.
    fn open_panel_in_group(&self, p: ProjectId, target: &str, _group: Option<&str>, panel: &str) -> VijeoResult<PanelRef> {
        self.open_panel(p, target, panel)
    }
    /// Creates an empty base panel in the target (using `name`, or Vijeo's default `Panel<n>`) and leaves it open.
    /// With `kind` set to popup, creates a new popup window (`Window<n>`, with its inner panel).
    fn create_panel(&self, p: ProjectId, target: &str, kind: PanelKind, name: Option<&str>) -> VijeoResult<CreatedPanel>;
    /// Adds a communication equipment item to the target, under an existing driver or a new one.
    fn add_equipment(&self, req: &EquipmentAddRequest) -> VijeoResult<EquipmentAddResult>;
    /// Renames a base panel or popup window. `panel`: path from `vdz_panel_list` (`BP:\Folder\Panel`), path without
    /// `BP:\`, or bare name if unambiguous; for popups, the window name (or `Folder\Window`).
    fn rename_panel(&self, p: ProjectId, target: &str, kind: PanelKind, panel: &str, new_name: &str) -> VijeoResult<RenamedPanel>;
    /// Deletes a base panel or popup window. If referenced (actions, initial panel, etc.), refuses
    /// unless `force` is true, in which case those references are returned as dangling.
    fn delete_panel(&self, p: ProjectId, target: &str, kind: PanelKind, panel: &str, force: bool) -> VijeoResult<DeletedPanel>;
}

pub trait BuildOps: Send + Sync {
    fn build_project(&self, p: ProjectId) -> VijeoResult<BuildResult>;
    fn build_target(&self, p: ProjectId, target: &str) -> VijeoResult<BuildResult>;
    /// Builds a copy of a `.vdz` in a non-COM Vijeo instance and discards it (the original is untouched).
    /// When `target` is set, only messages for that target are counted.
    fn build_file(&self, vdz: &Path, target: Option<&str>) -> VijeoResult<BuildResult>;
    /// Current contents of the output window for the project's Vijeo instance.
    fn feedback(&self, p: ProjectId) -> VijeoResult<FeedbackLog>;
}

/// Target hardware, network, driver configuration, migration, and lifecycle operations on `.vdz` files.
pub trait ConfigOps: Send + Sync {
    /// Configuration of the open project, read from its `.vdz` (last saved state).
    fn project_config(&self, _p: ProjectId, _target: Option<&str>) -> VijeoResult<ProjectConfig> {
        Err(VijeoError::Unsupported { capability: Capability::ProjectConfig, version: String::new(), reason: "project_config not supported".into() })
    }
    /// Configuration of any `.vdz`, without opening it in Vijeo.
    fn file_config(&self, _vdz: &Path, _target: Option<&str>) -> VijeoResult<ProjectConfig> {
        Err(VijeoError::Unsupported { capability: Capability::ProjectConfig, version: String::new(), reason: "file_config not supported".into() })
    }
    /// Applies `changes` to a target in `vdz` without Vijeo and writes the result to `save_as` (or `vdz`).
    /// `target` may be omitted if the project has only one. With `dry_run`, nothing is written.
    fn edit_file_config(
        &self,
        _vdz: &Path,
        _target: Option<&str>,
        _changes: &TargetConfigChanges,
        _save_as: Option<&Path>,
        _overwrite: bool,
        _dry_run: bool,
    ) -> VijeoResult<ConfigEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::ConfigEdit, version: String::new(), reason: "edit_file_config not supported".into() })
    }
    /// Extended target configuration editing (ETH1, ETH2, properties/rename, `DriverConfig`, equipment).
    fn edit_file_config_extended(
        &self,
        _vdz: &Path,
        _target: Option<&str>,
        _changes: &ExtendedTargetConfigChanges,
        _save_as: Option<&Path>,
        _overwrite: bool,
        _dry_run: bool,
    ) -> VijeoResult<ConfigEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::ConfigEdit, version: String::new(), reason: "edit_file_config_extended not supported".into() })
    }
    /// Migrates a target's hardware model, family, resolution, display unit, and color mode offline in a `.vdz`.
    fn target_migrate(&self, _req: &TargetMigrateRequest) -> VijeoResult<TargetMigrateResult> {
        Err(VijeoError::Unsupported { capability: Capability::ConfigEdit, version: String::new(), reason: "target_migrate not supported".into() })
    }
    /// Lists, clones, or deletes targets offline in a `.vdz`.
    fn vdz_target_lifecycle(&self, _req: &VdzTargetLifecycleRequest) -> VijeoResult<VdzTargetLifecycleResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineTargets, version: String::new(), reason: "vdz_target_lifecycle not supported".into() })
    }
}

/// Offline variable database operations (listing, cross-references, editing, CSV import/export).
pub trait OfflineVariableOps: Send + Sync {
    /// Variables of a `.vdz` read from its variable database, without Vijeo: for `target` or, if omitted, all targets.
    /// With `elements`, also includes structure instance members; with `system`, includes system variables (`_…`).
    fn file_variables(&self, _vdz: &Path, _target: Option<&str>, _elements: bool, _system: bool) -> VijeoResult<Vec<VariableInfo>> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "file_variables not supported".into() })
    }
    /// Same as `file_variables` on an open project: saves its working copy in Vijeo (without touching the `.vdz`) and reads it.
    fn project_variables(&self, _p: ProjectId, _target: Option<&str>, _elements: bool, _system: bool) -> VijeoResult<Vec<VariableInfo>> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "project_variables not supported".into() })
    }
    /// Variant of `project_variables` with explicit `sync_from_ui` control (`false` skips the 2–8s `Ctrl+S`).
    fn project_variables_sync(&self, p: ProjectId, target: Option<&str>, elements: bool, system: bool, _sync_from_ui: bool) -> VijeoResult<Vec<VariableInfo>> {
        self.project_variables(p, target, elements, system)
    }
    /// Where each variable in a `.vdz` is used (screens and their objects, actions, alarms, other variables, etc.), without
    /// Vijeo, plus links pointing to variables that no longer exist. With `system`, includes system variables.
    fn file_usage(&self, _vdz: &Path, _target: Option<&str>, _system: bool) -> VijeoResult<VariableUsage> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "file_usage not supported".into() })
    }
    /// Same as `file_usage` on an open project: saves its working copy in Vijeo (without touching the `.vdz`) and reads it.
    fn project_usage(&self, _p: ProjectId, _target: Option<&str>, _system: bool) -> VijeoResult<VariableUsage> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "project_usage not supported".into() })
    }
    /// Variant of `project_usage` with explicit `sync_from_ui` control.
    fn project_usage_sync(&self, p: ProjectId, target: Option<&str>, system: bool, _sync_from_ui: bool) -> VijeoResult<VariableUsage> {
        self.project_usage(p, target, system)
    }
    /// Creates, modifies, and deletes variables and folders directly in a `.vdz`, without Vijeo.
    fn edit_file_variables(&self, _req: &VariablesEditRequest) -> VijeoResult<VariablesEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "edit_file_variables not supported".into() })
    }
    /// Bulk-imports variables from CSV or a structured list directly into a `.vdz`, without opening Vijeo.
    fn vdz_variables_import(&self, _req: &VdzVariablesImportRequest) -> VijeoResult<VdzVariablesImportResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_variables_import not supported".into() })
    }
    /// Exports variables from a `.vdz`/`.SwxCF` to Vijeo-Designer CSV format (and optionally writes to disk).
    fn vdz_variable_export_csv(&self, _req: &VdzVariableExportCsvRequest) -> VijeoResult<VdzVariableExportCsvResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineVariables, version: String::new(), reason: "vdz_variable_export_csv not supported".into() })
    }
}

/// Offline panel, popup window, folder, graphical object, and SVG/PNG rendering operations on `.vdz` files.
pub trait OfflinePanelOps: Send + Sync {
    /// Screens of a `.vdz` (base panels with their folders, master panels, and popup windows), without Vijeo:
    /// for `target` or, if omitted, all targets.
    fn file_screens(&self, _vdz: &Path, _target: Option<&str>) -> VijeoResult<Vec<ScreenInfo>> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "file_screens not supported".into() })
    }
    /// Same as `file_screens` on an open project: saves its working copy in Vijeo (without touching the `.vdz`) and reads it.
    fn project_screens(&self, _p: ProjectId, _target: Option<&str>) -> VijeoResult<Vec<ScreenInfo>> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "project_screens not supported".into() })
    }
    /// Variant of `project_screens` with explicit `sync_from_ui` control.
    fn project_screens_sync(&self, p: ProjectId, target: Option<&str>, _sync_from_ui: bool) -> VijeoResult<Vec<ScreenInfo>> {
        self.project_screens(p, target)
    }
    /// Objects of a panel (base, popup, or master) read offline from the `.vdz`.
    fn file_panel_objects(&self, _vdz: &Path, _target: Option<&str>, _group: Option<&str>, _panel: &str) -> VijeoResult<PanelObjectsResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "file_panel_objects not supported".into() })
    }
    /// Objects of a panel (base, popup, or master) read from an open project's `.SwxCF` (without using the clipboard).
    fn project_panel_objects_sync(
        &self,
        _p: ProjectId,
        _target: Option<&str>,
        _group: Option<&str>,
        _panel: &str,
        _sync_from_ui: bool,
    ) -> VijeoResult<PanelObjectsResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "project_panel_objects_sync not supported".into() })
    }
    /// Report of panels and their actions read offline from the `.vdz`.
    fn file_panel_reports(&self, _vdz: &Path, _target: Option<&str>) -> VijeoResult<Vec<PanelReport>> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "file_panel_reports not supported".into() })
    }
    /// Report of panels and their actions for an open project read from its `.SwxCF` with explicit `sync_from_ui` control.
    fn project_panel_reports_sync(&self, _p: ProjectId, _target: Option<&str>, _sync_from_ui: bool) -> VijeoResult<Vec<PanelReport>> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "project_panel_reports_sync not supported".into() })
    }
    /// Creates an empty base panel or popup window in a `.vdz` without opening Vijeo.
    fn vdz_panel_create(&self, _req: &VdzPanelCreateRequest) -> VijeoResult<VdzPanelCreateResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "vdz_panel_create not supported".into() })
    }
    /// Clones a base panel in a `.vdz` without opening Vijeo.
    fn vdz_panel_clone(&self, _req: &VdzPanelCloneRequest) -> VijeoResult<VdzPanelCreateResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "vdz_panel_clone not supported".into() })
    }
    /// Renames a panel or popup window in a `.vdz` without opening Vijeo.
    fn vdz_panel_rename(&self, _req: &VdzPanelRenameRequest) -> VijeoResult<VdzPanelRenameResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "vdz_panel_rename not supported".into() })
    }
    /// Deletes a panel or popup window in a `.vdz` without opening Vijeo.
    fn vdz_panel_delete(&self, _req: &VdzPanelDeleteRequest) -> VijeoResult<VdzPanelDeleteResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "vdz_panel_delete not supported".into() })
    }
    /// Creates a base panel folder in a `.vdz` without opening Vijeo.
    fn vdz_panel_folder_create(&self, _req: &VdzPanelFolderCreateRequest) -> VijeoResult<VdzPanelFolderResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "vdz_panel_folder_create not supported".into() })
    }
    /// Renames (or repairs a corrupt/empty name on) a panel folder in a `.vdz` without opening Vijeo.
    fn vdz_panel_folder_rename(&self, _req: &VdzPanelFolderRenameRequest) -> VijeoResult<VdzPanelFolderResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "vdz_panel_folder_rename not supported".into() })
    }
    /// Deletes a panel folder offline in a `.vdz`.
    fn vdz_panel_folder_delete(&self, _req: &VdzPanelFolderDeleteRequest) -> VijeoResult<VdzPanelFolderDeleteResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "vdz_panel_folder_delete not supported".into() })
    }
    /// Reads and/or edits panel `WindowObject` properties offline in a `.vdz`.
    fn vdz_panel_props_edit(&self, _req: &VdzPanelPropsEditRequest) -> VijeoResult<VdzPanelPropsEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "vdz_panel_props_edit not supported".into() })
    }
    /// Moves a panel across folders (or to root) within Base, Master, or a Popup Window offline in a `.vdz`.
    fn vdz_panel_move(&self, _req: &VdzPanelMoveRequest) -> VijeoResult<VdzPanelMoveResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "vdz_panel_move not supported".into() })
    }
    /// Imports a whole base panel or popup window from another `.vdz` / `.SwxCF` offline.
    fn vdz_panel_import(&self, _req: &VdzPanelImportRequest) -> VijeoResult<VdzPanelImportResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "vdz_panel_import not supported".into() })
    }
    /// Edits objects on a panel (base, popup, or master) directly in a `.vdz`, without opening Vijeo or using the clipboard.
    fn vdz_panel_edit(&self, _req: &VdzPanelEditRequest) -> VijeoResult<VdzPanelEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "vdz_panel_edit not supported".into() })
    }
    /// Inserts objects (created or copied from another panel) directly into a `.vdz`, without opening Vijeo or using the clipboard.
    fn vdz_panel_insert(&self, _req: &VdzPanelInsertRequest) -> VijeoResult<VdzPanelInsertResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "vdz_panel_insert not supported".into() })
    }
    /// Edits a popup window's geometry (`width`, `height`, `top`, `left`) and style offline in a `.vdz`.
    fn vdz_popup_window_edit(&self, _req: &VdzPopupWindowEditRequest) -> VijeoResult<VdzPopupWindowEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflinePanels, version: String::new(), reason: "vdz_popup_window_edit not supported".into() })
    }
    /// Renders a panel from a `.vdz`/`.SwxCF` to SVG without opening Vijeo.
    fn render_file_panel(&self, _vdz: &Path, _opts: &PanelRenderOptions) -> VijeoResult<VdzPanelRenderResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineRender, version: String::new(), reason: "render_file_panel not supported".into() })
    }
    /// Renders a panel from an open project (from its working `.SwxCF`) to SVG.
    fn render_project_panel(&self, _p: ProjectId, _opts: &PanelRenderOptions, _sync_from_ui: bool) -> VijeoResult<VdzPanelRenderResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineRender, version: String::new(), reason: "render_project_panel not supported".into() })
    }
}

/// Offline I/O Manager operations (drivers, equipment, scan groups, PLC Dialog Table).
pub trait OfflineIoOps: Send + Sync {
    /// Adds/clones an equipment item under an existing driver directly in a `.vdz`, without opening Vijeo.
    fn vdz_equipment_add(&self, _req: &VdzEquipmentAddRequest) -> VijeoResult<VdzEquipmentAddResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineIo, version: String::new(), reason: "vdz_equipment_add not supported".into() })
    }
    /// Removes an equipment item from a driver directly in a `.vdz`, without opening Vijeo.
    fn vdz_equipment_remove(&self, _req: &VdzEquipmentRemoveRequest) -> VijeoResult<VdzEquipmentRemoveResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineIo, version: String::new(), reason: "vdz_equipment_remove not supported".into() })
    }
    /// Edits the scan rate (`scan_rate_ms`) and/or renames a scan group directly in a `.vdz`, without opening Vijeo.
    fn vdz_scangroup_edit(&self, _req: &VdzScanGroupEditRequest) -> VijeoResult<VdzScanGroupEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineIo, version: String::new(), reason: "vdz_scangroup_edit not supported".into() })
    }
    /// Adds, deletes, or imports an I/O Manager driver offline in a `.vdz`.
    fn vdz_driver_edit(&self, _req: &VdzDriverEditRequest) -> VijeoResult<VdzDriverEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineIo, version: String::new(), reason: "vdz_driver_edit not supported".into() })
    }
    /// Lists, reads, or edits an equipment's PLC Dialog Table offline in a `.vdz`.
    fn vdz_plc_dialog_table(&self, _req: &VdzPlcDialogTableRequest) -> VijeoResult<VdzPlcDialogTableResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineIo, version: String::new(), reason: "vdz_plc_dialog_table not supported".into() })
    }
}

/// Offline actions, scripts, and subsystem operations (languages, alarms, security, recipes, data logging, resources, toolchest, data files, function keys, peripherals).
pub trait OfflineSubsystemOps: Send + Sync {
    /// Global actions of a `.vdz` read offline from its `.SwxCF`.
    fn file_actions(&self, _vdz: &Path, _target: Option<&str>) -> VijeoResult<Vec<ActionInfo>> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineActions, version: String::new(), reason: "file_actions not supported".into() })
    }
    /// Global actions of an open project read from its `.SwxCF` with explicit `sync_from_ui` control.
    fn project_actions_sync(&self, _p: ProjectId, _target: Option<&str>, _sync_from_ui: bool) -> VijeoResult<Vec<ActionInfo>> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineActions, version: String::new(), reason: "project_actions_sync not supported".into() })
    }
    /// Edits global and panel actions offline in a `.vdz` (compiling scripts via `vijeo-script-x86.exe`).
    fn vdz_action_edit(&self, _req: &VdzActionEditRequest) -> VijeoResult<VdzActionEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineActions, version: String::new(), reason: "vdz_action_edit not supported".into() })
    }
    /// Lists, validates, or recompiles target scripts offline.
    fn vdz_scripts(&self, _req: &VdzScriptsRequest) -> VijeoResult<VdzScriptsResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineActions, version: String::new(), reason: "vdz_scripts not supported".into() })
    }
    /// Reads subsystems (security, recipes, data logging, alarms, resources) from a `.vdz`/`.SwxCF` without opening Vijeo.
    fn file_subsystems(&self, _vdz: &Path, _target: Option<&str>, _section: SubsystemSection) -> VijeoResult<VdzSubsystemsResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSubsystems, version: String::new(), reason: "file_subsystems not supported".into() })
    }
    /// Reads subsystems (security, recipes, data logging, alarms, resources) from an open project.
    fn project_subsystems(&self, _p: ProjectId, _target: Option<&str>, _section: SubsystemSection, _sync_from_ui: bool) -> VijeoResult<VdzSubsystemsResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSubsystems, version: String::new(), reason: "project_subsystems not supported".into() })
    }
    /// Lists target languages (and optionally exports all translation rows) from a `.vdz`/`.SwxCF` offline.
    fn file_languages(&self, _vdz: &Path, _target: Option<&str>, _include_translations: bool) -> VijeoResult<VdzLanguageListResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSubsystems, version: String::new(), reason: "file_languages not supported".into() })
    }
    /// Lists target languages (and optionally exports all translation rows) from an open project.
    fn project_languages(&self, _p: ProjectId, _target: Option<&str>, _include_translations: bool, _sync_from_ui: bool) -> VijeoResult<VdzLanguageListResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSubsystems, version: String::new(), reason: "project_languages not supported".into() })
    }
    /// Adds, removes, renames, configures languages and batch-imports translations offline in a `.vdz`.
    fn vdz_language_edit(&self, _req: &VdzLanguageEditRequest) -> VijeoResult<VdzLanguageEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSubsystems, version: String::new(), reason: "vdz_language_edit not supported".into() })
    }
    /// Creates, edits, or deletes an alarm group offline in a `.vdz`.
    fn vdz_alarm_group_edit(&self, _req: &VdzAlarmGroupEditRequest) -> VijeoResult<VdzAlarmGroupEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSubsystems, version: String::new(), reason: "vdz_alarm_group_edit not supported".into() })
    }
    /// Creates, modifies, or deletes security users offline in a `.vdz`.
    fn vdz_security_user_edit(&self, _req: &VdzSecurityUserEditRequest) -> VijeoResult<VdzSecurityUserEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSubsystems, version: String::new(), reason: "vdz_security_user_edit not supported".into() })
    }
    /// Creates, modifies, or deletes recipes and recipe groups offline in a `.vdz`.
    fn vdz_recipes_edit(&self, _req: &VdzRecipesEditRequest) -> VijeoResult<VdzRecipesEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSubsystems, version: String::new(), reason: "vdz_recipes_edit not supported".into() })
    }
    /// Creates, modifies, or deletes data logging groups and schedule offline in a `.vdz`.
    fn vdz_datalogging_edit(&self, _req: &VdzDataLoggingEditRequest) -> VijeoResult<VdzDataLoggingEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSubsystems, version: String::new(), reason: "vdz_datalogging_edit not supported".into() })
    }
    /// Creates, edits, or deletes ResourceLibrary entries (`TextLibrary`, `ColorLibrary`, `ImageLibrary`) offline in a `.vdz`.
    fn vdz_resource_edit(&self, _req: &VdzResourceEditRequest) -> VijeoResult<VdzResourceEditResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSubsystems, version: String::new(), reason: "vdz_resource_edit not supported".into() })
    }
    /// Browses/searches and inspects installed Vijeo Toolchest parts offline.
    fn vdz_toolchest(&self, _req: &VdzToolchestRequest) -> VijeoResult<VdzToolchestResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSubsystems, version: String::new(), reason: "vdz_toolchest not supported".into() })
    }
    /// Lists, adds, deletes, or edits properties of target DataFiles offline in a `.vdz`.
    fn vdz_data_files(&self, _req: &VdzDataFilesRequest) -> VijeoResult<VdzDataFilesResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSubsystems, version: String::new(), reason: "vdz_data_files not supported".into() })
    }
    /// Lists or edits target FunctionKeys and IlluminatedSwitches offline in a `.vdz`.
    fn vdz_function_keys(&self, _req: &VdzFunctionKeysRequest) -> VijeoResult<VdzFunctionKeysResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSubsystems, version: String::new(), reason: "vdz_function_keys not supported".into() })
    }
    /// Reads or edits target peripherals (`backlight_timezone`, `email`, `printer`, and read-only `forms`) offline in a `.vdz`.
    fn vdz_peripherals(&self, _req: &VdzPeripheralsRequest) -> VijeoResult<VdzPeripheralsResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSubsystems, version: String::new(), reason: "vdz_peripherals not supported".into() })
    }
}

/// Offline validation, diagnostics, simulation, repair, overview, diff, documentation export, and batching operations.
pub trait OfflineAnalysisOps: Send + Sync {
    /// Offline pre-build static validation of a `.vdz`.
    fn validate_vdz(&self, _vdz: &Path, _opts: &ValidateOptions) -> VijeoResult<ValidationReport> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineValidation, version: String::new(), reason: "validate_vdz not supported".into() })
    }
    /// Offline static validation on the working copy of an open project.
    fn validate_project(&self, _p: ProjectId, _opts: &ValidateOptions, _sync_from_ui: bool) -> VijeoResult<ValidationReport> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineValidation, version: String::new(), reason: "validate_project not supported".into() })
    }
    /// Offline static validation with compiler parity (Feedback Zone + `BuildResult` + `ScriptEngine.dll`), without opening `Vijeo-Frame.exe`.
    fn validate_offline(&self, _vdz: &Path, _target: Option<&str>) -> VijeoResult<BuildResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineValidation, version: String::new(), reason: "validate_offline not supported".into() })
    }
    /// Compares offline diagnostics between two `.vdz` files (`before` vs `after`).
    fn validate_diff(&self, _before: &Path, _after: &Path, _target: Option<&str>) -> VijeoResult<serde_json::Value> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineValidation, version: String::new(), reason: "validate_diff not supported".into() })
    }
    /// Offline diagnostics with actionable suggestions (Levenshtein, ExprMgr, capabilities, I/O, security).
    fn diagnose_offline(&self, _vdz: &Path, _target: Option<&str>) -> VijeoResult<serde_json::Value> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineValidation, version: String::new(), reason: "diagnose_offline not supported".into() })
    }
    /// Quick audit of unused variables, panels, and popups plus cross-references.
    fn audit_unused(&self, _vdz: &Path, _target: Option<&str>) -> VijeoResult<serde_json::Value> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineValidation, version: String::new(), reason: "audit_unused not supported".into() })
    }
    /// Simulates migrating a target to another HMI model and reports new errors/capability issues.
    fn check_target_migration(&self, _vdz: &Path, _target: &str, _new_model: &str) -> VijeoResult<serde_json::Value> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineValidation, version: String::new(), reason: "check_target_migration not supported".into() })
    }
    /// Simulates changing a variable's data type and reports broken expressions/actions.
    fn check_variable_type_impact(&self, _vdz: &Path, _variable: &str, _new_type: &str, _target: Option<&str>) -> VijeoResult<serde_json::Value> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineValidation, version: String::new(), reason: "check_variable_type_impact not supported".into() })
    }
    /// Previews the impact of renaming a variable (validity, collisions, references).
    fn preview_variable_rename(&self, _vdz: &Path, _old_name: &str, _new_name: &str) -> VijeoResult<serde_json::Value> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineValidation, version: String::new(), reason: "preview_variable_rename not supported".into() })
    }
    /// Offline heartbeat and state simulation (`vdz_simulate`).
    fn vdz_simulate(&self, _req: &SimRequest) -> VijeoResult<SimReport> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineSimulation, version: String::new(), reason: "vdz_simulate not supported".into() })
    }
    /// Offline legacy project repair (`vdz_repair`).
    fn vdz_repair(&self, _req: &VdzRepairRequest) -> VijeoResult<VdzRepairReport> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineRepair, version: String::new(), reason: "vdz_repair not supported".into() })
    }
    /// Offline executive overview of a `.vdz`/`.SwxCF` in a single call.
    fn overview_file(&self, _path: &Path, _target: Option<&str>) -> VijeoResult<VdzOverviewResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineAnalysis, version: String::new(), reason: "overview_file not supported".into() })
    }
    /// Executive overview of an open project (from its working `.SwxCF`) in a single call.
    fn overview_project(&self, _id: ProjectId, _target: Option<&str>, _sync_from_ui: bool) -> VijeoResult<VdzOverviewResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineAnalysis, version: String::new(), reason: "overview_project not supported".into() })
    }
    /// Offline semantic comparison between two `.vdz`/`.SwxCF` files.
    fn diff_vdz(&self, _path_a: &Path, _path_b: &Path, _opts: &VdzDiffOptions) -> VijeoResult<VdzDiffResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineAnalysis, version: String::new(), reason: "diff_vdz not supported".into() })
    }
    /// Exports complete Markdown documentation for a `.vdz`/`.SwxCF` without opening Vijeo.
    fn export_file_docs(&self, _vdz: &Path, _opts: &VdzDocExportOptions) -> VijeoResult<VdzDocExportResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineAnalysis, version: String::new(), reason: "export_file_docs not supported".into() })
    }
    /// Exports complete Markdown documentation for an open project (from its working `.SwxCF`).
    fn export_project_docs(&self, _p: ProjectId, _opts: &VdzDocExportOptions, _sync_from_ui: bool) -> VijeoResult<VdzDocExportResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineAnalysis, version: String::new(), reason: "export_project_docs not supported".into() })
    }
    /// Runs a multi-step transactional batch on a `.vdz`, opening and writing the `.SwxCF` only once.
    fn vdz_batch(&self, _req: &VdzBatchRequest) -> VijeoResult<VdzBatchResult> {
        Err(VijeoError::Unsupported { capability: Capability::OfflineBatch, version: String::new(), reason: "vdz_batch not supported".into() })
    }
}

/// Reads from an open project via its exported XML (Export Project).
pub trait ReportOps: Send + Sync {
    /// Exports the project as `<name>.vxml` (along with the images folder) into `dir`.
    fn export_xml(&self, p: ProjectId, dir: &Path, overwrite: bool) -> VijeoResult<XmlExportResult>;
    /// Base panels, master panels, and popup windows with their panel actions.
    fn panels(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<Vec<PanelReport>>;
    /// Global actions.
    fn actions(&self, p: ProjectId, target: Option<&str>) -> VijeoResult<Vec<ActionInfo>>;
    /// Lints the project's scripts or, when `script` is provided, checks that snippet against the target's variables.
    fn lint_scripts(&self, p: ProjectId, target: Option<&str>, script: Option<&str>) -> VijeoResult<Vec<ScriptLint>>;
    /// Lints scripts in a `.vdz` offline (without opening Vijeo) or, when `script` is provided, checks that snippet against the target's variables.
    fn lint_file_scripts(&self, _vdz: &Path, _target: Option<&str>, _script: Option<&str>) -> VijeoResult<Vec<ScriptLint>> {
        Err(VijeoError::Unsupported { capability: Capability::ScriptLint, version: String::new(), reason: "lint_file_scripts not supported".into() })
    }
}

/// File operations performed without opening Vijeo (using tools or data from the installation).
pub trait FileOps: Send + Sync {
    /// Validates an XML file against the installation's `public.xsd`. `max_issues` caps the `issues` list.
    fn validate_xml(&self, path: &Path, max_issues: usize) -> VijeoResult<XmlValidation>;
    /// Writes a variable CSV in Vijeo's Export/Import Variables format.
    fn variables_csv(&self, req: &VariableCsvRequest) -> VijeoResult<VariableCsvResult>;
    /// Converts recipes or data logs with `DataConverter.exe`.
    fn convert_data(&self, req: &DataConvertRequest) -> VijeoResult<DataConvertResult>;
    /// Copies a `.vdz` to `dest` (with `name`, sets a new project name; defaults to the file stem).
    fn copy_vdz(&self, src: &Path, dest: &Path, name: Option<&str>, overwrite: bool) -> VijeoResult<VdzFileResult>;
    /// Renames a `.vdz` file (`dest`) and/or its internal project name (`name`).
    fn rename_vdz(&self, src: &Path, dest: Option<&Path>, name: Option<&str>, overwrite: bool) -> VijeoResult<VdzFileResult>;
    /// Sends a `.vdz` file to the Recycle Bin.
    fn delete_vdz(&self, path: &Path) -> VijeoResult<VdzFileResult>;
    /// Creates a brand-new Vijeo-Designer 6.3 `.vdz` project completely offline from the embedded seed.
    fn create_project_vdz(&self, _req: &VdzProjectNewRequest) -> VijeoResult<VdzProjectNewResult> {
        Err(VijeoError::Unsupported {
            capability: Capability::VdzFiles,
            version: String::new(),
            reason: "create_project_vdz not supported".into(),
        })
    }
}

/// Objects in panels (base, popup, or master/model) of an open project (via Vijeo's clipboard) and Toolchest parts.
pub trait PanelOps: Send + Sync {
    /// Objects in a panel (base, popup, or master/model), including groups and their contents.
    fn objects(&self, p: ProjectId, target: &str, panel: &str) -> VijeoResult<PanelObjectsResult>;
    /// Applies operations (rename, move, change text or variables, delete, set_properties...) to objects in a panel.
    fn edit(&self, req: &PanelEditRequest) -> VijeoResult<PanelChangeResult>;
    /// Adds Toolchest parts, newly created objects, or objects copied from another panel to a panel.
    fn insert(&self, req: &PanelInsertRequest) -> VijeoResult<PanelChangeResult>;
    /// Toolchest libraries from the installation or, when filtered, their parts.
    fn toolchest(&self, filter: &ToolchestFilter) -> VijeoResult<ToolchestResult>;
}

pub trait VariableOps: Send + Sync {
    fn lookup(&self, p: ProjectId, target: &str, name: &str) -> VijeoResult<VariableLookup>;
    /// Checks existence and type of a variable in a `.vdz`, without opening Vijeo.
    fn file_lookup(&self, _vdz: &Path, _target: Option<&str>, _name: &str) -> VijeoResult<VariableLookup> {
        Err(VijeoError::Unsupported { capability: Capability::VariableLookup, version: String::new(), reason: "file_lookup not supported".into() })
    }
    /// Runs Import Variables from a CSV (or from the variables in the request) into a target of an open project.
    fn import_csv(&self, req: &VariableImportRequest) -> VijeoResult<VariableImportResult>;
}

pub trait CatalogOps: Send + Sync {
    fn families(&self) -> Vec<FamilyInfo>;
    fn models(&self, filter: &ModelFilter) -> Vec<ModelInfo>;
    fn resolve(&self, selector: &ModelSelector) -> VijeoResult<ResolvedModel>;
    /// Catalog model matching an `hmi_type` returned by `Target.Type()`.
    fn identify(&self, hmi_type: &str) -> Option<ModelRef>;
    fn drivers(&self, filter: &DriverFilter) -> Vec<DriverInfo>;
    /// Creates and deletes a target in a temporary project for each model matching `filter` (ignoring `creatable`)
    /// and saves the result in the cache, which overrides the `creatable` heuristic on subsequent startups.
    /// `progress` receives each result as it completes.
    fn probe_models(&self, filter: &ModelFilter, progress: &mut dyn FnMut(&ModelProbe)) -> VijeoResult<ModelProbeReport>;
}

/// Creates backends for the installations it supports.
pub trait BackendFactory: Send + Sync {
    fn id(&self) -> &'static str;
    fn supports(&self, inst: &Installation) -> Support;
    fn create(&self, inst: &Installation, support: Support, cfg: &BackendConfig) -> VijeoResult<Arc<dyn Backend>>;
    /// Degree to which this factory can operate in pure offline mode (without a Vijeo installation on disk).
    /// When `version` is `Some` (e.g. `--vijeo-version 6.2`), returns whether this factory matches that version.
    fn supports_offline(&self, _version: Option<Version>) -> Support {
        Support::No
    }
    /// Creates a pure offline backend (no `Vijeo-Frame.exe` installation required), if supported.
    fn create_offline(&self, _cfg: &BackendConfig) -> Option<VijeoResult<Arc<dyn Backend>>> {
        None
    }
}

/// Selected installation + factory pair.
pub struct Selection<'a> {
    pub installation: Installation,
    pub factory: &'a dyn BackendFactory,
    pub support: Support,
}

/// Static list of known factories.
#[derive(Default)]
pub struct BackendRegistry {
    factories: Vec<Box<dyn BackendFactory>>,
}

impl BackendRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(mut self, f: Box<dyn BackendFactory>) -> Self {
        self.factories.push(f);
        self
    }

    pub fn ids(&self) -> Vec<&'static str> {
        self.factories.iter().map(|f| f.id()).collect()
    }

    /// Picks the best installation/backend pair: highest `Support`, breaking ties by highest version.
    /// `version` (e.g. `"6.3"`) restricts candidate installations.
    pub fn select(&self, installs: &[Installation], version: Option<&str>) -> Option<Selection<'_>> {
        let wanted = version.and_then(Version::parse);
        let mut best: Option<Selection<'_>> = None;
        for inst in installs {
            if let Some(w) = wanted {
                let v = inst.product_version;
                if v.major != w.major || v.minor != w.minor {
                    continue;
                }
            }
            for f in &self.factories {
                let support = f.supports(inst);
                if support == Support::No {
                    continue;
                }
                let better = match &best {
                    None => true,
                    Some(b) => (support, inst.product_version) > (b.support, b.installation.product_version),
                };
                if better {
                    best = Some(Selection { installation: inst.clone(), factory: f.as_ref(), support });
                }
            }
        }
        best
    }

    /// Selects the best offline-capable factory (optionally pinned to `version`, e.g. `"6.2"` or `"6.4"`).
    pub fn select_offline(&self, version: Option<&str>) -> Option<&dyn BackendFactory> {
        let wanted = match version {
            Some(raw) => Some(Version::parse(raw)?),
            None => None,
        };
        self.factories
            .iter()
            .filter_map(|f| {
                let s = f.supports_offline(wanted);
                (s != Support::No).then_some((s, f.as_ref()))
            })
            .max_by_key(|(s, _)| *s)
            .map(|(_, f)| f)
    }

    /// Selects the best offline-capable factory (optionally pinned to `version`, e.g. `"6.2"` or `"6.4"`)
    /// and instantiates its pure offline backend.
    pub fn create_offline(&self, version: Option<&str>, cfg: &BackendConfig) -> Option<(&'static str, VijeoResult<Arc<dyn Backend>>)> {
        let factory = self.select_offline(version)?;
        Some((factory.id(), factory.create_offline(cfg)?))
    }

    /// Which backend would be used for each installation (for `vijeo_installations`).
    pub fn describe(&self, inst: &Installation) -> Option<(&'static str, Support)> {
        self.factories
            .iter()
            .map(|f| (f.id(), f.supports(inst)))
            .filter(|(_, s)| *s != Support::No)
            .max_by_key(|(_, s)| *s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(&'static str, u16);
    impl BackendFactory for Fake {
        fn id(&self) -> &'static str {
            self.0
        }
        fn supports(&self, inst: &Installation) -> Support {
            match inst.product_version.minor {
                m if m == self.1 => Support::Exact,
                m if m == self.1 + 1 => Support::Compatible,
                _ => Support::No,
            }
        }
        fn create(&self, _: &Installation, _: Support, _: &BackendConfig) -> VijeoResult<Arc<dyn Backend>> {
            unreachable!()
        }
        fn supports_offline(&self, version: Option<Version>) -> Support {
            match version {
                None => Support::Exact,
                Some(v) if v.major == 6 && v.minor == self.1 => Support::Exact,
                Some(v) if v.major == 6 && (v.minor == self.1 + 1 || v.minor + 1 == self.1) => Support::Compatible,
                _ => Support::No,
            }
        }
        fn create_offline(&self, _: &BackendConfig) -> Option<VijeoResult<Arc<dyn Backend>>> {
            Some(Err(VijeoError::Internal(format!("fake-offline:{}", self.0))))
        }
    }

    fn inst(v: &str) -> Installation {
        Installation {
            product_version: Version::parse(v).unwrap(),
            frame_dir: PathBuf::from(format!("C:\\vd{v}\\Vijeo-Frame")),
            registry_key: String::new(),
        }
    }

    #[test]
    fn prefers_exact_then_newest() {
        let reg = BackendRegistry::new().register(Box::new(Fake("vd63", 3)));
        let installs = [inst("6.3.0.103"), inst("6.4.0.1"), inst("6.1.0.0")];
        let s = reg.select(&installs, None).unwrap();
        assert_eq!(s.installation.product_version.minor, 3);
        assert_eq!(s.support, Support::Exact);

        let s = reg.select(&installs, Some("6.4")).unwrap();
        assert_eq!(s.support, Support::Compatible);

        assert!(reg.select(&installs, Some("6.1")).is_none());
    }

    #[test]
    fn multi_version_exact_overrides_compatible_and_offline_dispatch() {
        let reg = BackendRegistry::new()
            .register(Box::new(Fake("vd62", 2)))
            .register(Box::new(Fake("vd63", 3)))
            .register(Box::new(Fake("vd64", 4)));
        let installs = [inst("6.2.10.0"), inst("6.3.0.103"), inst("6.4.0.5")];

        // No pin: prefers newest Exact (6.4).
        let s = reg.select(&installs, None).unwrap();
        assert_eq!(s.factory.id(), "vd64");
        assert_eq!(s.support, Support::Exact);

        // Pin to 6.2: selects vd62 Exact over any Compatible fallback.
        let s = reg.select(&installs, Some("6.2")).unwrap();
        assert_eq!(s.factory.id(), "vd62");
        assert_eq!(s.support, Support::Exact);

        // Pin to 6.3: selects vd63 Exact (not vd62 Compatible).
        let s = reg.select(&installs, Some("6.3")).unwrap();
        assert_eq!(s.factory.id(), "vd63");
        assert_eq!(s.support, Support::Exact);

        // Offline selection respects --vijeo-version pins.
        let cfg = BackendConfig::default();
        let (id, _) = reg.create_offline(Some("6.2"), &cfg).unwrap();
        assert_eq!(id, "vd62");
        let (id, _) = reg.create_offline(Some("6.4"), &cfg).unwrap();
        assert_eq!(id, "vd64");
        assert!(reg.create_offline(Some("5.0"), &cfg).is_none());
    }
}
