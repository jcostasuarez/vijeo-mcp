//! Servidor MCP: herramientas sobre `dyn Backend` (sólo conoce `vijeo-core`).

mod outputs;
mod params;

pub use outputs::*;
pub use params::*;

use std::sync::Arc;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, ListResourcesResult, PaginatedRequestParams, ProgressNotificationParam,
    ReadResourceRequestParams, ReadResourceResponse, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{tool, tool_handler, tool_router, ErrorData as McpError, Json, RoleServer, ServerHandler};
use serde::Serialize;
use vijeo_core::*;

type ToolResult<T> = Result<Json<T>, CallToolResult>;

/// Qué capacidad necesita cada herramienta; las no soportadas no aparecen en `tools/list`.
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
    ("vdz_variable_list", Capability::OfflineVariables),
    ("vdz_variable_edit", Capability::OfflineVariables),
    ("vdz_cross_references", Capability::OfflineVariables),
    ("vdz_panel_list", Capability::OfflineVariables),
    ("vdz_panel_objects", Capability::OfflineVariables),
    ("vdz_action_list", Capability::OfflineVariables),
    ("vdz_panel_report", Capability::OfflineVariables),
    ("vdz_validate", Capability::OfflineVariables),
    ("vdz_panel_clone", Capability::OfflineVariables),
    ("vdz_panel_folder_create", Capability::OfflineVariables),
    ("vdz_equipment_add", Capability::OfflineVariables),
    ("vdz_equipment_remove", Capability::OfflineVariables),
    ("vdz_scangroup_edit", Capability::OfflineVariables),
    ("vdz_panel_render", Capability::OfflineVariables),
    ("vdz_diff", Capability::OfflineVariables),
    ("vdz_doc_export", Capability::OfflineVariables),
    ("vdz_action_edit", Capability::OfflineVariables),
    ("vdz_subsystems", Capability::OfflineVariables),
    ("vdz_security_user_edit", Capability::OfflineVariables),
    ("vdz_recipes_edit", Capability::OfflineVariables),
    ("vdz_datalogging_edit", Capability::OfflineVariables),
    ("vdz_batch", Capability::OfflineVariables),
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

/// Herramientas que dependen exclusivamente de `Vijeo-Frame.exe` UI (ocultadas con `--offline-only`).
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

const INSTRUCTIONS: &str = "\
Controla Vijeo-Designer (HMI Schneider Electric) sin COM: combina edición rápida offline directa sobre `.vdz` y automatización de UI cuando hace falta.

Reglas clave:
- Prefiere herramientas offline (`vdz_*`, `vdz_batch`, `target_config*`, y `panel_*`/`variables_import`/`script_lint`/`variable_lookup` con `path`) siempre que baste: tardan milisegundos y no lanzan Vijeo.
- Para cambios multi-paso sobre un `.vdz` (variables + paneles + objetos + acciones + seguridad), usa `vdz_batch` para ejecutar todo en memoria y validar/escribir atómicamente una sola vez.
- No escribas sobre un `.vdz` que esté abierto con `project_open` (`project_save` + `project_close` antes), ni trabajes dentro de `Vijeo-Manager` o carpetas protegidas.
- Flujo UI (cuando necesitas insertar piezas de Toolchest, añadir drivers nuevos o compilar): `project_open` / `project_new` → `project` (id) → operaciones → `project_save` → `project_close`.
- Los `.vdz` creados/guardados con el MCP no salen en la lista de Vijeo-Manager hasta abrirlos con `project_show_in_vijeo`. Al terminar, indica al usuario la ruta del `.vdz`.
- Antes de compilar (`project_build` / `target_build`), puedes pasar `vdz_validate` (estático, offline). `project_build` no compila fuentes de scripts de acción: usa `script_lint` o `vdz_validate`.
- En `vdz_variable_list` y `vdz_cross_references`, usa filtros (`folder`, `data_type`, `has_alarm`, `only_unused`, `only_broken`) y paginación (`limit`/`offset`) en proyectos grandes. En `panel_edit`/`panel_insert`, usa `defer_save: true` y `return_objects: false` al encadenar cambios.
- Sin herramientas de descarga a HMIs reales. Pide confirmación al usuario antes de `vdz_delete`.

Guías detalladas disponibles como recursos MCP (`resources/read`):
- `vijeo://guide/offline-tools`: paneles offline, `vdz_batch`, `vdz_validate`, `target_config_set` extendido.
- `vijeo://guide/variables-and-scripts`: `vdz_variable_edit` (UDT, estructuras, indirectas, alarmas, escalado), `variables_import`, `script_lint`.
- `vijeo://guide/panels-and-ui`: flujo UI, `panel_edit`/`panel_insert`, Toolchest y compilación.";

pub struct State {
    pub registry: BackendRegistry,
    pub installations: Vec<Installation>,
    pub backend: Option<Arc<dyn Backend>>,
    /// Por qué no hay backend (sin instalación, versión no soportada…).
    pub backend_error: Option<String>,
    /// Si es `true` (`--offline-only`), oculta todas las herramientas que requieren Vijeo-Frame UI.
    pub offline_only: bool,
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
        VijeoError::NotInstalled(_) => Some("Comprueba con vijeo_installations las versiones instaladas."),
        VijeoError::Timeout { .. } => Some("Revisa el estado con project_info o vijeo_status, o cierra el proyecto con discard=true."),
        VijeoError::ModalDialog { .. } => Some("Cierra el diálogo en la ventana de Vijeo o reinicia el proyecto con project_close(discard=true)."),
        VijeoError::ProjectNotFound(_) => Some("Consulta los proyectos abiertos con vijeo_status o ábrelo con project_open."),
        VijeoError::TargetNotFound(_) => Some("Consulta los targets disponibles con target_list o target_config."),
        VijeoError::Limit(_) => Some("Cierra proyectos abiertos con project_close antes de abrir uno nuevo."),
        VijeoError::Refused(_) => Some("Usa una ruta .vdz fuera de Vijeo-Manager y cierra el proyecto en el MCP si está abierto."),
        VijeoError::ServerCrashed { .. } => Some("El proyecto abierto se perdió; vuelve a abrir el .vdz con project_open."),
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

// ---------- servidor ----------

impl VijeoServer {
    pub fn new(state: State) -> Self {
        let mut router = Self::tool_router();
        let caps = state.backend.as_ref().map(|b| b.capabilities().clone()).unwrap_or_default();
        for (tool, cap) in TOOL_CAPS {
            if !caps.is_supported(*cap) {
                router = router.with_disabled(*tool);
            }
        }
        if state.offline_only {
            for tool in ONLINE_ONLY_TOOLS {
                router = router.with_disabled(*tool);
            }
        }
        Self { state: Arc::new(state), tool_router: router }
    }

    pub fn backend(&self) -> Option<Arc<dyn Backend>> {
        self.state.backend.clone()
    }

    /// Ejecuta una operación síncrona del backend fuera del runtime de tokio.
    async fn blocking<T, F>(&self, f: F) -> ToolResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&dyn Backend) -> VijeoResult<T> + Send + 'static,
    {
        let Some(b) = self.state.backend.clone() else {
            let msg = self.state.backend_error.clone().unwrap_or_else(|| "no hay backend".into());
            return Err(error_result(&VijeoError::NotInstalled(msg)));
        };
        match tokio::task::spawn_blocking(move || f(b.as_ref())).await {
            Ok(Ok(v)) => Ok(Json(v)),
            Ok(Err(e)) => {
                tracing::warn!("{e}");
                Err(error_result(&e))
            }
            Err(e) => Err(error_result(&VijeoError::Internal(format!("tarea abortada: {e}")))),
        }
    }

    /// Como `blocking`, pero si el cliente envía `progressToken` en `_meta`, reenvía
    /// `vijeo_core::report_progress` como notificaciones MCP `notifications/progress`.
    async fn blocking_with_progress<T, F>(&self, ctx: RequestContext<RoleServer>, f: F) -> ToolResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&dyn Backend) -> VijeoResult<T> + Send + 'static,
    {
        let Some(token) = ctx.meta.get_progress_token() else {
            return self.blocking(f).await;
        };
        let Some(b) = self.state.backend.clone() else {
            let msg = self.state.backend_error.clone().unwrap_or_else(|| "no hay backend".into());
            return Err(error_result(&VijeoError::NotInstalled(msg)));
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(u64, u64, String)>();
        let peer = ctx.peer.clone();
        let forwarder = tokio::spawn(async move {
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
        let res = tokio::task::spawn_blocking(move || {
            let cb: ProgressCallback = Arc::new(move |progress, total, msg| {
                let _ = tx.send((progress, total, msg.to_owned()));
            });
            vijeo_core::with_progress(cb, || f(b.as_ref()))
        })
        .await;
        let _ = forwarder.await;
        match res {
            Ok(Ok(v)) => Ok(Json(v)),
            Ok(Err(e)) => {
                tracing::warn!("{e}");
                Err(error_result(&e))
            }
            Err(e) => Err(error_result(&VijeoError::Internal(format!("tarea abortada: {e}")))),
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

fn ops<'a, T: ?Sized>(o: Option<&'a T>, cap: Capability, b: &dyn Backend) -> VijeoResult<&'a T> {
    o.ok_or_else(|| VijeoError::Unsupported { capability: cap, version: b.info().product_version.to_string(), reason: "no implementada".into() })
}

#[tool_router]
impl VijeoServer {
    /// Instalaciones de Vijeo-Designer encontradas y backend elegido. No lanza Vijeo.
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

    /// Estado del backend: capacidades, instancias de Vijeo (lista/ocupada/caída) y proyectos abiertos.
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

    /// Modelos HMI del catálogo de la instalación. Filtra por familia, `creatable` o texto.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn catalog_list_models(&self, Parameters(filter): Parameters<ModelFilter>) -> ToolResult<ModelsOut> {
        self.blocking(move |b| {
            let models = ops(b.catalog(), Capability::ModelCatalog, b)?.models(&filter);
            Ok(ModelsOut { count: models.len(), models })
        })
        .await
    }

    /// Familias de HMI del catálogo.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn catalog_list_families(&self) -> ToolResult<FamiliesOut> {
        self.blocking(|b| Ok(FamiliesOut { families: ops(b.catalog(), Capability::ModelCatalog, b)?.families() })).await
    }

    /// Drivers de comunicación instalados (HMI IO). Fabricante, protocolo y medio se deducen del nombre del fichero.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn catalog_list_drivers(&self, Parameters(filter): Parameters<DriverFilter>) -> ToolResult<DriversOut> {
        self.blocking(move |b| {
            let drivers = ops(b.catalog(), Capability::DriverCatalog, b)?.drivers(&filter);
            Ok(DriversOut { count: drivers.len(), drivers })
        })
        .await
    }

    /// Crea un proyecto nuevo con su primer target, lo guarda en `save_as` (.vdz) y lo deja abierto.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_new(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ProjectNewParams>) -> ToolResult<ProjectInfo> {
        self.blocking_with_progress(ctx, move |b| {
            let sel = ModelSelector { model: p.target.model, display: p.target.display };
            ops(b.projects(), Capability::ProjectLifecycle, b)?.new_project(&p.name, &p.save_as, p.overwrite, &p.target.name, &sel)
        })
        .await
    }

    /// Abre un proyecto .vdz en una instancia nueva de Vijeo y devuelve su id.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_open(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ProjectOpenParams>) -> ToolResult<ProjectInfo> {
        self.blocking_with_progress(ctx, move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.open(&p.path)).await
    }

    /// Abre un .vdz en una ventana de Vijeo para el usuario, como el doble clic: Vijeo lo importa a su lista de
    /// proyectos (Vijeo-Manager) y desde entonces lo ve ahí. Úsalo cuando el usuario quiera ver en Vijeo un proyecto
    /// creado o guardado con el MCP (los .vdz del MCP no salen en esa lista hasta abrirlos). La ventana es del usuario:
    /// el MCP no la controla. Se niega si Vijeo ya tiene un proyecto con ese nombre.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn project_show_in_vijeo(&self, Parameters(p): Parameters<ProjectShowParams>) -> ToolResult<ShownProject> {
        self.blocking(move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.show_in_vijeo(p.path.as_deref(), p.project.map(ProjectId))).await
    }

    /// Copia un .vdz sin abrir Vijeo, con otro nombre de proyecto (por defecto, el nombre del fichero nuevo), para que
    /// en Vijeo no choque con el original. La copia se relee antes de ponerla en su sitio.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_copy(&self, Parameters(p): Parameters<VdzCopyParams>) -> ToolResult<VdzFileResult> {
        self.blocking(move |b| ops(b.files(), Capability::VdzFiles, b)?.copy_vdz(&p.path, &p.dest, p.name.as_deref(), p.overwrite)).await
    }

    /// Renombra un .vdz sin abrir Vijeo: el fichero (`dest`) y/o el nombre del proyecto (`name`; con `dest`, por defecto
    /// el nombre del fichero nuevo). Se niega si está abierto en el MCP.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_rename(&self, Parameters(p): Parameters<VdzRenameParams>) -> ToolResult<VdzFileResult> {
        self.blocking(move |b| ops(b.files(), Capability::VdzFiles, b)?.rename_vdz(&p.path, p.dest.as_deref(), p.name.as_deref(), p.overwrite)).await
    }

    /// Manda un .vdz a la Papelera de reciclaje (se recupera desde ahí). Se niega en Vijeo-Manager, la instalación y
    /// las carpetas protegidas, y si está abierto en el MCP. Confirma con el usuario antes de usarla.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_delete(&self, Parameters(p): Parameters<VdzDeleteParams>) -> ToolResult<VdzFileResult> {
        self.blocking(move |b| ops(b.files(), Capability::VdzFiles, b)?.delete_vdz(&p.path)).await
    }

    /// Nombre, ruta, cambios sin guardar y targets de un proyecto abierto.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_info(&self, Parameters(p): Parameters<ProjectParam>) -> ToolResult<ProjectInfo> {
        self.blocking(move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.info(ProjectId(p.project))).await
    }

    /// Guarda el proyecto en su ruta o en `save_as`. Sobrescribe el .vdz de destino.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn project_save(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ProjectSaveParams>) -> ToolResult<ProjectInfo> {
        self.blocking_with_progress(ctx, move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.save(ProjectId(p.project), p.save_as.as_deref(), p.overwrite)).await
    }

    /// Cierra el proyecto y su instancia de Vijeo. Falla si hay cambios sin guardar salvo con `discard=true`.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn project_close(&self, Parameters(p): Parameters<ProjectCloseParams>) -> ToolResult<ClosedOut> {
        self.blocking(move |b| {
            ops(b.projects(), Capability::ProjectLifecycle, b)?.close(ProjectId(p.project), p.discard)?;
            Ok(ClosedOut { closed: p.project })
        })
        .await
    }

    /// Cambia el nombre del proyecto abierto (queda pendiente de project_save; el .vdz no se renombra).
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn project_rename(&self, Parameters(p): Parameters<ProjectRenameParams>) -> ToolResult<ProjectInfo> {
        self.blocking(move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.rename(ProjectId(p.project), &p.name)).await
    }

    /// Targets del proyecto con su modelo (hmi_type canónico).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn target_list(&self, Parameters(p): Parameters<ProjectParam>) -> ToolResult<TargetsOut> {
        self.blocking(move |b| Ok(TargetsOut { targets: ops(b.targets(), Capability::TargetManage, b)?.list(ProjectId(p.project))? })).await
    }

    /// Añade un target (HMI) al proyecto. El modelo se valida contra el catálogo antes de llamar a Vijeo.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn target_add(&self, Parameters(p): Parameters<TargetAddParams>) -> ToolResult<TargetInfo> {
        self.blocking(move |b| {
            let sel = ModelSelector { model: p.target.model, display: p.target.display };
            ops(b.targets(), Capability::TargetManage, b)?.add(ProjectId(p.project), &p.target.name, &sel)
        })
        .await
    }

    /// Borra un target y todo su contenido (paneles, variables) del proyecto abierto.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn target_delete(&self, Parameters(p): Parameters<TargetParam>) -> ToolResult<DeletedOut> {
        self.blocking(move |b| {
            ops(b.targets(), Capability::TargetManage, b)?.delete(ProjectId(p.project), &p.target)?;
            Ok(DeletedOut { deleted: p.target })
        })
        .await
    }

    /// Cambia el nombre de un target (queda pendiente de project_save).
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn target_rename(&self, Parameters(p): Parameters<TargetRenameParams>) -> ToolResult<TargetInfo> {
        self.blocking(move |b| ops(b.targets(), Capability::TargetManage, b)?.rename(ProjectId(p.project), &p.target, &p.new_name)).await
    }

    /// Lista pantallas (base con carpetas, maestros y popups) directamente del `.vdz` (`path`) o de un proyecto abierto (`project`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_panel_list(&self, Parameters(p): Parameters<VdzPanelListParams>) -> ToolResult<ScreensOut> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let sync = p.sync_from_ui.unwrap_or(false);
            let all = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_screens_sync(ProjectId(id), p.target.as_deref(), sync)?,
                (None, Some(path)) => cfg.file_screens(path, p.target.as_deref())?,
                _ => return Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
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

    /// Lee los objetos de un panel base, maestro o popup directamente del `.vdz` (`path`) o del `.SwxCF` de un proyecto abierto (`project`), sin usar el portapapeles.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_panel_objects(&self, Parameters(p): Parameters<VdzPanelObjectsParams>) -> ToolResult<PanelObjectsResult> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => cfg.project_panel_objects_sync(ProjectId(id), p.target.as_deref(), p.group.as_deref(), &p.panel, p.sync_from_ui),
                (None, Some(path)) => cfg.file_panel_objects(path, p.target.as_deref(), p.group.as_deref(), &p.panel),
                _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            }
        })
        .await
    }

    /// Lista acciones globales directamente del `.vdz` (`path`) o de un proyecto abierto (`project`), sin exportar XML.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_action_list(&self, Parameters(p): Parameters<VdzTargetSourceParams>) -> ToolResult<ActionsOut> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let actions = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_actions_sync(ProjectId(id), p.target.as_deref(), p.sync_from_ui)?,
                (None, Some(path)) => cfg.file_actions(path, p.target.as_deref())?,
                _ => return Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            };
            Ok(ActionsOut { count: actions.len(), actions })
        })
        .await
    }

    /// Informe de paneles y sus acciones leído directamente del `.vdz` (`path`) o de un proyecto abierto (`project`), sin exportar XML.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_panel_report(&self, Parameters(p): Parameters<VdzTargetSourceParams>) -> ToolResult<PanelReportsOut> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let panels = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_panel_reports_sync(ProjectId(id), p.target.as_deref(), p.sync_from_ui)?,
                (None, Some(path)) => cfg.file_panel_reports(path, p.target.as_deref())?,
                _ => return Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            };
            Ok(PanelReportsOut { count: panels.len(), panels })
        })
        .await
    }

    /// Validador estático offline previo a compilación (`path` o `project`): enlaces rotos, acciones, variables y scripts.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_validate(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzValidateParams>) -> ToolResult<ValidationReport> {
        self.blocking_with_progress(ctx, move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let opts = ValidateOptions { target: p.target, include_unused: p.include_unused, include_scripts: p.include_scripts };
            match (p.project, &p.path) {
                (Some(id), None) => cfg.validate_project(ProjectId(id), &opts, p.sync_from_ui),
                (None, Some(path)) => cfg.validate_vdz(path, &opts),
                _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            }
        })
        .await
    }

    /// Clona un panel base, maestro o ventana emergente en un `.vdz` sin abrir Vijeo (admite `group`, `panel_id`, `master_panel_id` y `empty: true` en paneles base).
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_clone(&self, Parameters(p): Parameters<VdzPanelCloneRequest>) -> ToolResult<VdzPanelCreateResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_clone(&p)).await
    }

    /// Crea una carpeta de paneles base en un `.vdz` sin abrir Vijeo.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_panel_folder_create(&self, Parameters(p): Parameters<VdzPanelFolderCreateRequest>) -> ToolResult<VdzPanelFolderResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_folder_create(&p)).await
    }

    /// Lote transaccional multi-paso sobre un `.vdz`: abre el `.SwxCF` una sola vez en memoria, ejecuta `steps` en orden (`variables`, `config`, `panel_create`, `panel_clone`, `panel_rename`, `panel_delete`, `panel_folder_create`, `panel_edit`, `panel_insert`, `actions`, `equipment_add`, `equipment_remove`, `scan_group_edit`, `security_users`), valida opcionalmente con `validate_after` y escribe atómicamente una sola vez (rollback limpio si cualquier paso o validación falla).
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_batch(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzBatchRequest>) -> ToolResult<VdzBatchResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_batch(&p)).await
    }

    /// Añade/clona un equipo Modbus TCP offline bajo un driver existente (`Schneider_Modbus_PDL_TCP`) directamente en un `.vdz`, sin abrir Vijeo. Soporta `save_as`, `overwrite` y `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_equipment_add(&self, Parameters(p): Parameters<VdzEquipmentAddRequest>) -> ToolResult<VdzEquipmentAddResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_equipment_add(&p)).await
    }

    /// Elimina un equipo de un driver directamente en un `.vdz`, sin abrir Vijeo. Soporta `save_as`, `overwrite` y `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_equipment_remove(&self, Parameters(p): Parameters<VdzEquipmentRemoveRequest>) -> ToolResult<VdzEquipmentRemoveResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_equipment_remove(&p)).await
    }

    /// Edita la frecuencia (`scan_rate_ms`) y/o renombra un grupo de escaneo directamente en un `.vdz`, sin abrir Vijeo. Soporta `save_as`, `overwrite` y `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_scangroup_edit(&self, Parameters(p): Parameters<VdzScanGroupEditRequest>) -> ToolResult<VdzScanGroupEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_scangroup_edit(&p)).await
    }

    /// Renderiza a SVG 1.1 un panel (base, popup o maestro) de un `.vdz`/`.SwxCF` (`path`) o proyecto abierto (`project`), detectando objetos fuera de límites o solapados (`layout_issues`). Con `save_svg` guarda el fichero y omite el SVG del JSON salvo `include_svg: true`.
    #[tool(annotations(read_only_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_panel_render(&self, Parameters(p): Parameters<VdzPanelRenderParams>) -> ToolResult<VdzPanelRenderResult> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => cfg.render_project_panel(ProjectId(id), &p.options, p.sync_from_ui),
                (None, Some(path)) => cfg.render_file_panel(path, &p.options),
                _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            }
        })
        .await
    }

    /// Comparación semántica offline entre dos `.vdz`/`.SwxCF` (`path_a` vs `path_b`): targets, configuración de red/drivers/equipos, variables, pantallas, objetos gráficos, acciones y scripts.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_diff(&self, Parameters(p): Parameters<VdzDiffParams>) -> ToolResult<VdzDiffResult> {
        self.blocking(move |b| {
            let opts = VdzDiffOptions { target: p.target, include_objects: p.include_objects, include_scripts: p.include_scripts };
            ops(b.config(), Capability::OfflineVariables, b)?.diff_vdz(&p.path_a, &p.path_b, &opts)
        })
        .await
    }

    /// Exporta documentación técnica completa en Markdown de un `.vdz`/`.SwxCF` (`path`) o proyecto abierto (`project`): targets, red, drivers/equipos, variables, alarmas, pantallas, acciones, scripts y referencias cruzadas. Con `save_to` guarda el `.md` en disco.
    #[tool(annotations(read_only_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_doc_export(&self, Parameters(p): Parameters<VdzDocExportParams>) -> ToolResult<VdzDocExportResult> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => cfg.export_project_docs(ProjectId(id), &p.options, p.sync_from_ui),
                (None, Some(path)) => cfg.export_file_docs(path, &p.options),
                _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            }
        })
        .await
    }

    /// Crea, actualiza o elimina acciones globales y acciones de panel (`add_global`, `update_global`, `delete_global`, `add_panel_action`, `update_panel_action`, `delete_panel_action`) directamente en un `.vdz`, resolviendo OIDs y compilando scripts vía `vijeo-script-x86.exe`. Soporta `save_as`, `overwrite` y `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_action_edit(&self, Parameters(p): Parameters<VdzActionEditRequest>) -> ToolResult<VdzActionEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_action_edit(&p)).await
    }

    /// Lee subsistemas del target offline desde un `.vdz`/`.SwxCF` (`path`) o proyecto abierto (`project`): seguridad (grupos, usuarios, política de contraseñas), recetas (grupos, ingredientes, recetas) y registro de datos (`data_logging`). Filtra con `section`.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_subsystems(&self, Parameters(p): Parameters<VdzSubsystemsParams>) -> ToolResult<VdzSubsystemsResult> {
        self.blocking(move |b| {
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => cfg.project_subsystems(ProjectId(id), p.target.as_deref(), p.section, p.sync_from_ui),
                (None, Some(path)) => cfg.file_subsystems(path, p.target.as_deref(), p.section),
                _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            }
        })
        .await
    }

    /// Crea, modifica o elimina usuarios de seguridad (`add`, `set`, `remove` con `name`, `password`, `description`, `group`) directamente en un `.vdz` con hash de contraseña compatible con Vijeo 6.3. Soporta `save_as`, `overwrite` y `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_security_user_edit(&self, Parameters(p): Parameters<VdzSecurityUserEditRequest>) -> ToolResult<VdzSecurityUserEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_security_user_edit(&p)).await
    }

    /// Crea, modifica o elimina recetas y grupos de recetas (`add_recipe`, `set_recipe`, `delete_recipe`, `rename_group`) directamente en un `.vdz`. Soporta `save_as`, `overwrite` y `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_recipes_edit(&self, Parameters(p): Parameters<VdzRecipesEditRequest>) -> ToolResult<VdzRecipesEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_recipes_edit(&p)).await
    }

    /// Crea, modifica o elimina grupos y horario de registro de datos (`add_group`, `set_group`, `delete_group`, `set_schedule`) directamente en un `.vdz`. Soporta `save_as`, `overwrite` y `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_datalogging_edit(&self, Parameters(p): Parameters<VdzDataLoggingEditRequest>) -> ToolResult<VdzDataLoggingEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.vdz_datalogging_edit(&p)).await
    }

    /// Compila todo el proyecto (`project` o `path`). Devuelve errores, warnings y mensajes (pasa `include_output: true` para el log crudo).
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_build(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<BuildParams>) -> ToolResult<BuildResult> {
        self.blocking_with_progress(ctx, move |b| {
            let ops = ops(b.build(), Capability::Build, b)?;
            let res = match (p.project, &p.path) {
                (Some(id), None) => ops.build_project(ProjectId(id))?,
                (None, Some(path)) => ops.build_file(path, None)?,
                _ => return Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            };
            Ok(trim_build_output(res, p.include_output))
        })
        .await
    }

    /// Compila un target (`project` o `path`). Devuelve errores, warnings y mensajes (pasa `include_output: true` para el log crudo).
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn target_build(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<TargetBuildParams>) -> ToolResult<BuildResult> {
        self.blocking_with_progress(ctx, move |b| {
            let ops = ops(b.build(), Capability::Build, b)?;
            let res = match (p.project, &p.path) {
                (Some(id), None) => ops.build_target(ProjectId(id), &p.target)?,
                (None, Some(path)) => ops.build_file(path, Some(&p.target))?,
                _ => return Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            };
            Ok(trim_build_output(res, p.include_output))
        })
        .await
    }

    /// Contenido actual de la ventana de salida (Feedback Zone) de la instancia del proyecto.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_messages(&self, Parameters(p): Parameters<ProjectParam>) -> ToolResult<FeedbackLog> {
        self.blocking(move |b| ops(b.build(), Capability::Build, b)?.feedback(ProjectId(p.project))).await
    }

    /// Drivers, equipos (con `scan_group_details`: nombre, storage, `scan_rate_ms`, `data_sharing`) y propiedades de descarga de cada target (`project` o `path`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn target_config(&self, Parameters(p): Parameters<TargetConfigParams>) -> ToolResult<ProjectConfig> {
        self.blocking(move |b| {
            let c = ops(b.config(), Capability::ProjectConfig, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => c.project_config(ProjectId(id), p.target.as_deref()),
                (None, Some(path)) => c.file_config(path, p.target.as_deref()),
                _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            }
        })
        .await
    }

    /// Edita offline en un `.vdz`: ETH1 (`download`), ETH2 (`eth2`), propiedades/renombre/panel inicial del target (`props`, incl. `initial_panel_id`), ajustes de driver (`drivers`) y equipos (`equipment`, incl. serie/IEC/backup). Soporta `dry_run`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn target_config_set(&self, Parameters(p): Parameters<TargetConfigSetParams>) -> ToolResult<ConfigEditResult> {
        self.blocking(move |b| {
            ops(b.config(), Capability::ConfigEdit, b)?.edit_file_config_extended(&p.path, p.target.as_deref(), &p.changes, p.save_as.as_deref(), p.overwrite, p.dry_run)
        })
        .await
    }

    /// Exporta el proyecto abierto como XML (`<dir>\<proyecto>.vxml` + carpeta de imágenes).
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_export_xml(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ExportXmlParams>) -> ToolResult<XmlExportResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.reports(), Capability::Reports, b)?.export_xml(ProjectId(p.project), &p.dir, p.overwrite)).await
    }

    /// Lista variables directamente del `.vdz` (`path`) o proyecto abierto (`project`), con filtros (`folder`, `data_type`, `has_alarm`, `source`, `text`) y paginación (`limit`/`offset`).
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
                _ => return Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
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

    /// Edita variables y carpetas offline en un `.vdz`: `add`/`set` (incl. `sharing`, `retentive`, `input_range`, `data_scaling`, alarmas BOOL y numéricas `lolo`/`lo`/`hi`/`hihi`/`deadband`/`target`/`minor`/`major`), `clone`, `delete`, `rename`, `rename_folder`, `move`, `move_folder`, `delete_alarm`, `add_folder`, `delete_folder`, `add_data_type`, `add_structure_variable`, `add_indirect`, `set_indirect_template`, `add_alarm_group`, `rename_alarm_group`. Ver recurso `vijeo://guide/variables-and-scripts`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_variable_edit(&self, Parameters(p): Parameters<VariablesEditRequest>) -> ToolResult<VariablesEditResult> {
        self.blocking(move |b| ops(b.config(), Capability::OfflineVariables, b)?.edit_file_variables(&p)).await
    }

    /// Comprueba si existe una variable y su tipo en un proyecto abierto (`project`) o directamente en un `.vdz` (`path`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn variable_lookup(&self, Parameters(p): Parameters<VariableLookupParams>) -> ToolResult<VariableLookup> {
        self.blocking(move |b| {
            let vars = ops(b.variables(), Capability::VariableLookup, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => {
                    let target = p.target.as_deref().ok_or_else(|| VijeoError::invalid("target", "obligatorio con project"))?;
                    vars.lookup(ProjectId(id), target, &p.name)
                }
                (None, Some(path)) => vars.file_lookup(path, p.target.as_deref(), &p.name),
                _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
            }
        })
        .await
    }

    /// Referencias cruzadas de variables (`path` o `project`), variables sin usar (`only_unused`) y enlaces rotos (`only_broken`), con paginación (`limit`/`offset`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_cross_references(&self, Parameters(p): Parameters<VdzCrossReferencesParams>) -> ToolResult<XrefOut> {
        self.blocking(move |b| {
            if p.only_unused && p.only_broken {
                return Err(VijeoError::invalid("only_unused/only_broken", "indica como mucho uno de los dos"));
            }
            let cfg = ops(b.config(), Capability::OfflineVariables, b)?;
            let (target, system, sync) = (p.target.as_deref(), p.include_system, p.sync_from_ui.unwrap_or(false));
            let usage = match (p.project, &p.path) {
                (Some(id), None) => cfg.project_usage_sync(ProjectId(id), target, system, sync)?,
                (None, Some(path)) => cfg.file_usage(path, target, system)?,
                _ => return Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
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

    /// Revisa scripts de un proyecto abierto (`project`) o de un `.vdz` offline (`path`), o un fragmento `script`, con el compilador de Vijeo y reglas estáticas.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn script_lint(&self, Parameters(p): Parameters<ScriptLintParams>) -> ToolResult<ScriptLintOut> {
        self.blocking(move |b| {
            let reports = ops(b.reports(), Capability::ScriptLint, b)?;
            let all = match (p.project, &p.path) {
                (Some(id), None) => reports.lint_scripts(ProjectId(id), p.target.as_deref(), p.script.as_deref())?,
                (None, Some(path)) => reports.lint_file_scripts(path, p.target.as_deref(), p.script.as_deref())?,
                _ => return Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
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

    /// Abre un panel base del proyecto en la ventana de Vijeo (como el doble clic en el Navigator), para que el
    /// usuario lo vea o lo edite. No cambia el proyecto.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn project_goto(&self, Parameters(p): Parameters<GotoParams>) -> ToolResult<GotoOut> {
        self.blocking(move |b| Ok(GotoOut { opened: ops(b.targets(), Capability::PanelOpen, b)?.open_panel(ProjectId(p.project), &p.target, &p.panel)? })).await
    }

    /// Crea un panel base vacío en un `.vdz` offline (`path`, con `folder`/`save_as`/`overwrite`/`dry_run`) o en un proyecto abierto (`project`, `kind`: `base` o `popup`).
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_create(&self, Parameters(p): Parameters<PanelCreateParams>) -> ToolResult<PanelCreateOut> {
        let offline_only = self.state.offline_only;
        self.blocking(move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("el servidor está en modo --offline-only: usa `path` en vez de `project`".into()));
                }
                let target = p.target.as_deref().ok_or_else(|| VijeoError::invalid("target", "obligatorio con project"))?;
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
                let name = p.name.ok_or_else(|| VijeoError::invalid("name", "obligatorio con path"))?;
                let req = VdzPanelCreateRequest {
                    path,
                    target: p.target,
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
            _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
        })
        .await
    }

    /// Renombra un panel o ventana emergente offline en un `.vdz` (`path`, con `save_as`/`overwrite`/`dry_run`) o en un proyecto abierto (`project`). Su ID no cambia.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_rename(&self, Parameters(p): Parameters<PanelRenameParams>) -> ToolResult<PanelRenameOut> {
        let offline_only = self.state.offline_only;
        self.blocking(move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("el servidor está en modo --offline-only: usa `path` en vez de `project`".into()));
                }
                let target = p.target.as_deref().ok_or_else(|| VijeoError::invalid("target", "obligatorio con project"))?;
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
                let group = p.group.or_else(|| (p.kind == PanelKind::Popup).then(|| "Popup Windows".to_owned()));
                let req = VdzPanelRenameRequest {
                    path,
                    target: p.target,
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
            _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
        })
        .await
    }

    /// Borra un panel o ventana emergente offline en un `.vdz` (`path`, con `save_as`/`overwrite`/`dry_run`) o en un proyecto abierto (`project`). Rechaza si tiene referencias salvo `force: true`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_delete(&self, Parameters(p): Parameters<PanelDeleteParams>) -> ToolResult<PanelDeleteOut> {
        let offline_only = self.state.offline_only;
        self.blocking(move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("el servidor está en modo --offline-only: usa `path` en vez de `project`".into()));
                }
                let target = p.target.as_deref().ok_or_else(|| VijeoError::invalid("target", "obligatorio con project"))?;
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
                let group = p.group.or_else(|| (p.kind == PanelKind::Popup).then(|| "Popup Windows".to_owned()));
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
            _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
        })
        .await
    }

    /// Añade un equipo de comunicación (PLC, variador…) a un target del proyecto abierto: a un driver que ya tiene
    /// (por su nombre en el proyecto, como en target_config) o en un driver nuevo (New Driver de Vijeo, por el nombre
    /// que muestra el diálogo), con su nombre y, en equipos de red como Modbus TCP, IP y Unit ID. Devuelve el driver
    /// como queda (equipos, direcciones). Después: project_save.
    #[tool(annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn equipment_add(&self, Parameters(p): Parameters<EquipmentAddRequest>) -> ToolResult<EquipmentAddResult> {
        self.blocking(move |b| ops(b.targets(), Capability::EquipmentAdd, b)?.add_equipment(&p)).await
    }

    /// Valida un XML de proyecto (.vxml) contra el public.xsd de la instalación, sin Vijeo. Devuelve los errores con
    /// línea y columna y un resumen agrupado por mensaje.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn xml_validate(&self, Parameters(p): Parameters<XmlValidateParams>) -> ToolResult<XmlValidation> {
        self.blocking(move |b| ops(b.files(), Capability::XmlValidate, b)?.validate_xml(&p.path, p.max_issues.unwrap_or(50))).await
    }

    /// Escribe un CSV de variables con el formato de Export Variables de Vijeo, listo para Variables › Import Variables.
    /// Valida tipos, direcciones, valores iniciales y alarmas; con `project` avisa de nombres que ya existen y grupos de
    /// escaneo desconocidos. No importa nada en el proyecto.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn variables_generate_csv(&self, Parameters(p): Parameters<VariableCsvRequest>) -> ToolResult<VariableCsvResult> {
        self.blocking(move |b| ops(b.files(), Capability::VariableCsv, b)?.variables_csv(&p)).await
    }

    /// Importa variables masivamente desde CSV (`csv` / `csv_text`) o `variables`: offline en un `.vdz` (`path`, con `save_as`/`overwrite`/`dry_run`) o en un proyecto abierto (`project`, vía UI `Import Variables`).
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn variables_import(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VariablesImportParams>) -> ToolResult<VariablesImportOut> {
        let offline_only = self.state.offline_only;
        self.blocking_with_progress(ctx, move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("el servidor está en modo --offline-only: usa `path` en vez de `project`".into()));
                }
                if p.csv_text.is_some() {
                    return Err(VijeoError::invalid("csv_text", "sólo disponible con `path` (offline); con `project` usa `csv` o `variables`"));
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
            _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
        })
        .await
    }

    /// Edita objetos de un panel (`rename`, `move`, `move_to`, `resize`, `set_text`, `replace`, `delete`, `animate`, `remove_animations`, `set_actions`, `set_colors`, `set_properties`, `remap_panel_ids`): offline en un `.vdz` (`path`, base/maestro/popup, con `save_as`/`overwrite`/`dry_run`) o online en un proyecto abierto (`project`, vía portapapeles de Vijeo). Soporta `return_objects`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_edit(&self, Parameters(p): Parameters<PanelEditParams>) -> ToolResult<PanelChangeOut> {
        let offline_only = self.state.offline_only;
        self.blocking(move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("el servidor está en modo --offline-only: usa `path` en vez de `project`".into()));
                }
                let target = p.target.ok_or_else(|| VijeoError::invalid("target", "obligatorio con project"))?;
                let req = PanelEditRequest {
                    project: ProjectId(id),
                    target,
                    panel: p.panel,
                    operations: p.operations,
                    dry_run: p.dry_run,
                    defer_save: p.defer_save,
                    return_objects: p.return_objects,
                };
                let r = ops(b.panels(), Capability::PanelObjects, b)?.edit(&req)?;
                Ok(PanelChangeOut {
                    target: r.target,
                    group: None,
                    panel: r.panel,
                    applied: r.applied,
                    vdz_path: None,
                    written: None,
                    changes: r.changes,
                    objects: r.objects,
                    warnings: r.warnings,
                    notes: r.notes,
                })
            }
            (None, Some(path)) => {
                let req = VdzPanelEditRequest {
                    path,
                    target: p.target,
                    group: p.group,
                    panel: p.panel,
                    operations: p.operations,
                    save_as: p.save_as,
                    overwrite: p.overwrite,
                    dry_run: p.dry_run,
                    return_objects: p.return_objects,
                };
                let r = ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_edit(&req)?;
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
                    notes: r.notes,
                })
            }
            _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
        })
        .await
    }

    /// Inserta objetos (`create`, `from_panel` + `object` o, con `project`, `toolchest`) en un panel: offline en un `.vdz` (`path`, base/maestro/popup, con `save_as`/`overwrite`/`dry_run`) o online en un proyecto abierto (`project`, vía portapapeles de Vijeo). Soporta `return_objects`.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn panel_insert(&self, Parameters(p): Parameters<PanelInsertParams>) -> ToolResult<PanelChangeOut> {
        let offline_only = self.state.offline_only;
        self.blocking(move |b| match (p.project, p.path) {
            (Some(id), None) => {
                if offline_only {
                    return Err(VijeoError::Refused("el servidor está en modo --offline-only: usa `path` en vez de `project`".into()));
                }
                let target = p.target.ok_or_else(|| VijeoError::invalid("target", "obligatorio con project"))?;
                let req = PanelInsertRequest {
                    project: ProjectId(id),
                    target,
                    panel: p.panel,
                    items: p.items,
                    defer_save: p.defer_save,
                    return_objects: p.return_objects,
                };
                let r = ops(b.panels(), Capability::PanelObjects, b)?.insert(&req)?;
                Ok(PanelChangeOut {
                    target: r.target,
                    group: None,
                    panel: r.panel,
                    applied: r.applied,
                    vdz_path: None,
                    written: None,
                    changes: r.changes,
                    objects: r.objects,
                    warnings: r.warnings,
                    notes: r.notes,
                })
            }
            (None, Some(path)) => {
                let req = VdzPanelInsertRequest {
                    path,
                    target: p.target,
                    group: p.group,
                    panel: p.panel,
                    items: p.items,
                    save_as: p.save_as,
                    overwrite: p.overwrite,
                    dry_run: p.dry_run,
                    return_objects: p.return_objects,
                };
                let r = ops(b.config(), Capability::OfflineVariables, b)?.vdz_panel_insert(&req)?;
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
                    notes: r.notes,
                })
            }
            _ => Err(VijeoError::invalid("project/path", "indica exactamente uno de los dos")),
        })
        .await
    }

    /// Toolchest de la instalación (offline): sin filtros lista bibliotecas; con `library` o `text` lista piezas.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn toolchest_list(&self, Parameters(f): Parameters<ToolchestFilter>) -> ToolResult<ToolchestResult> {
        self.blocking(move |b| ops(b.panels(), Capability::Toolchest, b)?.toolchest(&f)).await
    }

    /// Convierte con DataConverter.exe recetas (`.rcp`) y registros (`.dat`) a CSV/TXT, o CSV a `.rcp`.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn data_convert(&self, Parameters(p): Parameters<DataConvertRequest>) -> ToolResult<DataConvertResult> {
        self.blocking(move |b| ops(b.files(), Capability::DataConvert, b)?.convert_data(&p)).await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for VijeoServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_resources().build())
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_a_capability_or_is_global() {
        let names: Vec<String> = VijeoServer::tool_router().list_all().into_iter().map(|t| t.name.to_string()).collect();
        for n in &names {
            let global = n == "vijeo_installations" || n == "vijeo_status";
            assert!(global || TOOL_CAPS.iter().any(|(t, _)| t == n), "{n} sin capacidad en TOOL_CAPS");
        }
        for (t, _) in TOOL_CAPS {
            assert!(names.iter().any(|n| n == t), "{t} en TOOL_CAPS no existe");
        }
    }

    #[test]
    fn without_backend_only_global_tools() {
        let s = VijeoServer::new(State {
            registry: BackendRegistry::new(),
            installations: vec![],
            backend: None,
            backend_error: Some("x".into()),
            offline_only: false,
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
            assert!(all_router_names.iter().any(|n| n == t), "{t} en ONLINE_ONLY_TOOLS no existe");
        }

        let full = VijeoServer::new(State {
            registry: BackendRegistry::new(),
            installations: vec![],
            backend: Some(Arc::new(FullCapsBackend(caps.clone()))),
            backend_error: None,
            offline_only: false,
        });
        let full_names: Vec<String> = full.tool_router.list_all().into_iter().map(|t| t.name.to_string()).collect();

        let off = VijeoServer::new(State {
            registry: BackendRegistry::new(),
            installations: vec![],
            backend: Some(Arc::new(FullCapsBackend(caps))),
            backend_error: None,
            offline_only: true,
        });
        let off_names: Vec<String> = off.tool_router.list_all().into_iter().map(|t| t.name.to_string()).collect();

        assert_eq!(full_names.len() - off_names.len(), ONLINE_ONLY_TOOLS.len());
        for t in ONLINE_ONLY_TOOLS {
            assert!(full_names.iter().any(|n| n == t), "modo completo debe incluir {t}");
            assert!(!off_names.iter().any(|n| n == t), "--offline-only debe ocultar {t}");
        }
        // Las herramientas offline y unificadas siguen disponibles en --offline-only.
        for keep in [
            "vijeo_installations",
            "vijeo_status",
            "catalog_list_models",
            "vdz_batch",
            "vdz_validate",
            "vdz_panel_objects",
            "vdz_panel_report",
            "vdz_action_list",
            "panel_create",
            "panel_rename",
            "panel_delete",
            "panel_edit",
            "panel_insert",
            "variables_import",
        ] {
            assert!(off_names.iter().any(|n| n == keep), "--offline-only debe conservar {keep}");
        }
    }
}
