//! MCP server: tools over `dyn Backend` (only depends on `vijeo-core`).

mod outputs;
mod params;

pub use outputs::*;
pub use params::*;

use std::sync::Arc;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, GetPromptRequestParams, GetPromptResponse, Implementation, ListPromptsResult,
    ListResourcesResult, PaginatedRequestParams, ProgressNotificationParam, ReadResourceRequestParams,
    ReadResourceResponse, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{tool, tool_handler, tool_router, ErrorData as McpError, Json, RoleServer, ServerHandler};
use serde::Serialize;
use vijeo_core::*;

use crate::config::ToolProfile;

type ToolResult<T> = Result<Json<T>, CallToolResult>;

/// Capability required by each tool; unsupported tools are omitted from `tools/list`.
const TOOL_CAPS: &[(&str, Capability)] = &[
    ("catalog_list_models", Capability::ModelCatalog),
    ("catalog_list_families", Capability::ModelCatalog),
    ("catalog_list_drivers", Capability::DriverCatalog),
    ("project_new", Capability::ProjectLifecycle),
    ("project_open", Capability::ProjectLifecycle),
    ("project_info", Capability::ProjectLifecycle),
    ("project_save", Capability::ProjectLifecycle),
    ("project_close", Capability::ProjectLifecycle),
    ("project_rename", Capability::ProjectLifecycle),
    ("project_show_in_vijeo", Capability::ProjectLifecycle),
    ("vdz_project_new", Capability::VdzFiles),
    ("vdz_copy", Capability::VdzFiles),
    ("vdz_rename", Capability::VdzFiles),
    ("vdz_delete", Capability::VdzFiles),
    ("target_list", Capability::TargetManage),
    ("target_add", Capability::TargetManage),
    ("target_delete", Capability::TargetManage),
    ("target_rename", Capability::TargetManage),
    ("project_build", Capability::Build),
    ("target_build", Capability::Build),
    ("project_messages", Capability::Build),
    ("target_config", Capability::ProjectConfig),
    ("target_config_set", Capability::ConfigEdit),
    ("target_migrate", Capability::ConfigEdit),
    ("vdz_variable_list", Capability::OfflineVariables),
    ("vdz_variable_edit", Capability::OfflineVariables),
    ("vdz_variable_export_csv", Capability::OfflineVariables),
    ("vdz_cross_references", Capability::OfflineVariables),
    ("vdz_panel_list", Capability::OfflineVariables),
    ("vdz_panel_objects", Capability::OfflineVariables),
    ("vdz_action_list", Capability::OfflineVariables),
    ("vdz_panel_report", Capability::OfflineVariables),
    ("vdz_validate", Capability::OfflineVariables),
    ("vdz_repair", Capability::OfflineVariables),
    ("vdz_simulate", Capability::OfflineVariables),
    ("project_validate_offline", Capability::OfflineVariables),
    ("project_validate_diff", Capability::OfflineVariables),
    ("project_diagnose", Capability::OfflineVariables),
    ("project_unused_audit", Capability::OfflineVariables),
    ("target_migrate_check", Capability::OfflineVariables),
    ("variable_type_impact", Capability::OfflineVariables),
    ("variable_rename_preview", Capability::OfflineVariables),
    ("vdz_panel_clone", Capability::OfflineVariables),
    ("vdz_panel_props_edit", Capability::OfflineVariables),
    ("vdz_panel_move", Capability::OfflineVariables),
    ("vdz_panel_folder_create", Capability::OfflineVariables),
    ("vdz_panel_folder_rename", Capability::OfflineVariables),
    ("vdz_panel_folder_delete", Capability::OfflineVariables),
    ("vdz_panel_import", Capability::OfflineVariables),
    ("vdz_popup_window_edit", Capability::OfflineVariables),
    ("vdz_language_list", Capability::OfflineVariables),
    ("vdz_language_edit", Capability::OfflineVariables),
    ("vdz_equipment_add", Capability::OfflineVariables),
    ("vdz_equipment_remove", Capability::OfflineVariables),
    ("vdz_scangroup_edit", Capability::OfflineVariables),
    ("vdz_driver_edit", Capability::OfflineVariables),
    ("vdz_plc_dialog_table", Capability::OfflineVariables),
    ("vdz_panel_render", Capability::OfflineVariables),
    ("vdz_diff", Capability::OfflineVariables),
    ("vdz_doc_export", Capability::OfflineVariables),
    ("vdz_action_edit", Capability::OfflineVariables),
    ("vdz_scripts", Capability::OfflineVariables),
    ("vdz_subsystems", Capability::OfflineVariables),
    ("vdz_resource_edit", Capability::OfflineVariables),
    ("vdz_toolchest", Capability::OfflineVariables),
    ("vdz_data_files", Capability::OfflineVariables),
    ("vdz_function_keys", Capability::OfflineVariables),
    ("vdz_peripherals", Capability::OfflineVariables),
    ("vdz_alarm_group_edit", Capability::OfflineVariables),
    ("vdz_security_user_edit", Capability::OfflineVariables),
    ("vdz_recipes_edit", Capability::OfflineVariables),
    ("vdz_datalogging_edit", Capability::OfflineVariables),
    ("vdz_target_lifecycle", Capability::OfflineVariables),
    ("vdz_batch", Capability::OfflineVariables),
    ("vdz_overview", Capability::OfflineVariables),
    ("project_export_xml", Capability::Reports),
    ("variable_lookup", Capability::VariableLookup),
    ("script_lint", Capability::ScriptLint),
    ("project_goto", Capability::PanelOpen),
    ("panel_create", Capability::PanelCreate),
    ("equipment_add", Capability::EquipmentAdd),
    ("panel_rename", Capability::PanelManage),
    ("panel_delete", Capability::PanelManage),
    ("xml_validate", Capability::XmlValidate),
    ("variables_generate_csv", Capability::VariableCsv),
    ("variables_import", Capability::VariableImport),
    ("data_convert", Capability::DataConvert),
    ("panel_edit", Capability::PanelObjects),
    ("panel_insert", Capability::PanelObjects),
    ("toolchest_list", Capability::Toolchest),
];

/// Tools that depend exclusively on `Vijeo-Frame.exe` UI (hidden with `--profile offline` / `--offline-only`).
const ONLINE_ONLY_TOOLS: &[&str] = &[
    "project_new",
    "project_open",
    "project_info",
    "project_save",
    "project_close",
    "project_rename",
    "project_show_in_vijeo",
    "project_build",
    "target_build",
    "project_messages",
    "project_export_xml",
    "project_goto",
    "target_list",
    "target_add",
    "target_rename",
    "target_delete",
    "equipment_add",
];

/// Legacy Vijeo-Frame UI-editing tools hidden in the default `--profile offline-build` preset
/// (everything in `ONLINE_ONLY_TOOLS` except `project_build` and `project_show_in_vijeo`).
const LEGACY_UI_TOOLS: &[&str] = &[
    "project_new",
    "project_open",
    "project_info",
    "project_save",
    "project_close",
    "project_rename",
    "target_build",
    "project_messages",
    "project_export_xml",
    "project_goto",
    "target_list",
    "target_add",
    "target_rename",
    "target_delete",
    "equipment_add",
];

/// Compact set of 20 core offline tools exposed with `--profile compact`.
const COMPACT_TOOLS: &[&str] = &[
    "vijeo_installations",
    "vijeo_status",
    "vdz_project_new",
    "vdz_overview",
    "vdz_batch",
    "project_validate_offline",
    "project_diagnose",
    "vdz_validate",
    "vdz_panel_render",
    "vdz_variable_list",
    "vdz_panel_list",
    "vdz_panel_objects",
    "vdz_cross_references",
    "vdz_diff",
    "vdz_doc_export",
    "vdz_subsystems",
    "vdz_action_list",
    "script_lint",
    "target_config",
    "variable_lookup",
];

const INSTRUCTIONS: &str = "\
Controls Vijeo-Designer (Schneider Electric HMI) without COM: offline-first direct editing on `.vdz` files with live Vijeo-Frame build & display handoff.

Golden offline-first workflow (default `--profile offline-build`, 77 tools):
1. Create or orient: use `vdz_project_new` to create a brand-new `.vdz` offline for any model/resolution/IP, or `vdz_overview` to inspect any existing `.vdz` in a single call (targets, model/resolution, network, equipment, variables, screens, actions, subsystems).
2. Edit offline in milliseconds: prefer `vdz_batch` (atomic in-memory multi-step transaction with rollback) and `vdz_*` / `target_config*` / `target_migrate` / `panel_*`/`variables_import`/`script_lint`/`variable_lookup` with `path` — they run without launching Vijeo.
3. Validate & visually inspect: before finishing any `.vdz` edit, run `project_validate_offline` or `project_diagnose` (Vijeo 6.3 offline checks, MCP editor constraints (990xx) + `ScriptEngine.dll`; also via `validate: true` or `validate_after: true` in `vdz_batch`) and `vdz_panel_render` with `include_image: true` to inspect the PNG and `layout_issues`.
4. Build & hand off: run `project_build(path)` (optionally `preflight: true`) to verify 0 errors in Vijeo-Designer 6.3, then `project_show_in_vijeo(path)` when the user wants the project imported into Vijeo-Manager and opened in the IDE (MCP-created/saved `.vdz` files do not appear in Vijeo-Manager until opened this way). Always tell the user the final `.vdz` path.

Key rules:
- Do not work inside `Vijeo-Manager` or protected folders, and do not write to a `.vdz` that is currently open via `project_open` (`--profile full`).
- In `vdz_variable_list`, `vdz_cross_references`, `vdz_panel_objects`, and `vdz_action_list`, use filters (`folder`, `data_type`, `has_alarm`, `kind`, `text`, `only_unused`, `only_broken`) and pagination (`limit`/`offset`) on large projects. In `panel_edit`/`panel_insert`, use `return_objects: false` when chaining changes.
- Legacy UI session tools (`project_open`, `project_new`, `project_export_xml`, `equipment_add`, `target_*`) are hidden by default and only exposed under `--profile full` (use `--profile offline` for pure offline or `--profile compact` on tool-limited clients).
- No tools download to real HMIs. Ask the user for confirmation before calling `vdz_delete`.

Detailed guides available as MCP resources (`resources/read`):
- `vijeo://guide/offline-tools`: profiles, offline workflow, `vdz_project_new`, `vdz_batch`, validation, I/O, subsystems, resources, peripherals.
- `vijeo://guide/variables-and-scripts`: `vdz_variable_edit` (UDT, structures, indirect, alarms, retype), `vdz_action_edit`, `vdz_scripts`, `script_lint`.
- `vijeo://guide/panels-and-ui`: offline panels/popups/languages, `panel_edit`/`panel_insert`, Toolchest, rendering, builds, and legacy UI mode.";

pub struct State {
    pub registry: BackendRegistry,
    pub installations: Vec<Installation>,
    pub backend: Option<Arc<dyn Backend>>,
    /// Why no backend is available (not installed, unsupported version, etc.).
    pub backend_error: Option<String>,
    /// Active tool profile (`--profile offline-build|offline|compact|full`, or `--offline-only`).
    pub profile: ToolProfile,
}

#[derive(Clone)]
pub struct VijeoServer {
    state: Arc<State>,
    tool_router: ToolRouter<Self>,
}

#[derive(Serialize)]
struct StructuredError {
    code: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<&'static str>,
}

fn recovery_hint(e: &VijeoError) -> Option<&'static str> {
    match e {
        VijeoError::NotInstalled(_) => Some("Check installed versions with vijeo_installations."),
        VijeoError::Timeout { .. } => Some("Check status with project_info or vijeo_status, or close the project with discard=true."),
        VijeoError::ModalDialog { .. } => Some("Dismiss the dialog in the Vijeo window or restart the project with project_close(discard=true)."),
        VijeoError::InvalidArgument { .. } => Some("Verify exact names/parameters (check vdz_panel_list, vdz_variable_list, or target_config as applicable)."),
        VijeoError::ProjectNotFound(_) => Some("Check open projects with vijeo_status or open it with project_open."),
        VijeoError::TargetNotFound(_) => Some("Check available targets with target_list or target_config."),
        VijeoError::Limit(_) => Some("Close open projects with project_close before opening a new one."),
        VijeoError::Refused(_) => Some("Use a .vdz path outside Vijeo-Manager and close the project in the MCP if it is open."),
        VijeoError::ServerCrashed { .. } => Some("The open project was lost; reopen the .vdz with project_open."),
        _ => None,
    }
}

fn error_result(e: &VijeoError) -> CallToolResult {
    let report = e.to_report();
    let payload = StructuredError {
        code: report.code,
        message: format!("[{}] {}", report.code, report.message),
        hint: recovery_hint(e),
    };
    let text = serde_json::to_string(&payload).unwrap_or(payload.message);
    CallToolResult::error(vec![ContentBlock::text(text)])
}

fn cancelled_result() -> CallToolResult {
    let payload = StructuredError {
        code: "cancelled",
        message: "[cancelled] operation cancelled by MCP client".to_owned(),
        hint: Some("The operation was cancelled before completion; check state if it was modifying an open project."),
    };
    let text = serde_json::to_string(&payload).unwrap_or(payload.message);
    CallToolResult::error(vec![ContentBlock::text(text)])
}

// ---------- server ----------

impl VijeoServer {
    pub fn new(state: State) -> Self {
        let mut router = Self::tool_router();
        let caps = state.backend.as_ref().map(|b| b.capabilities().clone()).unwrap_or_default();
        for (tool, cap) in TOOL_CAPS {
            if !caps.is_supported(*cap) {
                router = router.with_disabled(*tool);
            }
        }
        match state.profile {
            ToolProfile::Full => {}
            ToolProfile::OfflineBuild => {
                for tool in LEGACY_UI_TOOLS {
                    router = router.with_disabled(*tool);
                }
            }
            ToolProfile::Offline => {
                for tool in ONLINE_ONLY_TOOLS {
                    router = router.with_disabled(*tool);
                }
            }
            ToolProfile::Compact => {
                let all_names: Vec<String> = router.list_all().into_iter().map(|t| t.name.to_string()).collect();
                for name in all_names {
                    if !COMPACT_TOOLS.contains(&name.as_str()) {
                        router = router.with_disabled(name);
                    }
                }
            }
        }
        Self { state: Arc::new(state), tool_router: router }
    }

    pub fn backend(&self) -> Option<Arc<dyn Backend>> {
        self.state.backend.clone()
    }

    /// Runs a synchronous backend operation off the tokio runtime.
    async fn blocking<T, F>(&self, f: F) -> ToolResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&dyn Backend) -> VijeoResult<T> + Send + 'static,
    {
        let Some(b) = self.state.backend.clone() else {
            let msg = self.state.backend_error.clone().unwrap_or_else(|| "no backend available".into());
            return Err(error_result(&VijeoError::NotInstalled(msg)));
        };
        match tokio::task::spawn_blocking(move || f(b.as_ref())).await {
            Ok(Ok(v)) => Ok(Json(v)),
            Ok(Err(e)) => {
                tracing::warn!("{e}");
                Err(error_result(&e))
            }
            Err(e) => Err(error_result(&VijeoError::Internal(format!("task aborted: {e}")))),
        }
    }

    /// Like `blocking`, but if the client sends `progressToken` in `_meta`, forwards
    /// `vijeo_core::report_progress` as MCP `notifications/progress` notifications,
    /// and respects cooperative cancellation via `ctx.ct.cancelled()`.
    async fn blocking_with_progress<T, F>(&self, ctx: RequestContext<RoleServer>, f: F) -> ToolResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&dyn Backend) -> VijeoResult<T> + Send + 'static,
    {
        if ctx.ct.is_cancelled() {
            tracing::info!("operation cancelled before starting by MCP client");
            return Err(cancelled_result());
        }
        let Some(b) = self.state.backend.clone() else {
            let msg = self.state.backend_error.clone().unwrap_or_else(|| "no backend available".into());
            return Err(error_result(&VijeoError::NotInstalled(msg)));
        };
        let (forwarder, handle) = if let Some(token) = ctx.meta.get_progress_token() {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(u64, u64, String)>();
            let peer = ctx.peer.clone();
            let fwd = tokio::spawn(async move {
                while let Some((progress, total, message)) = rx.recv().await {
                    let mut param = ProgressNotificationParam::new(token.clone(), progress as f64);
                    if total > 0 {
                        param = param.with_total(total as f64);
                    }
                    if !message.is_empty() {
                        param = param.with_message(message);
                    }
                    let _ = peer.notify_progress(param).await;
                }
            });
            let h = tokio::task::spawn_blocking(move || {
                let cb: ProgressCallback = Arc::new(move |progress, total, msg| {
                    let _ = tx.send((progress, total, msg.to_owned()));
                });
                vijeo_core::with_progress(cb, || f(b.as_ref()))
            });
            (Some(fwd), h)
        } else {
            let h = tokio::task::spawn_blocking(move || f(b.as_ref()));
            (None, h)
        };
        let res = tokio::select! {
            biased;
            _ = ctx.ct.cancelled() => {
                if let Some(fwd) = forwarder {
                    fwd.abort();
                }
                tracing::info!("operation cancelled by MCP client");
                return Err(cancelled_result());
            }
            r = handle => r,
        };
        if let Some(fwd) = forwarder {
            let _ = fwd.await;
        }
        match res {
            Ok(Ok(v)) => Ok(Json(v)),
            Ok(Err(e)) => {
                tracing::warn!("{e}");
                Err(error_result(&e))
            }
            Err(e) => Err(error_result(&VijeoError::Internal(format!("task aborted: {e}")))),
        }
    }
}

fn trim_build_output(mut res: BuildResult, include_output: Option<bool>) -> BuildResult {
    let keep = match include_output {
        Some(v) => v,
        None => res.messages.is_empty() && (res.errors > 0 || res.output_note.is_some()),
    };
    if !keep {
        res.output.clear();
    }
    res
}

fn paginate<T>(items: Vec<T>, offset: Option<usize>, limit: Option<usize>) -> (Vec<T>, usize, bool) {
    let total = items.len();
    let start = offset.unwrap_or(0).min(total);
    let iter = items.into_iter().skip(start);
    let out: Vec<T> = match limit {
        Some(n) => iter.take(n).collect(),
        None => iter.collect(),
    };
    let truncated = start + out.len() < total;
    (out, total, truncated)
}

fn panel_object_matches(obj: &PanelObject, kind: Option<&str>, text: Option<&str>) -> bool {
    let kind_ok = kind.is_none_or(|k| obj.kind.to_lowercase().contains(k));
    let text_ok = text.is_none_or(|t| {
        obj.name.to_lowercase().contains(t)
            || obj.path.to_lowercase().contains(t)
            || obj.strings.iter().any(|s| s.to_lowercase().contains(t))
            || obj.variables.iter().any(|v| v.to_lowercase().contains(t))
    });
    (kind_ok && text_ok) || obj.children.iter().any(|c| panel_object_matches(c, kind, text))
}

fn ops<'a, T: ?Sized>(o: Option<&'a T>, cap: Capability, b: &dyn Backend) -> VijeoResult<&'a T> {
    o.ok_or_else(|| VijeoError::Unsupported { capability: cap, version: b.info().product_version.to_string(), reason: "not implemented".into() })
}

#[tool_router]
impl VijeoServer {
    /// Discovered Vijeo-Designer installations and selected backend. Does not launch Vijeo.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vijeo_installations(&self) -> Json<InstallationsOut> {
        let selected = self.state.backend.as_ref().map(|b| b.info().frame_dir);
        let installations = self
            .state
            .installations
            .iter()
            .map(|i| {
                let d = self.state.registry.describe(i);
                InstallationOut {
                    backend: d.map(|(id, _)| id.to_owned()),
                    support: d.map(|(_, s)| s).unwrap_or(Support::No),
                    selected: selected.as_deref() == Some(i.frame_dir.as_path()),
                    installation: i.clone(),
                }
            })
            .collect();
        Json(InstallationsOut {
            installations,
            backends: self.state.registry.ids().into_iter().map(String::from).collect(),
            error: self.state.backend_error.clone(),
        })
    }

    /// Backend status: capabilities, Vijeo instances (ready/busy/crashed), and open projects.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vijeo_status(&self) -> ToolResult<StatusOut> {
        self.blocking(|b| {
            Ok(StatusOut {
                backend: b.info(),
                capabilities: b.capabilities().clone(),
                status: b.status(),
                projects: b.projects().map(|p| p.list()).unwrap_or_default(),
            })
        })
        .await
    }

    /// HMI models from the installation catalog. Filter by family, `creatable`, or text.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn catalog_list_models(&self, Parameters(filter): Parameters<ModelFilter>) -> ToolResult<ModelsOut> {
        self.blocking(move |b| {
            let models = ops(b.catalog(), Capability::ModelCatalog, b)?.models(&filter);
            Ok(ModelsOut { count: models.len(), models })
        })
        .await
    }

    /// HMI families from the installation catalog.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn catalog_list_families(&self) -> ToolResult<FamiliesOut> {
        self.blocking(|b| Ok(FamiliesOut { families: ops(b.catalog(), Capability::ModelCatalog, b)?.families() })).await
    }

    /// Installed communication drivers (HMI IO). Manufacturer, protocol, and transport are inferred from the filename.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn catalog_list_drivers(&self, Parameters(filter): Parameters<DriverFilter>) -> ToolResult<DriversOut> {
        self.blocking(move |b| {
            let drivers = ops(b.catalog(), Capability::DriverCatalog, b)?.drivers(&filter);
            Ok(DriversOut { count: drivers.len(), drivers })
        })
        .await
    }

    /// Creates a new project with its first target, saves it to `save_as` (.vdz), and leaves it open.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_new(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ProjectNewParams>) -> ToolResult<ProjectInfo> {
        self.blocking_with_progress(ctx, move |b| {
            let sel = ModelSelector { model: p.target.model, display: p.target.display };
            ops(b.projects(), Capability::ProjectLifecycle, b)?.new_project(&p.name, &p.save_as, p.overwrite, &p.target.name, &sel)
        })
        .await
    }

    /// Opens a .vdz project in a new Vijeo instance and returns its ID.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_open(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ProjectOpenParams>) -> ToolResult<ProjectInfo> {
        self.blocking_with_progress(ctx, move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.open(&p.path)).await
    }

    /// Opens a .vdz in a Vijeo window for the user, just like double-clicking: Vijeo imports it into its project
    /// list (Vijeo-Manager) so it becomes visible there. Use this when the user wants to view a project created or
    /// saved with the MCP in Vijeo (MCP-saved .vdz files do not appear in that list until opened). The window belongs
    /// to the user and is not controlled by the MCP. Refuses if Vijeo already has a project with that name.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn project_show_in_vijeo(&self, Parameters(p): Parameters<ProjectShowParams>) -> ToolResult<ShownProject> {
        self.blocking(move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.show_in_vijeo(p.path.as_deref(), p.project.map(ProjectId))).await
    }

    /// Creates a brand-new Vijeo-Designer 6.3 `.vdz` project completely offline (without launching Vijeo-Frame).
    /// Supports custom project/target names, hardware model selection resolved via `TargetInfo` (e.g. `HMIGTO2310`,
    /// `HMIG3U:HMIDT642`) or explicit `family`/`width`/`height`/`display_unit_index`/`color_mode`, plus optional
    /// Ethernet IP/subnet and description. Works even when Vijeo-Designer is not installed.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_project_new(&self, Parameters(p): Parameters<VdzProjectNewParams>) -> ToolResult<VdzProjectNewResult> {
        self.blocking(move |b| {
            let req = VdzProjectNewRequest {
                dest: p.dest,
                project_name: p.project_name,
                target_name: p.target_name,
                model: p.model,
                family: p.family,
                width: p.width,
                height: p.height,
                display_unit_index: p.display_unit_index,
                color_mode: p.color_mode,
                ip_address: p.ip_address,
                subnet_mask: p.subnet_mask,
                description: p.description,
                overwrite: p.overwrite,
            };
            ops(b.files(), Capability::VdzFiles, b)?.create_project_vdz(&req)
        })
        .await
    }

    /// Copies a .vdz without opening Vijeo, using a different project name (defaults to the new filename) so it does
    /// not collide with the original in Vijeo. The copy is re-read to verify integrity before being placed.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_copy(&self, Parameters(p): Parameters<VdzCopyParams>) -> ToolResult<VdzFileResult> {
        self.blocking(move |b| ops(b.files(), Capability::VdzFiles, b)?.copy_vdz(&p.path, &p.dest, p.name.as_deref(), p.overwrite)).await
    }

    /// Renames a .vdz without opening Vijeo: the file (`dest`) and/or the project name (`name`; defaults to the new
    /// filename when `dest` is given). Refuses if the file is open in the MCP.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_rename(&self, Parameters(p): Parameters<VdzRenameParams>) -> ToolResult<VdzFileResult> {
        self.blocking(move |b| ops(b.files(), Capability::VdzFiles, b)?.rename_vdz(&p.path, p.dest.as_deref(), p.name.as_deref(), p.overwrite)).await
    }

    /// Moves a .vdz to the Recycle Bin (recoverable from there). Refuses paths inside Vijeo-Manager, the installation
    /// directory, or protected folders, and if open in the MCP. Confirm with the user before calling.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_delete(&self, Parameters(p): Parameters<VdzDeleteParams>) -> ToolResult<VdzFileResult> {
        self.blocking(move |b| ops(b.files(), Capability::VdzFiles, b)?.delete_vdz(&p.path)).await
    }

    /// Name, path, unsaved changes status, and targets of an open project.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_info(&self, Parameters(p): Parameters<ProjectParam>) -> ToolResult<ProjectInfo> {
        self.blocking(move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.info(ProjectId(p.project))).await
    }

    /// Saves the project to its current path or to `save_as`. Overwrites the destination .vdz.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn project_save(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ProjectSaveParams>) -> ToolResult<ProjectInfo> {
        self.blocking_with_progress(ctx, move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.save(ProjectId(p.project), p.save_as.as_deref(), p.overwrite)).await
    }

    /// Closes the project and its Vijeo instance. Fails if there are unsaved changes unless `discard=true`.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn project_close(&self, Parameters(p): Parameters<ProjectCloseParams>) -> ToolResult<ClosedOut> {
        self.blocking(move |b| {
            ops(b.projects(), Capability::ProjectLifecycle, b)?.close(ProjectId(p.project), p.discard)?;
            Ok(ClosedOut { closed: p.project })
        })
        .await
    }

    /// Renames the open project (pending project_save; the .vdz file is not renamed).
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn project_rename(&self, Parameters(p): Parameters<ProjectRenameParams>) -> ToolResult<ProjectInfo> {
        self.blocking(move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.rename(ProjectId(p.project), &p.name)).await
    }

    /// Targets of the project along with their model (canonical hmi_type).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn target_list(&self, Parameters(p): Parameters<ProjectParam>) -> ToolResult<TargetsOut> {
        self.blocking(move |b| Ok(TargetsOut { targets: ops(b.targets(), Capability::TargetManage, b)?.list(ProjectId(p.project))? })).await
    }

    /// Adds a target (HMI) to the project. The model is validated against the catalog before calling Vijeo.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn target_add(&self, Parameters(p): Parameters<TargetAddParams>) -> ToolResult<TargetInfo> {
        self.blocking(move |b| {
            let sel = ModelSelector { model: p.target.model, display: p.target.display };
            ops(b.targets(), Capability::TargetManage, b)?.add(ProjectId(p.project), &p.target.name, &sel)
        })
        .await
    }

    /// Deletes a target and all of its contents (panels, variables) from the open project.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn target_delete(&self, Parameters(p): Parameters<TargetParam>) -> ToolResult<DeletedOut> {
        self.blocking(move |b| {
            ops(b.targets(), Capability::TargetManage, b)?.delete(ProjectId(p.project), &p.target)?;
            Ok(DeletedOut { deleted: p.target })
        })
        .await
    }

    /// Renames a target (pending project_save).
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn target_rename(&self, Parameters(p): Parameters<TargetRenameParams>) -> ToolResult<TargetInfo> {
        self.blocking(move |b| ops(b.targets(), Capability::TargetManage, b)?.rename(ProjectId(p.project), &p.target, &p.new_name)).await
    }

    /// Compact orientation summary of a `.vdz`/`.SwxCF` (`path`) or open project (`project`) in a single call: targets, model/resolution/IP, variable counts by type, equipment and scan groups, screens (base/popup/master), actions, and subsystems.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_overview(&self, Parameters(p): Parameters<VdzTargetSourceParams>) -> ToolResult<VdzOverviewResult> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => cfg.overview_project(ProjectId(id), p.target.as_deref(), p.sync_from_ui),
                (None, Some(path)) => cfg.overview_file(path, p.target.as_deref()),
                _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            }
        })
        .await
    }

    /// Lists screens (base with folders, masters, and popups) directly from a `.vdz` (`path`) or open project (`project`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_panel_list(&self, Parameters(p): Parameters<VdzPanelListParams>) -> ToolResult<ScreensOut> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let sync = p.sync_from_ui.unwrap_or(false);
            let all = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_screens_sync(ProjectId(id), p.target.as_deref(), sync)?,
                (None, Some(path)) => cfg.file_screens(path, p.target.as_deref())?,
                _ => return Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            };
            let group = p.group.as_deref().map(str::to_lowercase);
            let panels: Vec<ScreenInfo> = all
                .into_iter()
                .filter(|s| group.as_deref().is_none_or(|g| s.group.to_lowercase().starts_with(g) || s.group.to_lowercase().contains(g)))
                .collect();
            Ok(ScreensOut { count: panels.len(), panels })
        })
        .await
    }

    /// Reads objects from a base, master, or popup panel directly from a `.vdz` (`path`) or open project's `.SwxCF` (`project`), without using the clipboard. Supports filters (`kind`, `text`) and pagination (`limit`/`offset`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_panel_objects(&self, Parameters(p): Parameters<VdzPanelObjectsParams>) -> ToolResult<PanelObjectsOut> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let res = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_panel_objects_sync(ProjectId(id), p.target.as_deref(), p.group.as_deref(), &p.panel, p.sync_from_ui)?,
                (None, Some(path)) => cfg.file_panel_objects(path, p.target.as_deref(), p.group.as_deref(), &p.panel)?,
                _ => return Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            };
            let filtered_or_paged = p.kind.is_some() || p.text.is_some() || p.limit.is_some() || p.offset.is_some();
            if !filtered_or_paged {
                return Ok(PanelObjectsOut {
                    target: res.target,
                    panel: res.panel,
                    count: res.count,
                    total: None,
                    truncated: None,
                    objects: res.objects,
                    notes: res.notes,
                });
            }
            let kind = p.kind.as_deref().map(str::to_lowercase);
            let text = p.text.as_deref().map(str::to_lowercase);
            let matched: Vec<PanelObject> = res
                .objects
                .into_iter()
                .filter(|obj| panel_object_matches(obj, kind.as_deref(), text.as_deref()))
                .collect();
            let (objects, total, truncated) = paginate(matched, p.offset, p.limit);
            Ok(PanelObjectsOut {
                target: res.target,
                panel: res.panel,
                count: objects.len(),
                total: Some(total),
                truncated: Some(truncated),
                objects,
                notes: res.notes,
            })
        })
        .await
    }

    /// Lists global actions directly from a `.vdz` (`path`) or open project (`project`), without exporting XML. Supports pagination (`limit`/`offset`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_action_list(&self, Parameters(p): Parameters<VdzActionListParams>) -> ToolResult<ActionsOut> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let all = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_actions_sync(ProjectId(id), p.target.as_deref(), p.sync_from_ui)?,
                (None, Some(path)) => cfg.file_actions(path, p.target.as_deref())?,
                _ => return Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            };
            if p.limit.is_none() && p.offset.is_none() {
                return Ok(ActionsOut { count: all.len(), total: None, truncated: None, actions: all });
            }
            let (actions, total, truncated) = paginate(all, p.offset, p.limit);
            Ok(ActionsOut {
                count: actions.len(),
                total: Some(total),
                truncated: Some(truncated),
                actions,
            })
        })
        .await
    }

    /// Report of panels and their actions read directly from a `.vdz` (`path`) or open project (`project`), without exporting XML.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_panel_report(&self, Parameters(p): Parameters<VdzTargetSourceParams>) -> ToolResult<PanelReportsOut> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let panels = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_panel_reports_sync(ProjectId(id), p.target.as_deref(), p.sync_from_ui)?,
                (None, Some(path)) => cfg.file_panel_reports(path, p.target.as_deref())?,
                _ => return Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            };
            Ok(PanelReportsOut { count: panels.len(), panels })
        })
        .await
    }

    /// Preview legacy repairs for numeric limits, equipment labels and counters. Explicit scale, ETH2 and panel corrections require target. Set dry_run=false and a new save_as to write a verified copy. Never overwrites the source.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_repair(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzRepairRequest>) -> ToolResult<VdzRepairReport> {
        self.blocking_with_progress(ctx, move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_repair(&p)).await
    }

    /// Replay 15 offline heartbeat scenarios. Optional explore checks bounded implications. Use coverage to generate boundary tests, compare.path for paired VDZ regression checks, infer to learn candidate invariants and diagnose for single-input contrasts and simulated correction proposals. With samples and sequence, check state transitions, feedback deadlines, restarts and conflicting requests. Unknown inputs stay unknown. No runtime, PLC connection or project writes.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_simulate(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<SimRequest>) -> ToolResult<SimReport> {
        self.blocking_with_progress(ctx, move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_simulate(&p)).await
    }

    /// Pre-build offline static validator (`path` or `project`): broken links, actions, variables, and scripts.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_validate(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzValidateParams>) -> ToolResult<ValidationReport> {
        self.blocking_with_progress(ctx, move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let opts = ValidateOptions { target: p.target, include_unused: p.include_unused, include_scripts: p.include_scripts };
            match (p.project, &p.path) {
                (Some(id), None) => cfg.validate_project(ProjectId(id), &opts, p.sync_from_ui),
                (None, Some(path)) => cfg.validate_vdz(path, &opts),
                _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            }
        })
        .await
    }

    /// Checks a `.vdz` offline with MCP editor rules (990xx) and Vijeo-Designer 6.3 compiler checks (Feedback Zone + `BuildResult` + `ScriptEngine.dll`), without launching `Vijeo-Frame.exe`.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_validate_offline(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<OfflineValidateParams>) -> ToolResult<BuildResult> {
        self.blocking_with_progress(ctx, move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let res = cfg.validate_offline(&p.path, p.target.as_deref())?;
            Ok(trim_build_output(res, p.include_output))
        })
        .await
    }

    /// Compares offline diagnostics between two `.vdz` files (`before_path` vs `after_path`): added, resolved, unchanged, and `regression`.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_validate_diff(&self, Parameters(p): Parameters<ValidateDiffParams>) -> ToolResult<serde_json::Value> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.validate_diff(&p.before_path, &p.after_path, p.target.as_deref())).await
    }

    /// Diagnoses a `.vdz` offline (including `ScriptEngine.dll`) and returns actionable suggestions (Levenshtein, ExprMgr, capabilities, I/O, security).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_diagnose(&self, Parameters(p): Parameters<DiagnoseParams>) -> ToolResult<serde_json::Value> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.diagnose_offline(&p.path, p.target.as_deref())).await
    }

    /// Audits unused variables, panels, and popups offline + compact cross-reference map.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_unused_audit(&self, Parameters(p): Parameters<UnusedAuditParams>) -> ToolResult<serde_json::Value> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.audit_unused(&p.path, p.target.as_deref())).await
    }

    /// Simulates migrating a target to another HMI model (`new_model`) and reports capability changes and new errors/warnings.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn target_migrate_check(&self, Parameters(p): Parameters<TargetMigrateCheckParams>) -> ToolResult<serde_json::Value> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.check_target_migration(&p.path, &p.target, &p.new_model)).await
    }

    /// Simulates changing a variable's data type (`new_type`) and reports expressions/actions that would break.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn variable_type_impact(&self, Parameters(p): Parameters<VariableTypeImpactParams>) -> ToolResult<serde_json::Value> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.check_variable_type_impact(&p.path, &p.variable, &p.new_type, p.target.as_deref())).await
    }

    /// Previews the impact of renaming a variable (name validity, collisions, and all references).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn variable_rename_preview(&self, Parameters(p): Parameters<VariableRenamePreviewParams>) -> ToolResult<serde_json::Value> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.preview_variable_rename(&p.path, &p.old_name, &p.new_name)).await
    }

    /// Clones a base, master, or popup panel in a `.vdz` without opening Vijeo (supports `group`, `panel_id`, `master_panel_id`, and `empty: true` on base panels). Use `panel_id_map` (old to new IDs) for native image, switch and panel navigation and `skip_on_open_scripts: true` to omit opening scripts. Java text is unchanged.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_clone(&self, Parameters(p): Parameters<VdzPanelCloneRequest>) -> ToolResult<VdzPanelCreateResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_clone(&p)).await
    }

    /// Creates a base panel folder in a `.vdz` without opening Vijeo.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_folder_create(&self, Parameters(p): Parameters<VdzPanelFolderCreateRequest>) -> ToolResult<VdzPanelFolderResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_folder_create(&p)).await
    }

    /// Renames (or repairs a corrupt/empty name on) a base, master, or popup panel folder in a `.vdz` without opening Vijeo. Matches each folder segment by decoded name or storage name (e.g. `Folder0` or `Window\Folder0`) and updates `/Services/NameServer`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_folder_rename(&self, Parameters(p): Parameters<VdzPanelFolderRenameRequest>) -> ToolResult<VdzPanelFolderResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_folder_rename(&p)).await
    }

    /// Reads and/or edits panel `WindowObject` properties (`back_color` `"RRGGBB"`, `description`, `security_group`, `publish_to_webgate` / `publish_to` `"HMIRuntime"`/`"WebGate"`/`"All"`, `panel_id`) directly in a `.vdz`. Omit all edit fields to read current properties without modifying the file. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_panel_props_edit(&self, Parameters(p): Parameters<VdzPanelPropsEditRequest>) -> ToolResult<VdzPanelPropsEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_props_edit(&p)).await
    }

    /// Moves a base, master, or popup panel to another folder (or to root when `dest_folder` is omitted/empty) directly in a `.vdz` without changing its `PanelID` or `name_id`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_move(&self, Parameters(p): Parameters<VdzPanelMoveRequest>) -> ToolResult<VdzPanelMoveResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_move(&p)).await
    }

    /// Deletes a panel folder (`Base Panels`, `Master Panels`, or `Popup Windows`) directly in a `.vdz`. Refuses non-empty folders unless `recursive: true`, prevents deleting the last base panel, and checks `PanelID` references unless `force: true`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_folder_delete(&self, Parameters(p): Parameters<VdzPanelFolderDeleteRequest>) -> ToolResult<VdzPanelFolderDeleteResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_folder_delete(&p)).await
    }

    /// Imports a whole base panel or popup window (including all objects, remapped `LangManagerData` strings & fonts, embedded `BitmapManager` images, and destination variable OID resolution with missing-variable warnings) from another `.vdz` or `.SwxCF` (`from_vdz` + `from_panel`) directly into a `.vdz`. Supports `name`, `folder`, `replace`, `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_import(&self, Parameters(p): Parameters<VdzPanelImportRequest>) -> ToolResult<VdzPanelImportResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_import(&p)).await
    }

    /// Lists target languages (index, name, description, default font, entry count, initial/active flags) from a `.vdz`/`.SwxCF` (`path`) or open project (`project`). Pass `include_translations: true` (with optional `limit`/`offset`) to export all translation rows (`string_id` → `{language: text}`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_language_list(&self, Parameters(p): Parameters<VdzLanguageListParams>) -> ToolResult<VdzLanguageListResult> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let mut res = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_languages(ProjectId(id), p.target.as_deref(), p.include_translations, p.sync_from_ui)?,
                (None, Some(path)) => cfg.file_languages(path, p.target.as_deref(), p.include_translations)?,
                _ => return Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            };
            if let Some(all_rows) = res.translations.take() {
                let (rows, total, truncated) = paginate(all_rows, p.offset, p.limit);
                res.translations = Some(rows);
                res.translations_total = Some(total);
                res.translations_truncated = Some(truncated);
            }
            Ok(res)
        })
        .await
    }

    /// Manages target languages and batch translations directly in a `.vdz` (`LangManagerData`): `add`, `remove`, `rename`, `set_initial`, `set_active`, `set_default_font`, and `import_translations`. Names start with a letter and allow letters, digits and underscores (32 UTF-16 units max). Descriptions and translated resource labels allow up to 255 UTF-16 units. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_language_edit(&self, Parameters(p): Parameters<VdzLanguageEditRequest>) -> ToolResult<VdzLanguageEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_language_edit(&p)).await
    }

    /// Multi-step transactional batch on a `.vdz`: opens `.SwxCF` once in memory, executes `steps` in order (`variables`, `config`, `panel_create`, `panel_clone`, `panel_rename`, `panel_delete`, `panel_props_edit`, `panel_move`, `panel_folder_create`, `panel_folder_rename`, `panel_folder_delete`, `panel_import`, `panel_edit`, `panel_insert` [incl. offline `toolchest_part`], `actions` [incl. native ops], `equipment_add`, `equipment_rename`, `equipment_remove`, `scan_group_edit`, `driver_edit`, `plc_dialog_table`, `alarm_group_edit`, `target_lifecycle`, `security_users`, `recipes`, `data_logging`, `popup_window_edit`, `target_migrate`, `languages`, `resource_edit`, `data_files`, `function_keys`, `peripherals`), optionally validates with `validate_after`, and writes atomically once (clean rollback if any step or validation fails). Example: `{"path":"C:\\p.vdz","steps":[{"step":"panel_create","name":"Pumps"},{"step":"panel_insert","panel":"Pumps","items":[{"create":{"type":"text","text":"OK"},"x":10,"y":10}]}],"validate_after":true}`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_batch(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzBatchRequest>) -> ToolResult<VdzBatchResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_batch(&p)).await
    }

    /// Adds/clones an equipment offline under an existing driver (Modbus TCP, Modbus RTU, SoMachine OMS, or any driver with a template equipment) directly in a `.vdz`, without opening Vijeo. Pass `clone_from` to choose the template equipment, optional `protocol_id`, and `config_overrides` (`{key: value}`) for protocol-specific settings (e.g. `slave_address`, `ip_address`, `port`, `unit_id`). Configure initial scan time via `scan_mode` (`"fast"` 50 ms, `"medium"` 250 ms, `"slow"` 1000 ms, `"user_defined"` with `scan_interval` `MM:SS` in `00:02..=60:00`) or validated `scan_rate_ms`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_equipment_add(&self, Parameters(p): Parameters<VdzEquipmentAddRequest>) -> ToolResult<VdzEquipmentAddResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_equipment_add(&p)).await
    }

    /// Removes an equipment from a driver directly in a `.vdz`, without opening Vijeo (refuses if variables still reference its scan groups to avoid Error 1110, and cleans up `TagDatabase`). Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_equipment_remove(&self, Parameters(p): Parameters<VdzEquipmentRemoveRequest>) -> ToolResult<VdzEquipmentRemoveResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_equipment_remove(&p)).await
    }

    /// Edits (`op: "edit"`, default), adds (`op: "add"` with `name` and optional `clone_from`), or deletes (`op: "delete"`) equipment scan groups directly in a `.vdz`. Supports all 4 Vijeo-Designer 6.3 scan-rate modes (`scan_mode`: `"fast"`=50 ms, `"medium"`=250 ms, `"slow"`=1000 ms, `"user_defined"` with `scan_interval` `MM:SS` in `00:02..=60:00` / `2..=3600` s, default `00:05`, or validated `scan_rate_ms`) and renaming via `new_name`. Target by `equipment` directly (omitting `scan_group` when the equipment has a single scan group) or by `scan_group`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_scangroup_edit(&self, Parameters(p): Parameters<VdzScanGroupEditRequest>) -> ToolResult<VdzScanGroupEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_scangroup_edit(&p)).await
    }

    /// Adds (`op: "add"`, built-in families `modbus_tcp`, `modbus_rtu`, `somachine`), deletes (`op: "delete"`, with optional `force: true` to cascade-remove equipments), or imports (`op: "import"` from another `.vdz`/`.SwxCF` via `from_vdz`, optional `source_target`, `source_driver`, `new_name`, `include_equipments`, `equipment_name_prefix`) an I/O Manager driver directly in a `.vdz`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_driver_edit(&self, Parameters(p): Parameters<VdzDriverEditRequest>) -> ToolResult<VdzDriverEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_driver_edit(&p)).await
    }

    /// Lists (`op: "list"`, default when `equipment` omitted), reads (`op: "read"`, default when `equipment` set without edits), or edits (`op: "edit"`) an equipment's PLC Dialog Table (`enabled`, `start_address`, `read_address`, `cycle_time_ms`, `alarm_group_name`/`alarm_group_id`, `plc_time_format`/`hmi_time_format`, `functions`/`add_functions`/`remove_functions`, `alarm_table_size`, `free_format_print_table_size`) directly in a `.vdz`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_plc_dialog_table(&self, Parameters(p): Parameters<VdzPlcDialogTableRequest>) -> ToolResult<VdzPlcDialogTableResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_plc_dialog_table(&p)).await
    }

    /// Renders a panel (base, popup, or master) from a `.vdz`/`.SwxCF` (`path`) or open project (`project`) to SVG 1.1 (and optionally PNG via `save_png` or `include_image: true`), detecting out-of-bounds or overlapping objects (`layout_issues`). With `save_svg`, `save_png`, or `include_image: true`, omits SVG from the JSON unless `include_svg: true`.
    #[tool(annotations(read_only_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_panel_render(&self, Parameters(p): Parameters<VdzPanelRenderParams>) -> Result<CallToolResult, CallToolResult> {
        let Json(mut res) = self
            .blocking(move |b| {
                let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
                match (p.project, &p.path) {
                    (Some(id), None) => cfg.render_project_panel(ProjectId(id), &p.options, p.sync_from_ui),
                    (None, Some(path)) => cfg.render_file_panel(path, &p.options),
                    _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
                }
            })
            .await?;
        let png_base64 = res.png_base64.take();
        let value = serde_json::to_value(&res)
            .map_err(|e| error_result(&VijeoError::Internal(format!("failed to serialize result: {e}"))))?;
        let json = serde_json::to_string(&value)
            .map_err(|e| error_result(&VijeoError::Internal(format!("failed to serialize result: {e}"))))?;
        let mut content = vec![ContentBlock::text(json)];
        if let Some(b64) = png_base64 {
            content.push(ContentBlock::image(b64, "image/png"));
        }
        let mut out = CallToolResult::success(content);
        out.structured_content = Some(value);
        Ok(out)
    }

    /// Offline semantic comparison between two `.vdz`/`.SwxCF` files (`path_a` vs `path_b`): targets, network/driver/equipment config, variables, screens, graphical objects, actions, and scripts. Use `summary_only: true` for a fast summary without objects or scripts.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_diff(&self, Parameters(p): Parameters<VdzDiffParams>) -> ToolResult<VdzDiffResult> {
        self.blocking(move |b| {
            let opts = VdzDiffOptions {
                target: p.target,
                include_objects: !p.summary_only && p.include_objects,
                include_scripts: !p.summary_only && p.include_scripts,
            };
            ops(b.config(), Capability::OfflineVariables, b)?.diff_vdz(&p.path_a, &p.path_b, &opts)
        })
        .await
    }

    /// Exports complete technical documentation in Markdown from a `.vdz`/`.SwxCF` (`path`) or open project (`project`): targets, network, drivers/equipment, variables, alarms, screens, actions, scripts, and cross-references. With `save_to`, writes the `.md` file to disk.
    #[tool(annotations(read_only_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_doc_export(&self, Parameters(p): Parameters<VdzDocExportParams>) -> ToolResult<VdzDocExportResult> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => cfg.export_project_docs(ProjectId(id), &p.options, p.sync_from_ui),
                (None, Some(path)) => cfg.export_file_docs(path, &p.options),
                _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            }
        })
        .await
    }

    /// Creates, updates, or deletes global and panel actions (`add_global`, `update_global`, `delete_global`, `add_panel_action`, `update_panel_action`, `delete_panel_action`) directly in a `.vdz`, supporting both full structured native operations (`bit_set`/`set`, `bit_reset`/`reset`, `bit_toggle`/`toggle`, `bit_momentary_on`/`momentary_on`, `bit_momentary_off`/`momentary_off`, `word_set`/`add`/`subtract`/`and`/`or`/`xor`, `string_overwrite`/`add`, `change_panel`, `previous_panel`, `open_popup`, `close_popup`, `play_sound`, `stop_sound`, `beep`, `login`/`logout`, `lock_input`/`unlock_input`, `restart_runtime`/`exit_runtime`, `configuration`, `event_log`, `open_alarm_panel`, `controller_start`/`stop`, `backlight_color`, `set_language`, `set_system_language`, `delay`, `alarm_summary`, `decision`, `other`) and compiled `script` operations via `vijeo-script-x86.exe`. Supports `save_as`, `overwrite`, `dry_run`, and `validate: true` (returns `validation_diff`).
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_action_edit(&self, Parameters(p): Parameters<VdzActionEditRequest>) -> ToolResult<VdzActionEditResult> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let want_validate = p.validate.unwrap_or(false) && !p.dry_run;
            let before = if want_validate {
                cfg.validate_offline(&p.path, p.target.as_deref()).ok()
            } else {
                None
            };
            let mut res = cfg.vdz_action_edit(&p)?;
            if let Some(before_res) = before {
                if res.written {
                    if let Ok(after_res) = cfg.validate_offline(&res.path, p.target.as_deref()) {
                        let diff = diff_build_results(&before_res, &after_res);
                        res.validation_diff = serde_json::to_value(diff).ok();
                    }
                }
            }
            Ok(res)
        })
        .await
    }

    /// Lists (`op: "list"`), validates (`op: "validate"`), or recompiles (`op: "recompile"`, with optional `dry_run`/`save_as`/`overwrite`) all scripts in a target (global actions, panel actions, and switches) offline. Reports `supports_user_functions: false` per Vijeo-Designer 6.3 (no standalone User Functions / Script Library subsystem exists in `.SwxCF`).
    #[tool(annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_scripts(&self, Parameters(p): Parameters<VdzScriptsRequest>) -> ToolResult<VdzScriptsResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_scripts(&p)).await
    }

    /// Reads target subsystems offline from a `.vdz`/`.SwxCF` (`path`) or open project (`project`): security (groups, users, password policy), recipes (detailed groups, manager settings, ingredients with variables/limits/editability, recipes), data logging (`data_logging`), alarm groups (`alarms`), and resource libraries (`resources`: `TextLibrary`, `ColorLibrary`, `ImageLibrary`, `FontLibrary`, `managed_bitmaps`). Filter with `section`.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_subsystems(&self, Parameters(p): Parameters<VdzSubsystemsParams>) -> ToolResult<VdzSubsystemsResult> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => cfg.project_subsystems(ProjectId(id), p.target.as_deref(), p.section, p.sync_from_ui),
                (None, Some(path)) => cfg.file_subsystems(path, p.target.as_deref(), p.section),
                _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            }
        })
        .await
    }

    /// Creates, edits, or deletes target ResourceLibrary entries (`add_text`, `edit_text`, `delete_text`, `add_color`, `edit_color`, `delete_color`, `add_image`, `edit_image`, `delete_image`) directly in a `.vdz` (`ResourceManagerStream` + `BitmapManagerData` + `LangManagerData`). Names start with a letter, contain only letters and digits (32 UTF-16 units max) and must be unique across libraries. New lists require 1 to 255 states. Text and image lists use unique signed 32-bit integer triggers. Resource blink is 0 (None), 1 (Slow) or 2 (Fast). Omit pattern for plain color lists. Labels allow up to 255 UTF-16 units per language. Check variable types and quote literal text in timestamps. Image states support `empty`, `existing_bitmap_id`, `existing_bitmap_key`, `import_file` (PNG/JPEG/BMP on disk), or `import_base64`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_resource_edit(&self, Parameters(p): Parameters<VdzResourceEditRequest>) -> ToolResult<VdzResourceEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_resource_edit(&p)).await
    }

    /// Browses/searches (`op: "list"`, with optional `filter`, `category`, `roots`, `limit`/`offset`) and inspects (`op: "inspect"`, with `part_path` as addressable path or `Category\PartName`/`Category\PartNNN` query) installed Vijeo-Designer 6.3 Toolchest parts offline, returning widget trees, SmartObject definitions, bindable parameters, texts, embedded bitmaps, and `insertable_offline` status.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_toolchest(&self, Parameters(p): Parameters<VdzToolchestRequest>) -> ToolResult<VdzToolchestResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_toolchest(&p)).await
    }

    /// Lists (`op: "list"`), adds (`op: "add"`), deletes (`op: "delete"`), or edits properties (`op: "edit_properties"`) of target DataFiles (`sound`, `text`, `video`, `browser`, `fep`) directly in a `.vdz`, keeping `.SwxCF` `DataFileList/*` and `.vdz` `DataFilesBackup/T_<N>/*` synchronized. Supports `source_path`, `content_text`, or `content_base64`, plus `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_data_files(&self, Parameters(p): Parameters<VdzDataFilesRequest>) -> ToolResult<VdzDataFilesResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_data_files(&p)).await
    }

    /// Lists or edits target hardware FunctionKeys (`op: "list"`, `op: "edit_key"` for `F1`..`F26`/`System`/`Print` with `when_touch`/`while_touch`/`when_release` actions, interlock, security group, hold delay, or `remove: true`) and IlluminatedSwitches (`op: "list_illuminated"`, `op: "edit_illuminated"` for switches `1..=5`) directly in a `.vdz`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_function_keys(&self, Parameters(p): Parameters<VdzFunctionKeysRequest>) -> ToolResult<VdzFunctionKeysResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_function_keys(&p)).await
    }

    /// Reads (`op: "read"`) or edits (`op: "edit"`) target peripherals offline in a `.vdz`: `backlight_timezone` (backlight saver/timeout/color/brightness, TimeZone & DST, USB keyboard/mouse, panel touch), `email` (SMTP servers and recipient groups), `printer` (serial/LPR/IPP/USB driver, paper size/orientation/margins), and read-only `forms` metadata. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_peripherals(&self, Parameters(p): Parameters<VdzPeripheralsRequest>) -> ToolResult<VdzPeripheralsResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_peripherals(&p)).await
    }

    /// Adds (`op: "add"`), edits (`op: "edit"`), or deletes (`op: "delete"`, with optional `force: true` to unbind referencing variables) alarm groups directly in a `.vdz` (`Alarms/AlarmUnitManager`, `Alarms/AlarmUnits`, `TagDatabase`, and `LangManagerData`). Supports all `AlarmGroupChanges` fields (`new_name`, `description`, `history_records`, `log_records`, `alarm_behavior`, `save_to_file`, `data_location`, `save_to_subfolder`, `auto_increment`, `alarm_data_sharing`, `alarm_dynamic_enabled`, `alarm_update_dynamic_text`), `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_alarm_group_edit(&self, Parameters(p): Parameters<VdzAlarmGroupEditRequest>) -> ToolResult<VdzAlarmGroupEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_alarm_group_edit(&p)).await
    }

    /// Lists (`op: "list"`), deep-clones (`op: "clone"`, with `new_name` and optional `new_model` via Vijeo catalog or explicit `family`/`model`/`width`/`height`/`display_unit_index`/`color_mode`), or deletes (`op: "delete"`, refusing to delete the last remaining target) targets directly in a `.vdz` offline. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_target_lifecycle(&self, Parameters(p): Parameters<VdzTargetLifecycleRequest>) -> ToolResult<VdzTargetLifecycleResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_target_lifecycle(&p)).await
    }

    /// Creates, modifies, or deletes security users, groups, target security config, and password policy (`add`, `set`, `remove`, `add_group`, `set_group`, `remove_group`, `set_config` incl. logout panels, inactivity timeout, mode, `secured_object_display`, `webgate_security`, `data_manager_security`, `download_security`, and `set_password_policy`) directly in a `.vdz`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_security_user_edit(&self, Parameters(p): Parameters<VdzSecurityUserEditRequest>) -> ToolResult<VdzSecurityUserEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_security_user_edit(&p)).await
    }

    /// Edits a popup window's geometry (`width`, `height`, `top`, `left`) and display properties (`mode` `"Persistent"`/`"PanelOnly"`, `always_on_top`, `window_style` `"None"`/`"FrameOnly"`/`"FrameWithTitleBar"`, `lock_out_base_panel`, `description`) directly in a `.vdz` (`PageListProperties`). Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_popup_window_edit(&self, Parameters(p): Parameters<VdzPopupWindowEditRequest>) -> ToolResult<VdzPopupWindowEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_popup_window_edit(&p)).await
    }

    /// Migrates a target's hardware model, family, screen resolution, display unit, and color mode directly in a `.vdz` (`PrimaryTarget/Document`, e.g. `HMIG3U` → `HMIGTO2310`). Also returns capability changes and diagnostic diff (`new_diagnostics`/`resolved_diagnostics`). Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn target_migrate(&self, Parameters(p): Parameters<TargetMigrateRequest>) -> ToolResult<TargetMigrateResult> {
        self.blocking(move |b| ops(b.config(), Capability::ConfigEdit, b)?.target_migrate(&p)).await
    }

    /// Creates, modifies, or deletes recipes, recipe groups, ingredients, and manager settings (`add_group`, `delete_group`, `edit_group`, `edit_manager`, `add_ingredient`, `remove_ingredient`, `edit_ingredient`, `add_recipe`, `set_recipe`, `delete_recipe`, `rename_group`) directly in a `.vdz`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_recipes_edit(&self, Parameters(p): Parameters<VdzRecipesEditRequest>) -> ToolResult<VdzRecipesEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_recipes_edit(&p)).await
    }

    /// Creates, modifies, or deletes data logging groups and schedule (`add_group`, `set_group`, `delete_group`, `set_schedule`) directly in a `.vdz`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_datalogging_edit(&self, Parameters(p): Parameters<VdzDataLoggingEditRequest>) -> ToolResult<VdzDataLoggingEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_datalogging_edit(&p)).await
    }

    /// Builds the entire project (`project` or `path`). Returns errors, warnings, and messages (pass `include_output: true` for the raw log; with `preflight: true` and `path`, validates offline in <100 ms and skips launching Vijeo-Frame if errors are found).
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_build(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<BuildParams>) -> ToolResult<BuildResult> {
        self.blocking_with_progress(ctx, move |b| {
            let ops_b = ops(b.build(), Capability::Build, b)?;
            let res = match (p.project, &p.path) {
                (Some(id), None) => ops_b.build_project(ProjectId(id))?,
                (None, Some(path)) => {
                    if p.preflight.unwrap_or(false) {
                        if let Some(cfg) = b.config() {
                            let mut pre = cfg.validate_offline(path, None)?;
                            if pre.errors > 0 {
                                pre.notes.push("offline preflight failed: skipped launching Vijeo-Frame.exe".into());
                                return Ok(trim_build_output(pre, p.include_output));
                            }
                        }
                    }
                    ops_b.build_file(path, None)?
                }
                _ => return Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            };
            Ok(trim_build_output(res, p.include_output))
        })
        .await
    }

    /// Builds a single target (`project` or `path`). Returns errors, warnings, and messages (pass `include_output: true` for the raw log; with `preflight: true` and `path`, validates offline in <100 ms and skips launching Vijeo-Frame if errors are found).
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn target_build(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<TargetBuildParams>) -> ToolResult<BuildResult> {
        self.blocking_with_progress(ctx, move |b| {
            let ops_b = ops(b.build(), Capability::Build, b)?;
            let res = match (p.project, &p.path) {
                (Some(id), None) => ops_b.build_target(ProjectId(id), &p.target)?,
                (None, Some(path)) => {
                    if p.preflight.unwrap_or(false) {
                        if let Some(cfg) = b.config() {
                            let mut pre = cfg.validate_offline(path, Some(&p.target))?;
                            if pre.errors > 0 {
                                pre.notes.push("offline preflight failed: skipped launching Vijeo-Frame.exe".into());
                                return Ok(trim_build_output(pre, p.include_output));
                            }
                        }
                    }
                    ops_b.build_file(path, Some(&p.target))?
                }
                _ => return Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            };
            Ok(trim_build_output(res, p.include_output))
        })
        .await
    }

    /// Current contents of the output window (Feedback Zone) for the project instance.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_messages(&self, Parameters(p): Parameters<ProjectParam>) -> ToolResult<FeedbackLog> {
        self.blocking(move |b| ops(b.build(), Capability::Build, b)?.feedback(ProjectId(p.project))).await
    }

    /// Drivers, equipment (with `scan_group_details`: name, storage, `scan_mode`, `scan_interval`, `scan_rate_display`, `scan_rate_ms`, `data_sharing`), download properties, startup/time settings, extended target settings (`extended`: buzzer, startup delay, download method, WebServer, WebGate, DataSharing, Remote Display), and secondary target settings (`secondary`: DHCP/DNS, DataLocations, SRAM flush rate, low-space notification, Windows control, Design'Air port) of each target (`project` or `path`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn target_config(&self, Parameters(p): Parameters<TargetConfigParams>) -> ToolResult<ProjectConfig> {
        self.blocking(move |b| {
            let c = ops(b.config(), Capability::ProjectConfig, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => c.project_config(ProjectId(id), p.target.as_deref()),
                (None, Some(path)) => c.file_config(path, p.target.as_deref()),
                _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            }
        })
        .await
    }

    /// For the static BloqueoComandosPorIP policy, download.ip_address also updates the matching startup allowlist (source and compiled). A blank lock stays disabled.
    /// Edits offline in a `.vdz`: ETH1 (`download`), ETH2 (`eth2`), target properties/rename/initial panel/welcome screen/time management (`props`), extended target settings (`extended`: buzzer, startup delay, code integrity, to_configuration, control_time_slice, download_method, include_editor_project, preserve_generated_data, set_ip_at_runtime, allow_ftp_at_runtime, target_host_name, web_server_enabled/port, file_browser_enabled, webgate_enabled/initial_panel_id/inactivity_timeout_min, data_sharing_enabled/port, remote_display_enabled/view_only, target_discovery_enabled), secondary target settings (`secondary`: DHCP/DNS for ETH1/ETH2, DataLocations, SRAM flush rate, low-space notification, discard_queued_writes, disable_key_control, hide_mouse_cursor, runtime_always_on_top, vjda_port, remote_save_password), driver settings (`drivers`), and equipment (`equipment`, incl. renaming via `new_name`, serial/IEC/backup, and scan rate `scan_mode`/`scan_interval`/`scan_rate_ms`). Supports `dry_run` and `validate: true` (returns `validation_diff`).
    #[tool(annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn target_config_set(&self, Parameters(p): Parameters<TargetConfigSetParams>) -> ToolResult<ConfigEditResult> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::ConfigEdit, b)?;
            let want_validate = p.validate.unwrap_or(false) && !p.dry_run;
            let before = if want_validate {
                cfg.validate_offline(&p.path, p.target.as_deref()).ok()
            } else {
                None
            };
            let mut res = cfg.edit_file_config_extended(&p.path, p.target.as_deref(), &p.changes, p.save_as.as_deref(), p.overwrite, p.dry_run)?;
            if let Some(before_res) = before {
                if res.written {
                    let after_target = p.target.as_ref().map(|_| res.target.name.as_str());
                    if let Ok(after_res) = cfg.validate_offline(&res.path, after_target) {
                        let diff = diff_build_results(&before_res, &after_res);
                        res.validation_diff = serde_json::to_value(diff).ok();
                    }
                }
            }
            Ok(res)
        })
        .await
    }

    /// Exports the open project as XML (`<dir>\<project>.vxml` + images folder).
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_export_xml(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ExportXmlParams>) -> ToolResult<XmlExportResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.reports(), Capability::Reports, b)?.export_xml(ProjectId(p.project), &p.dir, p.overwrite)).await
    }

    /// Lists variables directly from a `.vdz` (`path`) or open project (`project`), with filters (`folder`, `data_type`, `has_alarm`, `source`, `text`) and pagination (`limit`/`offset`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_variable_list(&self, Parameters(p): Parameters<VdzVariableListParams>) -> ToolResult<VariablesOut> {
        self.blocking(move |b| {
            let text = p.text.as_deref().map(str::to_lowercase);
            let folder_prefix = p.folder.as_deref().map(|f| {
                let trimmed = f.trim().trim_end_matches('.');
                format!("{}.", trimmed.to_lowercase())
            });
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let (target, elements, system, sync) = (p.target.as_deref(), p.include_elements, p.include_system, p.sync_from_ui.unwrap_or(false));
            let all = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_variables_sync(ProjectId(id), target, elements, system, sync)?,
                (None, Some(path)) => cfg.file_variables(path, target, elements, system)?,
                _ => return Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            };
            let filtered: Vec<VariableInfo> = all
                .into_iter()
                .filter(|v| p.source.as_deref().is_none_or(|s| v.source.eq_ignore_ascii_case(s)))
                .filter(|v| p.data_type.as_deref().is_none_or(|dt| v.data_type.eq_ignore_ascii_case(dt)))
                .filter(|v| {
                    folder_prefix.as_deref().is_none_or(|pref| v.name.to_lowercase().starts_with(pref))
                })
                .filter(|v| {
                    p.has_alarm.is_none_or(|want| {
                        let has = v.extra.contains_key("Alarm") || v.extra.contains_key("AlarmMessage");
                        has == want
                    })
                })
                .filter(|v| {
                    text.as_deref().is_none_or(|t| {
                        v.name.to_lowercase().contains(t) || v.description.as_deref().is_some_and(|d| d.to_lowercase().contains(t))
                    })
                })
                .collect();
            let (variables, total, truncated) = paginate(filtered, p.offset, p.limit);
            let returned = variables.len();
            Ok(VariablesOut { count: returned, total, returned, truncated, variables })
        })
        .await
    }

    /// Edits variables, folders, and user data types (UDTs) offline in a `.vdz`: `add`/`set` (incl. optional in-place `data_type` retype, `sharing`, `retentive`, `input_range`, `data_scaling`, BOOL and numeric alarms `lolo`/`lo`/`hi`/`hihi`/`deadband`/`target`/`minor`/`major`), `retype` (in-place variable data type change preserving `var_id`), `clone`, `delete`, `rename`, `rename_folder`, `move`, `move_folder`, `delete_alarm`, `add_folder`, `delete_folder`, `add_data_type`, `edit_data_type` (`new_name`, `add_members`, `remove_members`, `rename_members`, `retype_members`), `delete_data_type` (`force`), `add_structure_variable`, `add_indirect`, `set_indirect_template`, `add_alarm_group`, `rename_alarm_group`. Supports `validate: true` (returns `validation_diff`). See resource `vijeo://guide/variables-and-scripts`. Example: `{"path":"C:\\p.vdz","edits":[{"op":"add","name":"Plant.Temp","data_type":"REAL","initial_value":20.0}],"dry_run":true}`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_variable_edit(&self, Parameters(p): Parameters<VariablesEditRequest>) -> ToolResult<VariablesEditResult> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let want_validate = p.validate.unwrap_or(false) && !p.dry_run;
            let before = if want_validate {
                cfg.validate_offline(&p.path, p.target.as_deref()).ok()
            } else {
                None
            };
            let mut res = cfg.edit_file_variables(&p)?;
            if let Some(before_res) = before {
                if res.written {
                    if let Ok(after_res) = cfg.validate_offline(&res.path, p.target.as_deref()) {
                        let diff = diff_build_results(&before_res, &after_res);
                        res.validation_diff = serde_json::to_value(diff).ok();
                    }
                }
            }
            Ok(res)
        })
        .await
    }

    /// Exports variables offline from a `.vdz`/`.SwxCF` to Vijeo-Designer 6.3 CSV format (round-trippable with `variables_import`). Supports filtering by `folder`, `source` (`Internal`/`External`), `equipment`, `prefix`, `include_system`, `include_indirect`, and optional `save_to` path (with `overwrite`) to write the CSV directly to disk.
    #[tool(annotations(read_only_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_variable_export_csv(&self, Parameters(p): Parameters<VdzVariableExportCsvRequest>) -> ToolResult<VdzVariableExportCsvResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_variable_export_csv(&p)).await
    }

    /// Checks whether a variable exists and its data type in an open project (`project`) or directly in a `.vdz` (`path`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn variable_lookup(&self, Parameters(p): Parameters<VariableLookupParams>) -> ToolResult<VariableLookup> {
        self.blocking(move |b| {
            let vars = ops(b.variables(), Capability::VariableLookup, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => {
                    let target = p.target.as_deref().ok_or_else(|| VijeoError::invalid("target", "required with project"))?;
                    vars.lookup(ProjectId(id), target, &p.name)
                }
                (None, Some(path)) => vars.file_lookup(path, p.target.as_deref(), &p.name),
                _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            }
        })
        .await
    }

    /// Variable cross-references (`path` or `project`), unused variables (`only_unused`), and broken links (`only_broken`), with pagination (`limit`/`offset`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_cross_references(&self, Parameters(p): Parameters<VdzCrossReferencesParams>) -> ToolResult<XrefOut> {
        self.blocking(move |b| {
            if p.only_unused && p.only_broken {
                return Err(VijeoError::invalid("only_unused/only_broken", "specify at most one of the two"));
            }
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let (target, system, sync) = (p.target.as_deref(), p.include_system, p.sync_from_ui.unwrap_or(false));
            let usage = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_usage_sync(ProjectId(id), target, system, sync)?,
                (None, Some(path)) => cfg.file_usage(path, target, system)?,
                _ => return Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            };
            let text = p.variable.as_deref().map(str::to_lowercase);
            let wanted = |name: &str| text.as_deref().is_none_or(|t| name.to_lowercase().contains(t));
            let (references, unused_refs): (Vec<CrossReference>, Vec<CrossReference>) =
                usage.references.into_iter().filter(|r| wanted(&r.variable)).partition(|r| !r.references.is_empty());
            let unused_all: Vec<String> = unused_refs.into_iter().map(|r| format!("{}/{}", r.target, r.variable)).collect();
            let broken_all: Vec<BrokenLink> = usage.broken.into_iter().filter(|l| wanted(&l.name)).collect();
            let paginated = p.limit.is_some() || p.offset.is_some();

            if p.only_unused {
                let (unused, total, truncated) = paginate(unused_all, p.offset, p.limit);
                return Ok(XrefOut {
                    count: 0,
                    total: paginated.then_some(total),
                    truncated: paginated.then_some(truncated),
                    references: Vec::new(),
                    unused,
                    broken: Vec::new(),
                });
            }
            if p.only_broken {
                let (broken, total, truncated) = paginate(broken_all, p.offset, p.limit);
                return Ok(XrefOut {
                    count: 0,
                    total: paginated.then_some(total),
                    truncated: paginated.then_some(truncated),
                    references: Vec::new(),
                    unused: Vec::new(),
                    broken,
                });
            }
            let (references, total, truncated) = paginate(references, p.offset, p.limit);
            Ok(XrefOut {
                count: references.len(),
                total: paginated.then_some(total),
                truncated: paginated.then_some(truncated),
                references,
                unused: unused_all,
                broken: broken_all,
            })
        })
        .await
    }

    /// Checks scripts in an open project (`project`), an offline `.vdz` (`path`), or a standalone `script` snippet, using the Vijeo compiler and static rules.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn script_lint(&self, Parameters(p): Parameters<ScriptLintParams>) -> ToolResult<ScriptLintOut> {
        self.blocking(move |b| {
            let reports = ops(b.reports(), Capability::ScriptLint, b)?;
            let all = match (p.project, &p.path) {
                (Some(id), None) => reports.lint_scripts(ProjectId(id), p.target.as_deref(), p.script.as_deref())?,
                (None, Some(path)) => reports.lint_file_scripts(path, p.target.as_deref(), p.script.as_deref())?,
                _ => return Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            };
            let count = |s| all.iter().flat_map(|l| &l.issues).filter(|i| i.severity == s).count();
            let (errors, warnings) = (count(MessageSeverity::Error), count(MessageSeverity::Warning));
            let scripts_checked = all.len();
            let not_compiled = all.iter().filter(|l| l.compiles.is_none()).count();
            let scripts = all.into_iter().filter(|l| p.include_clean || !l.issues.is_empty() || l.compiles.is_none()).collect();
            Ok(ScriptLintOut { scripts_checked, errors, warnings, not_compiled, scripts })
        })
        .await
    }

    /// Opens a panel (base, popup, or master/model) of the project in the Vijeo window (like double-clicking in the Navigator) so the user can
    /// view or edit it. Does not modify the project.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn project_goto(&self, Parameters(p): Parameters<GotoParams>) -> ToolResult<GotoOut> {
        self.blocking(move |b| {
            Ok(GotoOut {
                opened: ops(b.targets(), Capability::PanelOpen, b)?.open_panel_in_group(
                    ProjectId(p.project),
                    &p.target,
                    p.group.as_deref(),
                    &p.panel,
                )?,
            })
        })
        .await
    }

    /// Creates an empty base panel (`kind: "base"`, default), a new popup window (`kind: "popup"`, with empty inner `Panel1`), or an empty master panel (`kind: "master"`, offline `path` mode) offline in a `.vdz` (`path`, with `folder`/`save_as`/`overwrite`/`dry_run`) or in an open project (`project`).
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_create(&self, Parameters(p): Parameters<PanelCreateParams>) -> ToolResult<PanelCreateOut> {
        let offline_only = self.state.profile.is_offline_only();
        self.blocking(move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("server is running in --offline-only mode: use `path` instead of `project`".into()));
                }
                let target = p.target.as_deref().ok_or_else(|| VijeoError::invalid("target", "required with project"))?;
                let c = ops(b.targets(), Capability::PanelCreate, b)?.create_panel(ProjectId(id), target, p.kind, p.name.as_deref())?;
                Ok(PanelCreateOut {
                    path: c.path,
                    name: c.name,
                    panel_id: c.panel_id,
                    target: Some(target.to_owned()),
                    group: None,
                    vdz_path: None,
                    written: None,
                    notes: Vec::new(),
                })
            }
            (None, Some(path)) => {
                let name = p.name.ok_or_else(|| VijeoError::invalid("name", "required with path"))?;
                let req = VdzPanelCreateRequest {
                    path,
                    target: p.target,
                    kind: p.kind,
                    name,
                    folder: p.folder,
                    save_as: p.save_as,
                    overwrite: p.overwrite,
                    dry_run: p.dry_run,
                };
                let r = ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_create(&req)?;
                Ok(PanelCreateOut {
                    path: r.panel_path,
                    name: r.name,
                    panel_id: r.id,
                    target: Some(r.target),
                    group: Some(r.group),
                    vdz_path: Some(r.path),
                    written: Some(r.written),
                    notes: r.notes,
                })
            }
            _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
        })
        .await
    }

    /// Renames a panel or popup window (including multi-panel, 0-panel, and unnamed/corrupt popup windows via `kind: "popup"` and name, `W<id>`, `UniqueNameK`, or `""`) offline in a `.vdz` (`path`, with `save_as`/`overwrite`/`dry_run`) or in an open project (`project`). Its ID does not change.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_rename(&self, Parameters(p): Parameters<PanelRenameParams>) -> ToolResult<PanelRenameOut> {
        let offline_only = self.state.profile.is_offline_only();
        self.blocking(move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("server is running in --offline-only mode: use `path` instead of `project`".into()));
                }
                let target = p.target.as_deref().ok_or_else(|| VijeoError::invalid("target", "required with project"))?;
                let r = ops(b.targets(), Capability::PanelManage, b)?.rename_panel(ProjectId(id), target, p.kind, &p.panel, &p.new_name)?;
                Ok(PanelRenameOut {
                    target: r.target,
                    kind: Some(r.kind),
                    group: None,
                    old_path: r.old_path,
                    path: r.path,
                    name: r.name,
                    id: r.id,
                    vdz_path: None,
                    written: None,
                    notes: r.notes,
                })
            }
            (None, Some(path)) => {
                let group = p.group.or_else(|| match p.kind {
                    PanelKind::Popup => Some("Popup Windows".to_owned()),
                    PanelKind::Master => Some("Master Panels".to_owned()),
                    PanelKind::Base => None,
                });
                let kind = (p.kind == PanelKind::Popup && !p.panel.contains('\\') && !p.panel.contains('/'))
                    .then_some(PanelKind::Popup);
                let req = VdzPanelRenameRequest {
                    path,
                    target: p.target,
                    kind,
                    group,
                    panel: p.panel,
                    new_name: p.new_name,
                    save_as: p.save_as,
                    overwrite: p.overwrite,
                    dry_run: p.dry_run,
                };
                let r = ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_rename(&req)?;
                Ok(PanelRenameOut {
                    target: r.target,
                    kind: None,
                    group: Some(r.group),
                    old_path: r.old_path,
                    path: r.panel_path,
                    name: r.name,
                    id: r.id,
                    vdz_path: Some(r.path),
                    written: Some(r.written),
                    notes: r.notes,
                })
            }
            _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
        })
        .await
    }

    /// Deletes a panel or popup window offline in a `.vdz` (`path`, with `save_as`/`overwrite`/`dry_run`) or in an open project (`project`). Refuses if references exist unless `force: true`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_delete(&self, Parameters(p): Parameters<PanelDeleteParams>) -> ToolResult<PanelDeleteOut> {
        let offline_only = self.state.profile.is_offline_only();
        self.blocking(move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("server is running in --offline-only mode: use `path` instead of `project`".into()));
                }
                let target = p.target.as_deref().ok_or_else(|| VijeoError::invalid("target", "required with project"))?;
                let r = ops(b.targets(), Capability::PanelManage, b)?.delete_panel(ProjectId(id), target, p.kind, &p.panel, p.force)?;
                Ok(PanelDeleteOut {
                    target: r.target,
                    kind: Some(r.kind),
                    group: None,
                    path: r.path,
                    name: None,
                    id: None,
                    vdz_path: None,
                    written: None,
                    dangling_references: r.dangling_references,
                    notes: r.notes,
                })
            }
            (None, Some(path)) => {
                let group = p.group.or_else(|| match p.kind {
                    PanelKind::Popup => Some("Popup Windows".to_owned()),
                    PanelKind::Master => Some("Master Panels".to_owned()),
                    PanelKind::Base => None,
                });
                let req = VdzPanelDeleteRequest {
                    path,
                    target: p.target,
                    group,
                    panel: p.panel,
                    force: p.force,
                    save_as: p.save_as,
                    overwrite: p.overwrite,
                    dry_run: p.dry_run,
                };
                let r = ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_delete(&req)?;
                Ok(PanelDeleteOut {
                    target: r.target,
                    kind: None,
                    group: Some(r.group),
                    path: r.panel_path,
                    name: Some(r.name),
                    id: Some(r.id),
                    vdz_path: Some(r.path),
                    written: Some(r.written),
                    dangling_references: r.dangling_references,
                    notes: r.notes,
                })
            }
            _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
        })
        .await
    }

    /// Adds a communication equipment (PLC, drive, etc.) to a target in an open project: under an existing driver
    /// (by its project name, as shown in target_config) or a new driver (Vijeo's New Driver dialog name), with its
    /// name and, for network equipment such as Modbus TCP, IP and Unit ID. Returns the resulting driver state
    /// (equipment, addresses). Run project_save afterwards.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn equipment_add(&self, Parameters(p): Parameters<EquipmentAddRequest>) -> ToolResult<EquipmentAddResult> {
        self.blocking(move |b| ops(b.targets(), Capability::EquipmentAdd, b)?.add_equipment(&p)).await
    }

    /// Validates a project XML (.vxml) against the installation's public.xsd without launching Vijeo. Returns errors
    /// with line and column numbers plus a summary grouped by message.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn xml_validate(&self, Parameters(p): Parameters<XmlValidateParams>) -> ToolResult<XmlValidation> {
        self.blocking(move |b| ops(b.files(), Capability::XmlValidate, b)?.validate_xml(&p.path, p.max_issues.unwrap_or(50))).await
    }

    /// Writes a variables CSV in Vijeo's Export Variables format, ready for Variables › Import Variables.
    /// Validates types, addresses, initial values, and alarms; with `project`, warns about existing names and
    /// unknown scan groups. Does not import anything into the project.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn variables_generate_csv(&self, Parameters(p): Parameters<VariableCsvRequest>) -> ToolResult<VariableCsvResult> {
        self.blocking(move |b| ops(b.files(), Capability::VariableCsv, b)?.variables_csv(&p)).await
    }

    /// Bulk-imports variables from CSV (`csv` / `csv_text`) or `variables`: offline into a `.vdz` (`path`, with `save_as`/`overwrite`/`dry_run`) or into an open project (`project`, via UI `Import Variables`).
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn variables_import(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VariablesImportParams>) -> ToolResult<VariablesImportOut> {
        let offline_only = self.state.profile.is_offline_only();
        self.blocking_with_progress(ctx, move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("server is running in --offline-only mode: use `path` instead of `project`".into()));
                }
                if p.csv_text.is_some() {
                    return Err(VijeoError::invalid("csv_text", "only available with `path` (offline); with `project` use `csv` or `variables`"));
                }
                let req = VariableImportRequest {
                    project: ProjectId(id),
                    target: p.target,
                    csv: p.csv,
                    variables: p.variables,
                    language: p.language,
                    replace_existing: p.replace_existing,
                };
                let r = ops(b.variables(), Capability::VariableImport, b)?.import_csv(&req)?;
                Ok(VariablesImportOut {
                    target: r.target,
                    path: None,
                    written: None,
                    added: None,
                    updated: None,
                    skipped: Vec::new(),
                    folders_created: None,
                    csv: Some(r.csv),
                    imported: r.imported,
                    feedback: r.feedback,
                    warnings: r.warnings,
                    notes: r.notes,
                })
            }
            (None, Some(path)) => {
                let req = VdzVariablesImportRequest {
                    path,
                    target: p.target,
                    csv: p.csv,
                    csv_text: p.csv_text,
                    variables: p.variables,
                    language: p.language,
                    replace_existing: p.replace_existing,
                    save_as: p.save_as,
                    overwrite: p.overwrite,
                    dry_run: p.dry_run,
                };
                let r = ops(b.config(), Capability::OfflineVariables, b)?.vdz_variables_import(&req)?;
                Ok(VariablesImportOut {
                    target: r.target,
                    path: Some(r.path),
                    written: Some(r.written),
                    added: Some(r.added),
                    updated: Some(r.updated),
                    skipped: r.skipped,
                    folders_created: Some(r.folders_created),
                    csv: None,
                    imported: None,
                    feedback: Vec::new(),
                    warnings: r.warnings,
                    notes: r.notes,
                })
            }
            _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
        })
        .await
    }

    /// Edits panel objects (`rename`, `move`, `move_to`, `resize`, `scale`, `set_text`, `replace`, `delete`, `animate`, `remove_animations`, `set_actions`, `set_colors`, `set_properties`, `remap_panel_ids`, `set_master_panel`, and offline z-order/grouping ops: `bring_to_front`, `send_to_back`, `move_forward`, `move_backward`, `group` with `objects` + optional `group_name`, `ungroup`) on base, master/model, or popup panels: offline in a `.vdz` (`path`, with `save_as`/`overwrite`/`dry_run`) or online in an open project (`project`, via Vijeo clipboard). `scale` scales a whole panel or object (including groups recursively, refitting group bounds, and optionally scaling fonts via `scale_fonts: true`). `set_properties` supports fonts (`font`, `font_type`, `font_face`, `font_size`, `font_width`, `font_style`, `font_bold`), text alignment (`text_align`/`h_align`/`v_align`), line styling (`line_width`, `line_style`), touch animation (`touch_*`), direct variable rebinding (`variable`), numeric display formatting (`data_type`, `format`, `whole_digits`, `decimal_digits`, `zero_suppress`, `display_zero`, `digit_grouping`) on `DataDisplay` and `ValueAnimation`, as well as `NativeList`, `Lamp`/`NStateLamp` (`variable`/`bit0..bit4`), `BarGraph`, `Meter`, `TrendGraph` (`channel_1..channel_8`), and SmartObjects without deleting/re-creating objects. Supports `group` and `return_objects`. Example: `{"path":"C:\\p.vdz","panel":"Start","operations":[{"op":"set_properties","object":"NumericDisplay01","properties":{"decimal_digits":"2","whole_digits":"1"}}],"return_objects":false}`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_edit(&self, Parameters(p): Parameters<PanelEditParams>) -> ToolResult<PanelChangeOut> {
        let offline_only = self.state.profile.is_offline_only();
        self.blocking(move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("server is running in --offline-only mode: use `path` instead of `project`".into()));
                }
                let target = p.target.ok_or_else(|| VijeoError::invalid("target", "required with project"))?;
                let req = PanelEditRequest {
                    project: ProjectId(id),
                    target,
                    group: p.group,
                    panel: p.panel,
                    operations: p.operations,
                    dry_run: p.dry_run,
                    defer_save: p.defer_save,
                    return_objects: p.return_objects,
                };
                let r = ops(b.panels(), Capability::PanelObjects, b)?.edit(&req)?;
                Ok(PanelChangeOut {
                    target: r.target,
                    group: r.group,
                    panel: r.panel,
                    applied: r.applied,
                    vdz_path: None,
                    written: None,
                    changes: r.changes,
                    objects: r.objects,
                    warnings: r.warnings,
                    validation_diff: None,
                    notes: r.notes,
                })
            }
            (None, Some(path)) => {
                let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
                let want_validate = p.validate.unwrap_or(false) && !p.dry_run;
                let before = if want_validate {
                    cfg.validate_offline(&path, p.target.as_deref()).ok()
                } else {
                    None
                };
                let req = VdzPanelEditRequest {
                    path,
                    target: p.target.clone(),
                    group: p.group,
                    panel: p.panel,
                    operations: p.operations,
                    save_as: p.save_as,
                    overwrite: p.overwrite,
                    dry_run: p.dry_run,
                    return_objects: p.return_objects,
                };
                let r = cfg.vdz_panel_edit(&req)?;
                let validation_diff = if let Some(before_res) = before {
                    if r.written {
                        cfg.validate_offline(&r.path, p.target.as_deref()).ok().and_then(|after_res| {
                            let diff = diff_build_results(&before_res, &after_res);
                            serde_json::to_value(diff).ok()
                        })
                    } else {
                        None
                    }
                } else {
                    None
                };
                Ok(PanelChangeOut {
                    target: r.target,
                    group: Some(r.group),
                    panel: r.panel,
                    applied: r.applied,
                    vdz_path: Some(r.path),
                    written: Some(r.written),
                    changes: r.changes,
                    objects: r.objects,
                    warnings: r.warnings,
                    validation_diff,
                    notes: r.notes,
                })
            }
            _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
        })
        .await
    }

    /// Inserts objects (`create` incl. `message_display`/`image_display` `NativeList` widgets, `from_panel` + `object`, offline `image_path` PNG/JPG/BMP, offline `from_vdz` + `from_panel` cross-VDZ object copy, offline `toolchest_part` with `x`/`y`/optional `width`/`height`/`name`/`bindings`, or with `project`, `toolchest`) into a base, master/model, or popup panel: offline in a `.vdz` (`path`, with `save_as`/`overwrite`/`dry_run`) or online in an open project (`project`, via Vijeo clipboard). Supports `group` and `return_objects`. Example: `{"path":"C:\\p.vdz","panel":"Start","items":[{"create":{"type":"text","text":"Hello"},"x":20,"y":20}],"return_objects":false}`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_insert(&self, Parameters(p): Parameters<PanelInsertParams>) -> ToolResult<PanelChangeOut> {
        let offline_only = self.state.profile.is_offline_only();
        self.blocking(move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("server is running in --offline-only mode: use `path` instead of `project`".into()));
                }
                let target = p.target.ok_or_else(|| VijeoError::invalid("target", "required with project"))?;
                let req = PanelInsertRequest {
                    project: ProjectId(id),
                    target,
                    group: p.group,
                    panel: p.panel,
                    items: p.items,
                    defer_save: p.defer_save,
                    return_objects: p.return_objects,
                };
                let r = ops(b.panels(), Capability::PanelObjects, b)?.insert(&req)?;
                Ok(PanelChangeOut {
                    target: r.target,
                    group: r.group,
                    panel: r.panel,
                    applied: r.applied,
                    vdz_path: None,
                    written: None,
                    changes: r.changes,
                    objects: r.objects,
                    warnings: r.warnings,
                    validation_diff: None,
                    notes: r.notes,
                })
            }
            (None, Some(path)) => {
                let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
                let want_validate = p.validate.unwrap_or(false) && !p.dry_run;
                let before = if want_validate {
                    cfg.validate_offline(&path, p.target.as_deref()).ok()
                } else {
                    None
                };
                let req = VdzPanelInsertRequest {
                    path,
                    target: p.target.clone(),
                    group: p.group,
                    panel: p.panel,
                    items: p.items,
                    save_as: p.save_as,
                    overwrite: p.overwrite,
                    dry_run: p.dry_run,
                    return_objects: p.return_objects,
                };
                let r = cfg.vdz_panel_insert(&req)?;
                let validation_diff = if let Some(before_res) = before {
                    if r.written {
                        cfg.validate_offline(&r.path, p.target.as_deref()).ok().and_then(|after_res| {
                            let diff = diff_build_results(&before_res, &after_res);
                            serde_json::to_value(diff).ok()
                        })
                    } else {
                        None
                    }
                } else {
                    None
                };
                Ok(PanelChangeOut {
                    target: r.target,
                    group: Some(r.group),
                    panel: r.panel,
                    applied: r.applied,
                    vdz_path: Some(r.path),
                    written: Some(r.written),
                    changes: r.changes,
                    objects: r.objects,
                    warnings: r.warnings,
                    validation_diff,
                    notes: r.notes,
                })
            }
            _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
        })
        .await
    }

    /// Installation Toolchest (offline): without filters lists libraries; with `library` or `text` lists parts.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn toolchest_list(&self, Parameters(f): Parameters<ToolchestFilter>) -> ToolResult<ToolchestResult> {
        self.blocking(move |b| ops(b.panels(), Capability::Toolchest, b)?.toolchest(&f)).await
    }

    /// Converts recipes (`.rcp`) and data logs (`.dat`) to CSV/TXT, or CSV to `.rcp`, using DataConverter.exe.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn data_convert(&self, Parameters(p): Parameters<DataConvertRequest>) -> ToolResult<DataConvertResult> {
        self.blocking(move |b| ops(b.files(), Capability::DataConvert, b)?.convert_data(&p)).await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for VijeoServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_prompts()
                .build(),
        )
        .with_server_info(Implementation::new("vijeo-mcp", env!("CARGO_PKG_VERSION")).with_title("Vijeo-Designer"))
        .with_instructions(INSTRUCTIONS)
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        Ok(crate::resources::list_resources())
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        crate::resources::read_resource(&request.uri).map(ReadResourceResponse::from)
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        Ok(crate::prompts::list_prompts())
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        crate::prompts::get_prompt(&request).map(GetPromptResponse::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_a_capability_or_is_global() {
        let names: Vec<String> = VijeoServer::tool_router().list_all().into_iter().map(|t| t.name.to_string()).collect();
        for n in &names {
            let global = n == "vijeo_installations" || n == "vijeo_status";
            assert!(global || TOOL_CAPS.iter().any(|(t, _)| t == n), "{n} missing capability in TOOL_CAPS");
        }
        for (t, _) in TOOL_CAPS {
            assert!(names.iter().any(|n| n == t), "{t} in TOOL_CAPS does not exist");
        }
    }

    #[test]
    fn without_backend_only_global_tools() {
        let s = VijeoServer::new(State {
            registry: BackendRegistry::new(),
            installations: vec![],
            backend: None,
            backend_error: Some("x".into()),
            profile: ToolProfile::Full,
        });
        let names: Vec<String> = s.tool_router.list_all().into_iter().map(|t| t.name.to_string()).collect();
        assert_eq!(names, vec!["vijeo_installations", "vijeo_status"]);
    }

    struct FullCapsBackend(CapabilitySet);
    impl Backend for FullCapsBackend {
        fn info(&self) -> BackendInfo {
            BackendInfo {
                id: "fake".into(),
                product_version: Version::parse("6.3.0.0").unwrap(),
                support: Support::Exact,
                frame_dir: std::path::PathBuf::new(),
                protected_dirs: vec![],
            }
        }
        fn capabilities(&self) -> &CapabilitySet {
            &self.0
        }
        fn status(&self) -> BackendStatus {
            BackendStatus { instances: vec![], max_instances: 1, orphan_temp_dirs: vec![] }
        }
        fn shutdown(&self) -> VijeoResult<()> {
            Ok(())
        }
    }

    #[test]
    fn offline_only_hides_all_online_tools() {
        let mut caps = CapabilitySet::new();
        for (_, cap) in TOOL_CAPS {
            caps = caps.supported(*cap);
        }
        let all_router_names: Vec<String> = VijeoServer::tool_router().list_all().into_iter().map(|t| t.name.to_string()).collect();
        for t in ONLINE_ONLY_TOOLS {
            assert!(all_router_names.iter().any(|n| n == t), "{t} in ONLINE_ONLY_TOOLS does not exist");
        }
        for t in LEGACY_UI_TOOLS {
            assert!(all_router_names.iter().any(|n| n == t), "{t} in LEGACY_UI_TOOLS does not exist");
            assert!(ONLINE_ONLY_TOOLS.contains(t), "{t} in LEGACY_UI_TOOLS must be in ONLINE_ONLY_TOOLS");
        }
        assert_eq!(LEGACY_UI_TOOLS.len(), 15, "expected 15 legacy UI tools");
        assert_eq!(ONLINE_ONLY_TOOLS.len(), 17, "expected 17 online-only tools");

        let full = VijeoServer::new(State {
            registry: BackendRegistry::new(),
            installations: vec![],
            backend: Some(Arc::new(FullCapsBackend(caps.clone()))),
            backend_error: None,
            profile: ToolProfile::Full,
        });
        let full_names: Vec<String> = full.tool_router.list_all().into_iter().map(|t| t.name.to_string()).collect();

        let ob = VijeoServer::new(State {
            registry: BackendRegistry::new(),
            installations: vec![],
            backend: Some(Arc::new(FullCapsBackend(caps.clone()))),
            backend_error: None,
            profile: ToolProfile::OfflineBuild,
        });
        let ob_names: Vec<String> = ob.tool_router.list_all().into_iter().map(|t| t.name.to_string()).collect();

        let off = VijeoServer::new(State {
            registry: BackendRegistry::new(),
            installations: vec![],
            backend: Some(Arc::new(FullCapsBackend(caps))),
            backend_error: None,
            profile: ToolProfile::Offline,
        });
        let off_names: Vec<String> = off.tool_router.list_all().into_iter().map(|t| t.name.to_string()).collect();

        assert_eq!(full_names.len() - off_names.len(), ONLINE_ONLY_TOOLS.len());
        assert_eq!(full_names.len() - ob_names.len(), LEGACY_UI_TOOLS.len());
        for t in ONLINE_ONLY_TOOLS {
            assert!(full_names.iter().any(|n| n == t), "full mode must include {t}");
            assert!(!off_names.iter().any(|n| n == t), "--offline-only must hide {t}");
        }
        for t in LEGACY_UI_TOOLS {
            assert!(!ob_names.iter().any(|n| n == t), "offline-build must hide {t}");
        }
        assert!(ob_names.iter().any(|n| n == "project_build"), "offline-build must expose project_build");
        assert!(ob_names.iter().any(|n| n == "project_show_in_vijeo"), "offline-build must expose project_show_in_vijeo");
        // Offline and unified tools remain available in --offline-only.
        for keep in [
            "vijeo_installations",
            "vijeo_status",
            "catalog_list_models",
            "vdz_project_new",
            "vdz_batch",
            "vdz_validate",
            "vdz_panel_objects",
            "vdz_panel_report",
            "vdz_action_list",
            "panel_create",
            "panel_rename",
            "panel_delete",
            "vdz_panel_folder_create",
            "vdz_panel_folder_rename",
            "vdz_panel_folder_delete",
            "vdz_panel_props_edit",
            "vdz_panel_move",
            "vdz_panel_import",
            "vdz_language_list",
            "vdz_language_edit",
            "vdz_alarm_group_edit",
            "vdz_driver_edit",
            "vdz_plc_dialog_table",
            "vdz_variable_export_csv",
            "vdz_target_lifecycle",
            "vdz_scripts",
            "vdz_resource_edit",
            "vdz_toolchest",
            "vdz_data_files",
            "vdz_function_keys",
            "vdz_peripherals",
            "panel_edit",
            "panel_insert",
            "variables_import",
        ] {
            assert!(off_names.iter().any(|n| n == keep), "--offline-only must keep {keep}");
            assert!(ob_names.iter().any(|n| n == keep), "offline-build must keep {keep}");
        }
        assert_eq!(full_names.len(), 92, "expected 92 tools in full profile");
        assert_eq!(ob_names.len(), 77, "expected 77 tools in offline-build profile");
        assert_eq!(off_names.len(), 75, "expected 75 tools in offline profile");
    }

    #[test]
    fn compact_profile_exposes_only_core_tools() {
        let mut caps = CapabilitySet::new();
        for (_, cap) in TOOL_CAPS {
            caps = caps.supported(*cap);
        }
        let all_router_names: Vec<String> = VijeoServer::tool_router().list_all().into_iter().map(|t| t.name.to_string()).collect();
        for t in COMPACT_TOOLS {
            assert!(all_router_names.iter().any(|n| n == t), "{t} in COMPACT_TOOLS does not exist");
        }

        let compact = VijeoServer::new(State {
            registry: BackendRegistry::new(),
            installations: vec![],
            backend: Some(Arc::new(FullCapsBackend(caps))),
            backend_error: None,
            profile: ToolProfile::Compact,
        });
        let compact_names: Vec<String> = compact.tool_router.list_all().into_iter().map(|t| t.name.to_string()).collect();

        assert_eq!(compact_names.len(), 20, "expected 20 tools in compact profile");
        assert_eq!(compact_names.len(), COMPACT_TOOLS.len());
        for t in COMPACT_TOOLS {
            assert!(compact_names.iter().any(|n| n == t), "--profile compact must include {t}");
        }
        for hidden in ["project_open", "project_build", "panel_create", "vdz_delete", "vdz_equipment_add"] {
            assert!(!compact_names.iter().any(|n| n == hidden), "--profile compact must hide {hidden}");
        }
    }

    #[test]
    fn online_panel_params_deserialize_group_for_goto_edit_and_insert() {
        let goto: GotoParams = serde_json::from_value(serde_json::json!({
            "project": 1,
            "target": "HMI",
            "group": "popup",
            "panel": "Consola_1\\Panel1"
        }))
        .unwrap();
        assert_eq!(goto.group.as_deref(), Some("popup"));
        assert_eq!(goto.panel, "Consola_1\\Panel1");

        let edit: PanelEditParams = serde_json::from_value(serde_json::json!({
            "project": 1,
            "target": "HMI",
            "group": "master",
            "panel": "Modelo_Gral_LAB5",
            "operations": [{"op": "set_properties", "object": "AlarmBanner1", "properties": {"AlarmGroup": "Alarmas_LAB5"}}]
        }))
        .unwrap();
        assert_eq!(edit.group.as_deref(), Some("master"));
        assert_eq!(edit.panel, "Modelo_Gral_LAB5");

        let ins: PanelInsertParams = serde_json::from_value(serde_json::json!({
            "project": 1,
            "target": "HMI",
            "group": "Popup Windows",
            "panel": "Consola_LAB5",
            "items": [{"create": {"type": "text", "text": "SET 5"}, "x": 10, "y": 20}]
        }))
        .unwrap();
        assert_eq!(ins.group.as_deref(), Some("Popup Windows"));
        assert_eq!(ins.panel, "Consola_LAB5");
    }

    #[test]
    fn panel_create_popup_and_folder_rename_params_deserialize() {
        let pc: PanelCreateParams = serde_json::from_value(serde_json::json!({
            "path": "C:\\proj.vdz",
            "kind": "popup",
            "name": "Confirmar",
            "dry_run": true
        }))
        .unwrap();
        assert_eq!(pc.kind, PanelKind::Popup);
        assert_eq!(pc.name.as_deref(), Some("Confirmar"));
        assert!(pc.dry_run);

        let fr: VdzPanelFolderRenameRequest = serde_json::from_value(serde_json::json!({
            "path": "C:\\proj.vdz",
            "group": "popup",
            "folder_path": "ComErrorCodes\\Folder0",
            "new_name": "Modo",
            "dry_run": true
        }))
        .unwrap();
        assert_eq!(fr.group.as_deref(), Some("popup"));
        assert_eq!(fr.folder, "ComErrorCodes\\Folder0");
        assert_eq!(fr.new_name, "Modo");
        assert!(fr.dry_run);
    }
}
