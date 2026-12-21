//! Global server tools (`vijeo_*`), installation catalogs, XML validation, Toolchest, and DataConverter.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::service::RequestContext;
use rmcp::{tool, tool_router, Json, RoleServer};
use vijeo_core::*;

use super::{error_result, ops, VijeoServer};
use crate::server::outputs::*;
use crate::server::params::*;
#[tool_router(router = tools_system, vis = "pub(super)")]
impl VijeoServer {
    /// Discovered Vijeo-Designer installations and selected backend. Does not launch Vijeo.
    #[tool(title = "List Vijeo Installations", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vijeo_installations(&self) -> Json<InstallationsOut> {
        let active_backend = self.state.pool.active().map(|b| b.info());
        let selected_dir = active_backend
            .as_ref()
            .filter(|info| !info.frame_dir.as_os_str().is_empty())
            .map(|info| info.frame_dir.as_path());
        let installations = self
            .state
            .pool
            .installations()
            .iter()
            .map(|i| {
                let d = self.state.pool.registry().describe(i);
                InstallationOut {
                    backend: d.map(|(id, _)| id.to_owned()),
                    support: d.map(|(_, s)| s).unwrap_or(Support::No),
                    selected: selected_dir == Some(i.frame_dir.as_path()),
                    installation: i.clone(),
                }
            })
            .collect();
        Json(InstallationsOut {
            installations,
            backends: self.state.pool.registry().ids().into_iter().map(String::from).collect(),
            active_backend,
            error: self.state.pool.error(),
        })
    }

    /// Switches the active Vijeo-Designer backend at runtime (e.g. `"6.2"`, `"6.3"`, `"auto"`, or pure `offline: true` mode),
    /// dynamically rebuilding the exposed MCP tool list and sending `notifications/tools/list_changed`.
    #[tool(title = "Select Vijeo Version", annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn vijeo_select_version(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(p): Parameters<SelectVersionParams>,
    ) -> Result<Json<SelectVersionOut>, CallToolResult> {
        let state = self.state.clone();
        let version = p.version;
        let offline = p.offline;
        let outcome = match tokio::task::spawn_blocking(move || state.pool.select_version(version.as_deref(), offline)).await {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => {
                tracing::warn!("{e}");
                return Err(error_result(&e));
            }
            Err(e) => return Err(error_result(&VijeoError::Internal(format!("task aborted: {e}")))),
        };
        let (exposed_tools, disabled_tools) = self.refresh_router();
        if let Err(e) = ctx.peer.notify_tool_list_changed().await {
            tracing::debug!("failed to send tools/list_changed notification: {e}");
        }
        self.notify_subscribed_live_resources(&ctx.peer).await;
        Ok(Json(SelectVersionOut {
            backend: outcome.current,
            previous_backend: outcome.previous,
            reused: outcome.reused,
            capabilities: outcome.capabilities,
            exposed_tools,
            disabled_tools,
            loaded_backends: outcome.loaded,
        }))
    }

    /// Backend status: capabilities, Vijeo instances (ready/busy/crashed), open projects, and loaded backends.
    #[tool(title = "Get Server Status", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vijeo_status(&self) -> Result<Json<StatusOut>, CallToolResult> {
        let loaded_backends = self.state.pool.loaded();
        self.blocking(move |b| {
            Ok(StatusOut {
                backend: b.info(),
                capabilities: b.capabilities().clone(),
                status: b.status(),
                projects: b.projects().map(|p| p.list()).unwrap_or_default(),
                loaded_backends,
            })
        })
        .await
    }

    /// HMI models from the installation catalog. Filter by family, `creatable`, or text.
    #[tool(title = "List HMI Models", annotations(read_only_hint = true, open_world_hint = false))]
    async fn catalog_list_models(&self, Parameters(filter): Parameters<ModelFilter>) -> Result<Json<ModelsOut>, CallToolResult> {
        self.blocking(move |b| {
            let models = ops(b.catalog(), Capability::ModelCatalog, b)?.models(&filter);
            Ok(ModelsOut { count: models.len(), models })
        })
        .await
    }

    /// HMI families from the installation catalog.
    #[tool(title = "List HMI Families", annotations(read_only_hint = true, open_world_hint = false))]
    async fn catalog_list_families(&self) -> Result<Json<FamiliesOut>, CallToolResult> {
        self.blocking(|b| Ok(FamiliesOut { families: ops(b.catalog(), Capability::ModelCatalog, b)?.families() })).await
    }

    /// Installed communication drivers (HMI IO). Manufacturer, protocol, and transport are inferred from the filename.
    #[tool(title = "List I/O Drivers", annotations(read_only_hint = true, open_world_hint = false))]
    async fn catalog_list_drivers(&self, Parameters(filter): Parameters<DriverFilter>) -> Result<Json<DriversOut>, CallToolResult> {
        self.blocking(move |b| {
            let drivers = ops(b.catalog(), Capability::DriverCatalog, b)?.drivers(&filter);
            Ok(DriversOut { count: drivers.len(), drivers })
        })
        .await
    }

    /// Validates a project XML (.vxml) against the installation's public.xsd without launching Vijeo. Returns errors
    /// with line and column numbers plus a summary grouped by message.
    #[tool(title = "Validate Project XML", annotations(read_only_hint = true, open_world_hint = false))]
    async fn xml_validate(&self, Parameters(p): Parameters<XmlValidateParams>) -> Result<Json<XmlValidation>, CallToolResult> {
        self.blocking(move |b| ops(b.files(), Capability::XmlValidate, b)?.validate_xml(&p.path, p.max_issues.unwrap_or(50))).await
    }

    /// Installation Toolchest (offline): without filters lists libraries; with `library` or `text` lists parts.
    #[tool(title = "List Toolchest Libraries", annotations(read_only_hint = true, open_world_hint = false))]
    async fn toolchest_list(&self, Parameters(f): Parameters<ToolchestFilter>) -> Result<Json<ToolchestResult>, CallToolResult> {
        self.blocking(move |b| ops(b.panels(), Capability::Toolchest, b)?.toolchest(&f)).await
    }

    /// Converts recipes (`.rcp`) and data logs (`.dat`) to CSV/TXT, or CSV to `.rcp`, using DataConverter.exe.
    #[tool(title = "Convert Recipe or Log Data", annotations(destructive_hint = true, open_world_hint = false))]
    async fn data_convert(&self, Parameters(p): Parameters<DataConvertRequest>) -> Result<Json<DataConvertResult>, CallToolResult> {
        self.blocking(move |b| ops(b.files(), Capability::DataConvert, b)?.convert_data(&p)).await
    }
}