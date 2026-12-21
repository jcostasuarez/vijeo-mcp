//! MCP server: tools over `dyn Backend` (only depends on `vijeo-core`).

mod backends;
mod outputs;
mod params;
mod tools;

pub use backends::BackendPool;
pub(crate) use outputs::{DriversOut, FamiliesOut, InstallationOut, InstallationsOut, ModelsOut, StatusOut};

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, RwLock};

use rmcp::handler::server::common::reject_cursor;
use rmcp::handler::server::prompt::PromptContext;
use rmcp::handler::server::router::prompt::PromptRouter;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, CompleteRequestParams, CompleteResult,
    CompletionInfo, ContentBlock, GetPromptRequestParams, GetPromptResponse, Implementation,
    ListPromptsResult, ListResourceTemplatesResult, ListResourcesResult, ListToolsResult,
    PaginatedRequestParams, ProgressNotificationParam, ReadResourceRequestParams,
    ReadResourceResponse, Reference, ResourceUpdatedNotificationParam, ServerCapabilities,
    ServerConfig, SubscribeRequestParams, Tool, UnsubscribeRequestParams,
};
use rmcp::service::{Peer, RequestContext};
use rmcp::{ErrorData as McpError, Json, RoleServer, ServerHandler};
use serde::Serialize;
use vijeo_core::*;

use crate::config::ToolProfile;
use crate::prompts::PromptHandlers;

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
    ("vdz_panel_list", Capability::OfflinePanels),
    ("vdz_panel_objects", Capability::OfflinePanels),
    ("vdz_action_list", Capability::OfflineActions),
    ("vdz_panel_report", Capability::OfflinePanels),
    ("vdz_validate", Capability::OfflineValidation),
    ("vdz_repair", Capability::OfflineRepair),
    ("vdz_simulate", Capability::OfflineSimulation),
    ("project_validate_offline", Capability::OfflineValidation),
    ("project_validate_diff", Capability::OfflineValidation),
    ("project_diagnose", Capability::OfflineValidation),
    ("project_unused_audit", Capability::OfflineValidation),
    ("target_migrate_check", Capability::OfflineValidation),
    ("variable_type_impact", Capability::OfflineValidation),
    ("variable_rename_preview", Capability::OfflineValidation),
    ("vdz_panel_clone", Capability::OfflinePanels),
    ("vdz_panel_props_edit", Capability::OfflinePanels),
    ("vdz_panel_move", Capability::OfflinePanels),
    ("vdz_panel_folder_create", Capability::OfflinePanels),
    ("vdz_panel_folder_rename", Capability::OfflinePanels),
    ("vdz_panel_folder_delete", Capability::OfflinePanels),
    ("vdz_panel_import", Capability::OfflinePanels),
    ("vdz_popup_window_edit", Capability::OfflinePanels),
    ("vdz_language_list", Capability::OfflineSubsystems),
    ("vdz_language_edit", Capability::OfflineSubsystems),
    ("vdz_equipment_add", Capability::OfflineIo),
    ("vdz_equipment_remove", Capability::OfflineIo),
    ("vdz_scangroup_edit", Capability::OfflineIo),
    ("vdz_driver_edit", Capability::OfflineIo),
    ("vdz_plc_dialog_table", Capability::OfflineIo),
    ("vdz_panel_render", Capability::OfflineRender),
    ("vdz_diff", Capability::OfflineAnalysis),
    ("vdz_doc_export", Capability::OfflineAnalysis),
    ("vdz_action_edit", Capability::OfflineActions),
    ("vdz_scripts", Capability::OfflineActions),
    ("vdz_subsystems", Capability::OfflineSubsystems),
    ("vdz_resource_edit", Capability::OfflineSubsystems),
    ("vdz_toolchest", Capability::OfflineSubsystems),
    ("vdz_data_files", Capability::OfflineSubsystems),
    ("vdz_function_keys", Capability::OfflineSubsystems),
    ("vdz_peripherals", Capability::OfflineSubsystems),
    ("vdz_alarm_group_edit", Capability::OfflineSubsystems),
    ("vdz_security_user_edit", Capability::OfflineSubsystems),
    ("vdz_recipes_edit", Capability::OfflineSubsystems),
    ("vdz_datalogging_edit", Capability::OfflineSubsystems),
    ("vdz_target_lifecycle", Capability::OfflineTargets),
    ("vdz_batch", Capability::OfflineBatch),
    ("vdz_overview", Capability::OfflineAnalysis),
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

/// Compact set of 21 core offline tools exposed with `--profile compact`.
const COMPACT_TOOLS: &[&str] = &[
    "vijeo_installations",
    "vijeo_select_version",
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

Golden offline-first workflow (default `--profile offline-build`, 78 tools):
1. Create or orient: use `vdz_project_new` to create a brand-new `.vdz` offline for any model/resolution/IP, or `vdz_overview` to inspect any existing `.vdz` in a single call (targets, model/resolution, network, equipment, variables, screens, actions, subsystems). Use `vijeo_select_version` to switch active Vijeo-Designer versions (e.g. `6.2`, `6.3`, or pure `offline: true`) at runtime without restarting.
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
    pub pool: BackendPool,
    /// Active tool profile (`--profile offline-build|offline|compact|full`, or `--offline-only`).
    pub profile: ToolProfile,
    /// When `true`, omits JSON `outputSchema` from `tools/list` (`--no-output-schemas`).
    pub no_output_schemas: bool,
}

#[derive(Clone)]
pub struct VijeoServer {
    state: Arc<State>,
    tool_router: Arc<RwLock<ToolRouter<Self>>>,
    prompt_router: PromptRouter<PromptHandlers>,
    subscribed_resources: Arc<RwLock<HashSet<String>>>,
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
    fn build_router(backend: Option<&Arc<dyn Backend>>, profile: ToolProfile, no_output_schemas: bool) -> ToolRouter<Self> {
        let mut router = Self::tool_router();
        if no_output_schemas {
            for route in router.map.values_mut() {
                route.attr.output_schema = None;
            }
        }
        let caps = backend.map(|b| b.capabilities().clone()).unwrap_or_default();
        for (tool, cap) in TOOL_CAPS {
            if !caps.is_supported(*cap) {
                router = router.with_disabled(*tool);
            }
        }
        match profile {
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
        router
    }

    pub fn new(state: State) -> Self {
        let active = state.pool.active();
        let router = Self::build_router(active.as_ref(), state.profile, state.no_output_schemas);
        Self {
            state: Arc::new(state),
            tool_router: Arc::new(RwLock::new(router)),
            prompt_router: crate::prompts::prompt_router(),
            subscribed_resources: Arc::new(RwLock::new(HashSet::new())),
        }
    }

    /// Rebuilds the active `ToolRouter` from the pool's currently active backend and returns `(exposed, disabled)`.
    pub fn refresh_router(&self) -> (usize, usize) {
        let active = self.state.pool.active();
        let new_router = Self::build_router(active.as_ref(), self.state.profile, self.state.no_output_schemas);
        let total = new_router.map.len();
        let exposed = new_router.list_all().len();
        *self.tool_router.write().unwrap_or_else(|e| e.into_inner()) = new_router;
        (exposed, total.saturating_sub(exposed))
    }

    /// Sends `notifications/resources/updated` for any subscribed live `vijeo://` resources.
    pub(super) async fn notify_subscribed_live_resources(&self, peer: &Peer<RoleServer>) {
        let uris: Vec<String> = self
            .subscribed_resources
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|uri| {
                crate::resources::LIVE_RESOURCE_URIS.contains(&uri.as_str())
                    || uri.starts_with("vijeo://catalog/")
            })
            .cloned()
            .collect();
        for uri in uris {
            if let Err(e) = peer.notify_resource_updated(ResourceUpdatedNotificationParam::new(uri.clone())).await {
                tracing::debug!("failed to send resources/updated for {uri}: {e}");
            }
        }
    }

    #[cfg(test)]
    pub fn backend(&self) -> Option<Arc<dyn Backend>> {
        self.state.pool.active()
    }

    pub fn shutdown_all(&self) -> Vec<(String, VijeoResult<()>)> {
        self.state.pool.shutdown_all()
    }

    /// Runs a synchronous backend operation off the tokio runtime.
    async fn blocking<T, F>(&self, f: F) -> ToolResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&dyn Backend) -> VijeoResult<T> + Send + 'static,
    {
        let Some(b) = self.state.pool.active() else {
            let msg = self.state.pool.error().unwrap_or_else(|| "no backend available".into());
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
        let Some(b) = self.state.pool.active() else {
            let msg = self.state.pool.error().unwrap_or_else(|| "no backend available".into());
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



fn filter_completions(candidates: impl IntoIterator<Item = String>, prefix: &str) -> CompleteResult {
    let needle = prefix.trim().to_ascii_lowercase();
    let mut matched: Vec<String> = candidates
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|v| needle.is_empty() || v.to_ascii_lowercase().contains(&needle))
        .collect();
    // Prefer prefix matches ahead of substring matches.
    if !needle.is_empty() {
        matched.sort_by_key(|v| (!v.to_ascii_lowercase().starts_with(&needle), v.to_ascii_lowercase()));
    }
    let total = matched.len();
    let has_more = total > CompletionInfo::MAX_VALUES;
    matched.truncate(CompletionInfo::MAX_VALUES);
    let info = CompletionInfo::with_pagination(matched, Some(total as u32), has_more)
        .unwrap_or_default();
    CompleteResult::new(info)
}

fn complete_for_pool(request: &CompleteRequestParams, pool: &BackendPool) -> CompleteResult {
    let arg_name = request.argument.name.as_str();
    let arg_val = request.argument.value.as_str();
    match &request.r#ref {
        Reference::Resource(res_ref) => {
            if res_ref.uri == crate::resources::URI_TEMPLATE_MODELS && arg_name == "family" {
                let families: Vec<String> = pool
                    .active()
                    .and_then(|b| b.catalog().map(|c| c.families()))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|f| f.name)
                    .collect();
                return filter_completions(families, arg_val);
            }
            if res_ref.uri == crate::resources::URI_TEMPLATE_DRIVERS && arg_name == "query" {
                let drivers = pool
                    .active()
                    .and_then(|b| b.catalog().map(|c| c.drivers(&DriverFilter::default())))
                    .unwrap_or_default();
                let mut terms = Vec::new();
                for d in drivers {
                    if !d.manufacturer.is_empty() {
                        terms.push(d.manufacturer);
                    }
                    if !d.protocol.is_empty() {
                        terms.push(d.protocol);
                    }
                }
                return filter_completions(terms, arg_val);
            }
            CompleteResult::default()
        }
        Reference::Prompt(_prompt_ref) => {
            if arg_name == "path" {
                let paths: Vec<String> = pool
                    .active()
                    .and_then(|b| b.projects().map(|p| p.list()))
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|p| p.path.map(|pb| pb.to_string_lossy().into_owned()))
                    .collect();
                return filter_completions(paths, arg_val);
            }
            if arg_name == "target" {
                if let Some(ctx_path) = request.context.as_ref().and_then(|c| c.get_argument("path")) {
                    let targets: Vec<String> = pool
                        .active()
                        .and_then(|b| b.config().and_then(|c| c.file_config(std::path::Path::new(ctx_path), None).ok()))
                        .map(|cfg| cfg.targets.into_iter().map(|t| t.name).collect())
                        .unwrap_or_default();
                    return filter_completions(targets, arg_val);
                }
            }
            CompleteResult::default()
        }
        _ => CompleteResult::default(),
    }
}

impl ServerHandler for VijeoServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .enable_resources()
                .enable_resources_subscribe()
                .enable_prompts()
                .enable_completions()
                .build(),
        )
        .with_server_info(Implementation::new("vijeo-mcp", env!("CARGO_PKG_VERSION")).with_title("Vijeo-Designer"))
        .with_instructions(INSTRUCTIONS)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let router = self.tool_router.read().unwrap_or_else(|e| e.into_inner()).clone();
        let tcc = ToolCallContext::new(self, request, context);
        router.call(tcc).await
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        reject_cursor(request.as_ref())?;
        let tools = self.tool_router.read().unwrap_or_else(|e| e.into_inner()).list_all();
        Ok(ListToolsResult::with_all_items(tools))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tool_router.read().unwrap_or_else(|e| e.into_inner()).get(name).cloned()
    }

    async fn list_resources(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        reject_cursor(request.as_ref())?;
        Ok(crate::resources::list_resources())
    }

    async fn list_resource_templates(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        reject_cursor(request.as_ref())?;
        Ok(crate::resources::list_resource_templates())
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        let state = self.state.clone();
        let uri = request.uri;
        let res = tokio::task::spawn_blocking(move || crate::resources::read_resource_for_pool(&uri, &state.pool))
            .await
            .map_err(|e| McpError::internal_error(format!("resource task aborted: {e}"), None))??;
        Ok(ReadResourceResponse::from(res))
    }

    async fn subscribe(
        &self,
        request: SubscribeRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        if !crate::resources::is_known_uri(&request.uri) {
            return Err(McpError::resource_not_found(format!("resource not found: {}", request.uri), None));
        }
        self.subscribed_resources.write().unwrap_or_else(|e| e.into_inner()).insert(request.uri);
        Ok(())
    }

    async fn unsubscribe(
        &self,
        request: UnsubscribeRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        self.subscribed_resources.write().unwrap_or_else(|e| e.into_inner()).remove(&request.uri);
        Ok(())
    }

    async fn list_prompts(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        reject_cursor(request.as_ref())?;
        Ok(ListPromptsResult::with_all_items(self.prompt_router.list_all()))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        let handlers = PromptHandlers;
        let pctx = PromptContext::new(&handlers, request.name, request.arguments, context);
        self.prompt_router.get_prompt(pctx).await
    }

    async fn complete(
        &self,
        request: CompleteRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CompleteResult, McpError> {
        let state = self.state.clone();
        tokio::task::spawn_blocking(move || complete_for_pool(&request, &state.pool))
            .await
            .map_err(|e| McpError::internal_error(format!("completion task aborted: {e}"), None))
    }
}

#[cfg(test)]
mod tests {
    use super::params::*;
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn test_state(backend: Option<Arc<dyn Backend>>, backend_error: Option<String>, profile: ToolProfile) -> State {
        State {
            pool: BackendPool::from_backend(BackendRegistry::new(), vec![], BackendConfig::default(), backend, backend_error),
            profile,
            no_output_schemas: false,
        }
    }

    fn exposed_tool_names(s: &VijeoServer) -> Vec<String> {
        s.tool_router.read().unwrap().list_all().into_iter().map(|t| t.name.to_string()).collect()
    }

    #[test]
    fn every_tool_has_a_capability_or_is_global() {
        let names: Vec<String> = VijeoServer::tool_router().list_all().into_iter().map(|t| t.name.to_string()).collect();
        for n in &names {
            let global = n == "vijeo_installations" || n == "vijeo_select_version" || n == "vijeo_status";
            assert!(global || TOOL_CAPS.iter().any(|(t, _)| t == n), "{n} missing capability in TOOL_CAPS");
        }
        for (t, _) in TOOL_CAPS {
            assert!(names.iter().any(|n| n == t), "{t} in TOOL_CAPS does not exist");
        }
    }

    #[test]
    fn without_backend_only_global_tools() {
        let s = VijeoServer::new(test_state(None, Some("x".into()), ToolProfile::Full));
        let names = exposed_tool_names(&s);
        assert_eq!(names, vec!["vijeo_installations", "vijeo_select_version", "vijeo_status"]);
    }

    struct MockBackend {
        id: String,
        version: Version,
        frame_dir: std::path::PathBuf,
        caps: CapabilitySet,
        shutdowns: Arc<AtomicUsize>,
    }

    impl MockBackend {
        fn new(id: &str, version: &str, frame_dir: &str, caps: CapabilitySet, shutdowns: Arc<AtomicUsize>) -> Self {
            Self {
                id: id.into(),
                version: Version::parse(version).unwrap(),
                frame_dir: std::path::PathBuf::from(frame_dir),
                caps,
                shutdowns,
            }
        }
    }

    impl Backend for MockBackend {
        fn info(&self) -> BackendInfo {
            BackendInfo {
                id: self.id.clone(),
                product_version: self.version,
                support: Support::Exact,
                frame_dir: self.frame_dir.clone(),
                protected_dirs: vec![],
            }
        }
        fn capabilities(&self) -> &CapabilitySet {
            &self.caps
        }
        fn status(&self) -> BackendStatus {
            BackendStatus { instances: vec![], max_instances: 1, orphan_temp_dirs: vec![] }
        }
        fn shutdown(&self) -> VijeoResult<()> {
            self.shutdowns.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct MockFactory {
        id: &'static str,
        minor: u16,
        caps: CapabilitySet,
        offline_caps: CapabilitySet,
        shutdowns: Arc<AtomicUsize>,
    }

    impl BackendFactory for MockFactory {
        fn id(&self) -> &'static str {
            self.id
        }
        fn supports(&self, inst: &Installation) -> Support {
            if inst.product_version.major == 6 && inst.product_version.minor == self.minor {
                Support::Exact
            } else {
                Support::No
            }
        }
        fn create(&self, inst: &Installation, _support: Support, _cfg: &BackendConfig) -> VijeoResult<Arc<dyn Backend>> {
            Ok(Arc::new(MockBackend {
                id: self.id.into(),
                version: inst.product_version,
                frame_dir: inst.frame_dir.clone(),
                caps: self.caps.clone(),
                shutdowns: self.shutdowns.clone(),
            }))
        }
        fn supports_offline(&self, version: Option<Version>) -> Support {
            match version {
                None => Support::Exact,
                Some(v) if v.major == 6 && v.minor == self.minor => Support::Exact,
                _ => Support::No,
            }
        }
        fn create_offline(&self, _cfg: &BackendConfig) -> Option<VijeoResult<Arc<dyn Backend>>> {
            Some(Ok(Arc::new(MockBackend {
                id: format!("{}-offline", self.id),
                version: Version::new(6, self.minor, 0, 0),
                frame_dir: std::path::PathBuf::new(),
                caps: self.offline_caps.clone(),
                shutdowns: self.shutdowns.clone(),
            })))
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

        let sd = Arc::new(AtomicUsize::new(0));
        let full = VijeoServer::new(test_state(
            Some(Arc::new(MockBackend::new("fake", "6.3.0.0", "", caps.clone(), sd.clone()))),
            None,
            ToolProfile::Full,
        ));
        let full_names = exposed_tool_names(&full);

        let ob = VijeoServer::new(test_state(
            Some(Arc::new(MockBackend::new("fake", "6.3.0.0", "", caps.clone(), sd.clone()))),
            None,
            ToolProfile::OfflineBuild,
        ));
        let ob_names = exposed_tool_names(&ob);

        let off = VijeoServer::new(test_state(
            Some(Arc::new(MockBackend::new("fake", "6.3.0.0", "", caps, sd))),
            None,
            ToolProfile::Offline,
        ));
        let off_names = exposed_tool_names(&off);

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
            "vijeo_select_version",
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
        assert_eq!(full_names.len(), 93, "expected 93 tools in full profile");
        assert_eq!(ob_names.len(), 78, "expected 78 tools in offline-build profile");
        assert_eq!(off_names.len(), 76, "expected 76 tools in offline profile");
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

        let compact = VijeoServer::new(test_state(
            Some(Arc::new(MockBackend::new("fake", "6.3.0.0", "", caps, Arc::new(AtomicUsize::new(0))))),
            None,
            ToolProfile::Compact,
        ));
        let compact_names = exposed_tool_names(&compact);

        assert_eq!(compact_names.len(), 21, "expected 21 tools in compact profile");
        assert_eq!(compact_names.len(), COMPACT_TOOLS.len());
        for t in COMPACT_TOOLS {
            assert!(compact_names.iter().any(|n| n == t), "--profile compact must include {t}");
        }
        for hidden in ["project_open", "project_build", "panel_create", "vdz_delete", "vdz_equipment_add"] {
            assert!(!compact_names.iter().any(|n| n == hidden), "--profile compact must hide {hidden}");
        }
    }

    #[test]
    fn partial_backend_hides_only_unsupported_offline_domains() {
        let caps = CapabilitySet::new().supported(Capability::OfflineVariables);
        let server = VijeoServer::new(test_state(
            Some(Arc::new(MockBackend::new("vd-partial", "6.4.0.0", "", caps, Arc::new(AtomicUsize::new(0))))),
            None,
            ToolProfile::Full,
        ));
        let names = exposed_tool_names(&server);
        assert_eq!(
            names,
            vec![
                "vdz_cross_references",
                "vdz_variable_edit",
                "vdz_variable_export_csv",
                "vdz_variable_list",
                "vijeo_installations",
                "vijeo_select_version",
                "vijeo_status",
            ]
        );
        for hidden in [
            "vdz_simulate",
            "vdz_repair",
            "vdz_batch",
            "vdz_panel_render",
            "vdz_panel_list",
            "vdz_action_edit",
            "vdz_driver_edit",
            "vdz_recipes_edit",
            "vdz_target_lifecycle",
            "vdz_overview",
            "project_validate_offline",
        ] {
            assert!(!names.iter().any(|n| n == hidden), "partial backend must hide {hidden}");
        }
    }

    #[test]
    fn runtime_select_version_switches_backend_updates_router_and_shuts_down_all() {
        let shutdowns = Arc::new(AtomicUsize::new(0));
        let caps62 = CapabilitySet::new()
            .supported(Capability::OfflineVariables)
            .supported(Capability::Build);
        let caps62_off = CapabilitySet::new().supported(Capability::OfflineVariables);
        let caps63 = CapabilitySet::new()
            .supported(Capability::OfflineVariables)
            .supported(Capability::OfflineSimulation)
            .supported(Capability::OfflineBatch);
        let caps63_off = CapabilitySet::new()
            .supported(Capability::OfflineVariables)
            .supported(Capability::OfflineBatch);

        let reg = BackendRegistry::new()
            .register(Box::new(MockFactory {
                id: "vd62",
                minor: 2,
                caps: caps62,
                offline_caps: caps62_off,
                shutdowns: shutdowns.clone(),
            }))
            .register(Box::new(MockFactory {
                id: "vd63",
                minor: 3,
                caps: caps63,
                offline_caps: caps63_off,
                shutdowns: shutdowns.clone(),
            }));
        let installs = vec![
            Installation {
                product_version: Version::new(6, 2, 9, 36),
                frame_dir: std::path::PathBuf::from(r"C:\vd62\Vijeo-Frame"),
                registry_key: String::new(),
            },
            Installation {
                product_version: Version::new(6, 3, 0, 103),
                frame_dir: std::path::PathBuf::from(r"C:\vd63\Vijeo-Frame"),
                registry_key: String::new(),
            },
        ];

        let pool = BackendPool::new(reg, installs, BackendConfig::default(), None);
        let server = VijeoServer::new(State { pool, profile: ToolProfile::Full, no_output_schemas: false });

        // Initially picks newest Exact (6.3): vdz_simulate + vdz_batch visible, project_build hidden.
        assert_eq!(server.backend().unwrap().info().id, "vd63");
        let n0 = exposed_tool_names(&server);
        assert!(n0.iter().any(|n| n == "vdz_simulate"));
        assert!(n0.iter().any(|n| n == "vdz_batch"));
        assert!(!n0.iter().any(|n| n == "project_build"));

        // Switch to installed 6.2 -> router rebuilds to expose project_build and hide vdz_simulate/vdz_batch.
        let sw1 = server.state.pool.select_version(Some("6.2"), false).unwrap();
        assert!(!sw1.reused);
        assert_eq!(sw1.current.id, "vd62");
        assert_eq!(sw1.previous.unwrap().id, "vd63");
        assert_eq!(sw1.loaded.len(), 2);
        server.refresh_router();
        let n1 = exposed_tool_names(&server);
        assert!(n1.iter().any(|n| n == "project_build"));
        assert!(!n1.iter().any(|n| n == "vdz_simulate"));
        assert!(!n1.iter().any(|n| n == "vdz_batch"));

        // Switch back to 6.3 -> reuses cached backend!
        let sw2 = server.state.pool.select_version(Some("6.3"), false).unwrap();
        assert!(sw2.reused);
        assert_eq!(sw2.current.id, "vd63");
        assert_eq!(sw2.loaded.len(), 2);

        // Switch to pure offline 6.2 -> adds 3rd cached backend and hides project_build/vdz_simulate.
        let sw3 = server.state.pool.select_version(Some("6.2"), true).unwrap();
        assert!(!sw3.reused);
        assert_eq!(sw3.current.id, "vd62-offline");
        assert_eq!(sw3.loaded.len(), 3);
        server.refresh_router();
        let n3 = exposed_tool_names(&server);
        assert!(!n3.iter().any(|n| n == "project_build"));
        assert!(!n3.iter().any(|n| n == "vdz_simulate"));
        assert!(n3.iter().any(|n| n == "vdz_variable_list"));

        // Invalid version is rejected cleanly without changing active backend.
        assert!(server.state.pool.select_version(Some("not-a-version"), false).is_err());
        assert_eq!(server.backend().unwrap().info().id, "vd62-offline");

        // Shutdown cleans up ALL 3 initialized backends.
        let res = server.shutdown_all();
        assert_eq!(res.len(), 3);
        assert_eq!(shutdowns.load(Ordering::SeqCst), 3);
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

    #[test]
    fn tools_have_titles_and_output_schemas_can_be_toggled() {
        let mut caps = CapabilitySet::new();
        for (_, cap) in TOOL_CAPS {
            caps = caps.supported(*cap);
        }
        let s_with = VijeoServer::new(test_state(
            Some(Arc::new(MockBackend::new("fake", "6.3.0.0", "", caps.clone(), Arc::new(AtomicUsize::new(0))))),
            None,
            ToolProfile::Full,
        ));
        let tools_with = s_with.tool_router.read().unwrap().list_all();
        assert_eq!(tools_with.len(), 93);
        for t in &tools_with {
            assert!(t.title.as_deref().is_some_and(|s| !s.is_empty()), "tool '{}' missing title", t.name);
        }
        // All 87 typed struct tools (including vdz_panel_render) publish output_schema; only 6 dynamic Value tools omit it.
        let with_schema_count = tools_with.iter().filter(|t| t.output_schema.is_some()).count();
        assert_eq!(with_schema_count, 87, "expected 87 typed tools with output_schema");

        // `--no-output-schemas` strips all output_schema fields cleanly.
        let mut st = test_state(
            Some(Arc::new(MockBackend::new("fake", "6.3.0.0", "", caps, Arc::new(AtomicUsize::new(0))))),
            None,
            ToolProfile::Full,
        );
        st.no_output_schemas = true;
        let s_without = VijeoServer::new(st);
        let tools_without = s_without.tool_router.read().unwrap().list_all();
        assert!(tools_without.iter().all(|t| t.output_schema.is_none()), "--no-output-schemas must omit all output schemas");
    }

    #[test]
    fn live_resources_and_completions_work_with_pool() {
        use rmcp::model::{ArgumentInfo, ResourceContents};

        let mut caps = CapabilitySet::new();
        caps = caps.supported(Capability::ModelCatalog);
        let pool = BackendPool::from_backend(
            BackendRegistry::new(),
            vec![],
            BackendConfig::default(),
            Some(Arc::new(MockBackend::new("fake", "6.3.0.0", "", caps, Arc::new(AtomicUsize::new(0))))),
            None,
        );

        let status = crate::resources::read_resource_for_pool(crate::resources::URI_STATUS, &pool).unwrap();
        let ResourceContents::TextResourceContents { text, mime_type, .. } = &status.contents[0] else {
            panic!("expected text contents for status");
        };
        assert_eq!(mime_type.as_deref(), Some("application/json"));
        assert!(text.contains("\"id\": \"fake\""), "unexpected status json: {text}");

        let installs = crate::resources::read_resource_for_pool(crate::resources::URI_INSTALLATIONS, &pool).unwrap();
        assert_eq!(installs.contents.len(), 1);

        let families = crate::resources::read_resource_for_pool(crate::resources::URI_CATALOG_FAMILIES, &pool).unwrap();
        assert_eq!(families.contents.len(), 1);

        let models = crate::resources::read_resource_for_pool("vijeo://catalog/models/HMIGTO", &pool).unwrap();
        assert_eq!(models.contents.len(), 1);

        // Completion helper ranks prefix matches first and caps at MAX_VALUES.
        let res = filter_completions(
            vec!["Magelis GTU".into(), "HMIGTO".into(), "HMIG3U".into(), "XBTGT".into()],
            "hmi",
        );
        assert_eq!(res.completion.values, vec!["HMIG3U", "HMIGTO"]);
        assert_eq!(res.completion.total, Some(2));
        assert_eq!(res.completion.has_more, Some(false));

        // Unknown resource completion returns empty list cleanly.
        let req = CompleteRequestParams::new(
            Reference::for_resource(crate::resources::URI_TEMPLATE_MODELS),
            ArgumentInfo::new("family", ""),
        );
        let c = complete_for_pool(&req, &pool);
        assert!(c.completion.values.is_empty());
    }
}
