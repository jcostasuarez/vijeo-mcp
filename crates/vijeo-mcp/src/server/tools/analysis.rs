//! Offline validation, diagnostics, impact previews, simulation, repair, overview, diff, documentation export, and atomic batching.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::service::RequestContext;
use rmcp::{tool, tool_router, Json, RoleServer};
use vijeo_core::*;

use super::{ops, trim_build_output, ToolResult, VijeoServer};
use crate::server::params::*;
#[tool_router(router = tools_analysis, vis = "pub(super)")]
impl VijeoServer {
    /// Compact orientation summary of a `.vdz`/`.SwxCF` (`path`) or open project (`project`) in a single call: targets, model/resolution/IP, variable counts by type, equipment and scan groups, screens (base/popup/master), actions, and subsystems.
    #[tool(title = "Inspect Project Overview", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_overview(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzTargetSourceParams>) -> Result<Json<VdzOverviewResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
            let cfg = ops(b.offline_analysis(), Capability::OfflineAnalysis, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => cfg.overview_project(ProjectId(id), p.target.as_deref(), p.sync_from_ui),
                (None, Some(path)) => cfg.overview_file(path, p.target.as_deref()),
                _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            }
        })
        .await
    }

    /// Multi-step transactional batch on a `.vdz`: opens `.SwxCF` once in memory, executes `steps` in order (`variables`, `config`, `panel_create`, `panel_clone`, `panel_rename`, `panel_delete`, `panel_props_edit`, `panel_move`, `panel_folder_create`, `panel_folder_rename`, `panel_folder_delete`, `panel_import`, `panel_edit`, `panel_insert` [incl. offline `toolchest_part`], `actions` [incl. native ops], `equipment_add`, `equipment_rename`, `equipment_remove`, `scan_group_edit`, `driver_edit`, `plc_dialog_table`, `alarm_group_edit`, `target_lifecycle`, `security_users`, `recipes`, `data_logging`, `popup_window_edit`, `target_migrate`, `languages`, `resource_edit`, `data_files`, `function_keys`, `peripherals`), optionally validates with `validate_after`, and writes atomically once (clean rollback if any step or validation fails). Example: `{"path":"C:\\p.vdz","steps":[{"step":"panel_create","name":"Pumps"},{"step":"panel_insert","panel":"Pumps","items":[{"create":{"type":"text","text":"OK"},"x":10,"y":10}]}],"validate_after":true}`.
    #[tool(title = "Run Atomic VDZ Batch", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_batch(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzBatchRequest>) -> Result<Json<VdzBatchResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.offline_analysis(), Capability::OfflineBatch, b)?.vdz_batch(&p)).await
    }

    /// Offline semantic comparison between two `.vdz`/`.SwxCF` files (`path_a` vs `path_b`): targets, network/driver/equipment config, variables, screens, graphical objects, actions, and scripts. Use `summary_only: true` for a fast summary without objects or scripts.
    #[tool(title = "Diff Two VDZ Projects", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_diff(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzDiffParams>) -> Result<Json<VdzDiffResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
            let opts = VdzDiffOptions {
                target: p.target,
                include_objects: !p.summary_only && p.include_objects,
                include_scripts: !p.summary_only && p.include_scripts,
            };
            ops(b.offline_analysis(), Capability::OfflineAnalysis, b)?.diff_vdz(&p.path_a, &p.path_b, &opts)
        })
        .await
    }

    /// Exports complete technical documentation in Markdown from a `.vdz`/`.SwxCF` (`path`) or open project (`project`): targets, network, drivers/equipment, variables, alarms, screens, actions, scripts, and cross-references. With `save_to`, writes the `.md` file to disk.
    #[tool(title = "Export Project Documentation", annotations(read_only_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_doc_export(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzDocExportParams>) -> Result<Json<VdzDocExportResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
            let cfg = ops(b.offline_analysis(), Capability::OfflineAnalysis, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => cfg.export_project_docs(ProjectId(id), &p.options, p.sync_from_ui),
                (None, Some(path)) => cfg.export_file_docs(path, &p.options),
                _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            }
        })
        .await
    }

    /// Pre-build offline static validator (`path` or `project`): broken links, actions, variables, and scripts.
    #[tool(title = "Validate VDZ Static Structure", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_validate(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzValidateParams>) -> Result<Json<ValidationReport>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
            let cfg = ops(b.offline_analysis(), Capability::OfflineValidation, b)?;
            let opts = ValidateOptions { target: p.target, include_unused: p.include_unused, include_scripts: p.include_scripts };
            match (p.project, &p.path) {
                (Some(id), None) => cfg.validate_project(ProjectId(id), &opts, p.sync_from_ui),
                (None, Some(path)) => cfg.validate_vdz(path, &opts),
                _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            }
        })
        .await
    }

    /// Preview legacy repairs for numeric limits, equipment labels and counters. Explicit scale, ETH2 and panel corrections require target. Set dry_run=false and a new save_as to write a verified copy. Never overwrites the source.
    #[tool(title = "Repair Legacy VDZ Issues", annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_repair(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzRepairRequest>) -> Result<Json<VdzRepairReport>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.offline_analysis(), Capability::OfflineRepair, b)?.vdz_repair(&p)).await
    }

    /// Replay 15 offline heartbeat scenarios. Optional explore checks bounded implications. Use coverage to generate boundary tests, compare.path for paired VDZ regression checks, infer to learn candidate invariants and diagnose for single-input contrasts and simulated correction proposals. With samples and sequence, check state transitions, feedback deadlines, restarts and conflicting requests. Unknown inputs stay unknown. No runtime, PLC connection or project writes.
    #[tool(title = "Simulate Heartbeat Scenarios", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_simulate(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<SimRequest>) -> Result<Json<SimReport>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.offline_analysis(), Capability::OfflineSimulation, b)?.vdz_simulate(&p)).await
    }

    /// Checks a `.vdz` offline with MCP editor rules (990xx) and Vijeo-Designer 6.3 compiler checks (Feedback Zone + `BuildResult` + `ScriptEngine.dll`), without launching `Vijeo-Frame.exe`.
    #[tool(title = "Validate Project Offline", annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_validate_offline(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<OfflineValidateParams>) -> Result<Json<BuildResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
            let cfg = ops(b.offline_analysis(), Capability::OfflineValidation, b)?;
            let res = cfg.validate_offline(&p.path, p.target.as_deref())?;
            Ok(trim_build_output(res, p.include_output))
        })
        .await
    }

    /// Compares offline diagnostics between two `.vdz` files (`before_path` vs `after_path`): added, resolved, unchanged, and `regression`.
    #[tool(title = "Compare Validation Diagnostics", annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_validate_diff(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ValidateDiffParams>) -> ToolResult<serde_json::Value> {
        self.blocking_with_progress(ctx, move |b| ops(b.offline_analysis(), Capability::OfflineValidation, b)?.validate_diff(&p.before_path, &p.after_path, p.target.as_deref())).await
    }

    /// Diagnoses a `.vdz` offline (including `ScriptEngine.dll`) and returns actionable suggestions (Levenshtein, ExprMgr, capabilities, I/O, security).
    #[tool(title = "Diagnose Project Offline", annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_diagnose(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<DiagnoseParams>) -> ToolResult<serde_json::Value> {
        self.blocking_with_progress(ctx, move |b| ops(b.offline_analysis(), Capability::OfflineValidation, b)?.diagnose_offline(&p.path, p.target.as_deref())).await
    }

    /// Audits unused variables, panels, and popups offline + compact cross-reference map.
    #[tool(title = "Audit Unused Elements", annotations(read_only_hint = true, open_world_hint = false))]
    async fn project_unused_audit(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<UnusedAuditParams>) -> ToolResult<serde_json::Value> {
        self.blocking_with_progress(ctx, move |b| ops(b.offline_analysis(), Capability::OfflineValidation, b)?.audit_unused(&p.path, p.target.as_deref())).await
    }

    /// Simulates migrating a target to another HMI model (`new_model`) and reports capability changes and new errors/warnings.
    #[tool(title = "Preview Target Migration", annotations(read_only_hint = true, open_world_hint = false))]
    async fn target_migrate_check(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<TargetMigrateCheckParams>) -> ToolResult<serde_json::Value> {
        self.blocking_with_progress(ctx, move |b| ops(b.offline_analysis(), Capability::OfflineValidation, b)?.check_target_migration(&p.path, &p.target, &p.new_model)).await
    }

    /// Simulates changing a variable's data type (`new_type`) and reports expressions/actions that would break.
    #[tool(title = "Preview Variable Retype Impact", annotations(read_only_hint = true, open_world_hint = false))]
    async fn variable_type_impact(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VariableTypeImpactParams>) -> ToolResult<serde_json::Value> {
        self.blocking_with_progress(ctx, move |b| ops(b.offline_analysis(), Capability::OfflineValidation, b)?.check_variable_type_impact(&p.path, &p.variable, &p.new_type, p.target.as_deref())).await
    }

    /// Previews the impact of renaming a variable (name validity, collisions, and all references).
    #[tool(title = "Preview Variable Rename", annotations(read_only_hint = true, open_world_hint = false))]
    async fn variable_rename_preview(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VariableRenamePreviewParams>) -> ToolResult<serde_json::Value> {
        self.blocking_with_progress(ctx, move |b| ops(b.offline_analysis(), Capability::OfflineValidation, b)?.preview_variable_rename(&p.path, &p.old_name, &p.new_name)).await
    }
}