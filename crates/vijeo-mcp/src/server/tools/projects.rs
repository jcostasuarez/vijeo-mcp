//! Project lifecycle (online + offline .vdz files), targets, hardware config/migration, and builds.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::service::RequestContext;
use rmcp::{tool, tool_router, Json, RoleServer};
use vijeo_core::*;

use super::{ops, trim_build_output, VijeoServer};
use crate::server::outputs::*;
use crate::server::params::*;
#[tool_router(router = tools_projects, vis = "pub(super)")]
impl VijeoServer {
    /// Creates a new project with its first target, saves it to `save_as` (.vdz), and leaves it open.
    #[tool(title = "Create Project (Live IDE)", annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_new(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ProjectNewParams>) -> Result<Json<ProjectInfo>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
            let sel = ModelSelector { model: p.target.model, display: p.target.display };
            ops(b.projects(), Capability::ProjectLifecycle, b)?.new_project(&p.name, &p.save_as, p.overwrite, &p.target.name, &sel)
        })
        .await
    }

    /// Opens a .vdz project in a new Vijeo instance and returns its ID.
    #[tool(title = "Open Project (Live IDE)", annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_open(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ProjectOpenParams>) -> Result<Json<ProjectInfo>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.open(&p.path)).await
    }

    /// Opens a .vdz in a Vijeo window for the user, just like double-clicking: Vijeo imports it into its project
    /// list (Vijeo-Manager) so it becomes visible there. Use this when the user wants to view a project created or
    /// saved with the MCP in Vijeo (MCP-saved .vdz files do not appear in that list until opened). The window belongs
    /// to the user and is not controlled by the MCP. Refuses if Vijeo already has a project with that name.
    #[tool(title = "Open Project in Vijeo IDE", annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn project_show_in_vijeo(&self, Parameters(p): Parameters<ProjectShowParams>) -> Result<Json<ShownProject>, CallToolResult> {
        self.blocking(move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.show_in_vijeo(p.path.as_deref(), p.project.map(ProjectId))).await
    }

    /// Name, path, unsaved changes status, and targets of an open project.
    #[tool(title = "Get Open Project Info", annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_info(&self, Parameters(p): Parameters<ProjectParam>) -> Result<Json<ProjectInfo>, CallToolResult> {
        self.blocking(move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.info(ProjectId(p.project))).await
    }

    /// Saves the project to its current path or to `save_as`. Overwrites the destination .vdz.
    #[tool(title = "Save Open Project", annotations(destructive_hint = true, open_world_hint = false))]
    async fn project_save(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ProjectSaveParams>) -> Result<Json<ProjectInfo>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.save(ProjectId(p.project), p.save_as.as_deref(), p.overwrite)).await
    }

    /// Closes the project and its Vijeo instance. Fails if there are unsaved changes unless `discard=true`.
    #[tool(title = "Close Open Project", annotations(destructive_hint = true, open_world_hint = false))]
    async fn project_close(&self, Parameters(p): Parameters<ProjectCloseParams>) -> Result<Json<ClosedOut>, CallToolResult> {
        self.blocking(move |b| {
            ops(b.projects(), Capability::ProjectLifecycle, b)?.close(ProjectId(p.project), p.discard)?;
            Ok(ClosedOut { closed: p.project })
        })
        .await
    }

    /// Renames the open project (pending project_save; the .vdz file is not renamed).
    #[tool(title = "Rename Open Project", annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn project_rename(&self, Parameters(p): Parameters<ProjectRenameParams>) -> Result<Json<ProjectInfo>, CallToolResult> {
        self.blocking(move |b| ops(b.projects(), Capability::ProjectLifecycle, b)?.rename(ProjectId(p.project), &p.name)).await
    }

    /// Creates a brand-new Vijeo-Designer 6.3 `.vdz` project completely offline (without launching Vijeo-Frame).
    /// Supports custom project/target names, hardware model selection resolved via `TargetInfo` (e.g. `HMIGTO2310`,
    /// `HMIG3U:HMIDT642`) or explicit `family`/`width`/`height`/`display_unit_index`/`color_mode`, plus optional
    /// Ethernet IP/subnet and description. Works even when Vijeo-Designer is not installed.
    #[tool(title = "Create VDZ Project (Offline)", annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_project_new(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzProjectNewParams>) -> Result<Json<VdzProjectNewResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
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
    #[tool(title = "Copy VDZ File", annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_copy(&self, Parameters(p): Parameters<VdzCopyParams>) -> Result<Json<VdzFileResult>, CallToolResult> {
        self.blocking(move |b| ops(b.files(), Capability::VdzFiles, b)?.copy_vdz(&p.path, &p.dest, p.name.as_deref(), p.overwrite)).await
    }

    /// Renames a .vdz without opening Vijeo: the file (`dest`) and/or the project name (`name`; defaults to the new
    /// filename when `dest` is given). Refuses if the file is open in the MCP.
    #[tool(title = "Rename VDZ File", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_rename(&self, Parameters(p): Parameters<VdzRenameParams>) -> Result<Json<VdzFileResult>, CallToolResult> {
        self.blocking(move |b| ops(b.files(), Capability::VdzFiles, b)?.rename_vdz(&p.path, p.dest.as_deref(), p.name.as_deref(), p.overwrite)).await
    }

    /// Moves a .vdz to the Recycle Bin (recoverable from there). Refuses paths inside Vijeo-Manager, the installation
    /// directory, or protected folders, and if open in the MCP. Confirm with the user before calling.
    #[tool(title = "Delete VDZ File to Recycle Bin", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_delete(&self, Parameters(p): Parameters<VdzDeleteParams>) -> Result<Json<VdzFileResult>, CallToolResult> {
        self.blocking(move |b| ops(b.files(), Capability::VdzFiles, b)?.delete_vdz(&p.path)).await
    }

    /// Targets of the project along with their model (canonical hmi_type).
    #[tool(title = "List Targets (Live IDE)", annotations(read_only_hint = true, open_world_hint = false))]
    async fn target_list(&self, Parameters(p): Parameters<ProjectParam>) -> Result<Json<TargetsOut>, CallToolResult> {
        self.blocking(move |b| Ok(TargetsOut { targets: ops(b.targets(), Capability::TargetManage, b)?.list(ProjectId(p.project))? })).await
    }

    /// Adds a target (HMI) to the project. The model is validated against the catalog before calling Vijeo.
    #[tool(title = "Add Target (Live IDE)", annotations(destructive_hint = false, open_world_hint = false))]
    async fn target_add(&self, Parameters(p): Parameters<TargetAddParams>) -> Result<Json<TargetInfo>, CallToolResult> {
        self.blocking(move |b| {
            let sel = ModelSelector { model: p.target.model, display: p.target.display };
            ops(b.targets(), Capability::TargetManage, b)?.add(ProjectId(p.project), &p.target.name, &sel)
        })
        .await
    }

    /// Deletes a target and all of its contents (panels, variables) from the open project.
    #[tool(title = "Delete Target (Live IDE)", annotations(destructive_hint = true, open_world_hint = false))]
    async fn target_delete(&self, Parameters(p): Parameters<TargetParam>) -> Result<Json<DeletedOut>, CallToolResult> {
        self.blocking(move |b| {
            ops(b.targets(), Capability::TargetManage, b)?.delete(ProjectId(p.project), &p.target)?;
            Ok(DeletedOut { deleted: p.target })
        })
        .await
    }

    /// Renames a target (pending project_save).
    #[tool(title = "Rename Target (Live IDE)", annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn target_rename(&self, Parameters(p): Parameters<TargetRenameParams>) -> Result<Json<TargetInfo>, CallToolResult> {
        self.blocking(move |b| ops(b.targets(), Capability::TargetManage, b)?.rename(ProjectId(p.project), &p.target, &p.new_name)).await
    }

    /// Drivers, equipment (with `scan_group_details`: name, storage, `scan_mode`, `scan_interval`, `scan_rate_display`, `scan_rate_ms`, `data_sharing`), download properties, startup/time settings, extended target settings (`extended`: buzzer, startup delay, download method, WebServer, WebGate, DataSharing, Remote Display), and secondary target settings (`secondary`: DHCP/DNS, DataLocations, SRAM flush rate, low-space notification, Windows control, Design'Air port) of each target (`project` or `path`).
    #[tool(title = "Get Target Configuration", annotations(read_only_hint = true, open_world_hint = false))]
    async fn target_config(&self, Parameters(p): Parameters<TargetConfigParams>) -> Result<Json<ProjectConfig>, CallToolResult> {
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
    #[tool(title = "Edit Target Configuration", annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn target_config_set(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<TargetConfigSetParams>) -> Result<Json<ConfigEditResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
            let cfg = ops(b.config(), Capability::ConfigEdit, b)?;
            let want_validate = p.validate.unwrap_or(false) && !p.dry_run;
            let before = if want_validate {
                b.offline_analysis().and_then(|a| a.validate_offline(&p.path, p.target.as_deref()).ok())
            } else {
                None
            };
            let mut res = cfg.edit_file_config_extended(&p.path, p.target.as_deref(), &p.changes, p.save_as.as_deref(), p.overwrite, p.dry_run)?;
            if let Some(before_res) = before {
                if res.written {
                    let after_target = p.target.as_ref().map(|_| res.target.name.as_str());
                    if let Some(Ok(after_res)) = b.offline_analysis().map(|a| a.validate_offline(&res.path, after_target)) {
                        let diff = diff_build_results(&before_res, &after_res);
                        res.validation_diff = serde_json::to_value(diff).ok();
                    }
                }
            }
            Ok(res)
        })
        .await
    }

    /// Migrates a target's hardware model, family, screen resolution, display unit, and color mode directly in a `.vdz` (`PrimaryTarget/Document`, e.g. `HMIG3U` → `HMIGTO2310`). Also returns capability changes and diagnostic diff (`new_diagnostics`/`resolved_diagnostics`). Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Migrate Target Hardware", annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn target_migrate(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<TargetMigrateRequest>) -> Result<Json<TargetMigrateResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.config(), Capability::ConfigEdit, b)?.target_migrate(&p)).await
    }

    /// Lists (`op: "list"`), deep-clones (`op: "clone"`, with `new_name` and optional `new_model` via Vijeo catalog or explicit `family`/`model`/`width`/`height`/`display_unit_index`/`color_mode`), or deletes (`op: "delete"`, refusing to delete the last remaining target) targets directly in a `.vdz` offline. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Manage Targets (Offline)", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_target_lifecycle(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzTargetLifecycleRequest>) -> Result<Json<VdzTargetLifecycleResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.config(), Capability::OfflineTargets, b)?.vdz_target_lifecycle(&p)).await
    }

    /// Builds the entire project (`project` or `path`). Returns errors, warnings, and messages (pass `include_output: true` for the raw log; with `preflight: true` and `path`, validates offline in <100 ms and skips launching Vijeo-Frame if errors are found).
    #[tool(title = "Build Project", annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_build(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<BuildParams>) -> Result<Json<BuildResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
            let ops_b = ops(b.build(), Capability::Build, b)?;
            let res = match (p.project, &p.path) {
                (Some(id), None) => ops_b.build_project(ProjectId(id))?,
                (None, Some(path)) => {
                    if p.preflight.unwrap_or(false) {
                        if let Some(cfg) = b.offline_analysis() {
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
    #[tool(title = "Build Single Target", annotations(destructive_hint = false, open_world_hint = false))]
    async fn target_build(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<TargetBuildParams>) -> Result<Json<BuildResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
            let ops_b = ops(b.build(), Capability::Build, b)?;
            let res = match (p.project, &p.path) {
                (Some(id), None) => ops_b.build_target(ProjectId(id), &p.target)?,
                (None, Some(path)) => {
                    if p.preflight.unwrap_or(false) {
                        if let Some(cfg) = b.offline_analysis() {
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
    #[tool(title = "Get Build Feedback Messages", annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_messages(&self, Parameters(p): Parameters<ProjectParam>) -> Result<Json<FeedbackLog>, CallToolResult> {
        self.blocking(move |b| ops(b.build(), Capability::Build, b)?.feedback(ProjectId(p.project))).await
    }

    /// Exports the open project as XML (`<dir>\<project>.vxml` + images folder).
    #[tool(title = "Export Project XML", annotations(destructive_hint = false, open_world_hint = false))]
    async fn project_export_xml(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ExportXmlParams>) -> Result<Json<XmlExportResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.reports(), Capability::Reports, b)?.export_xml(ProjectId(p.project), &p.dir, p.overwrite)).await
    }
}