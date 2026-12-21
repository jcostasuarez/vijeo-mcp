//! Variable listing, editing, cross-references, lookup, and CSV generation/import/export.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::service::RequestContext;
use rmcp::{tool, tool_router, Json, RoleServer};
use vijeo_core::*;

use super::{ops, paginate, VijeoServer};
use crate::server::outputs::*;
use crate::server::params::*;
#[tool_router(router = tools_variables, vis = "pub(super)")]
impl VijeoServer {
    /// Lists variables directly from a `.vdz` (`path`) or open project (`project`), with filters (`folder`, `data_type`, `has_alarm`, `source`, `text`) and pagination (`limit`/`offset`).
    #[tool(title = "List Variables", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_variable_list(&self, Parameters(p): Parameters<VdzVariableListParams>) -> Result<Json<VariablesOut>, CallToolResult> {
        self.blocking(move |b| {
            let text = p.text.as_deref().map(str::to_lowercase);
            let folder_prefix = p.folder.as_deref().map(|f| {
                let trimmed = f.trim().trim_end_matches('.');
                format!("{}.", trimmed.to_lowercase())
            });
            let cfg = ops(b.offline_variables(), Capability::OfflineVariables, b)?;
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
    #[tool(title = "Edit Variables and UDTs", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_variable_edit(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VariablesEditRequest>) -> Result<Json<VariablesEditResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
            let cfg = ops(b.offline_variables(), Capability::OfflineVariables, b)?;
            let want_validate = p.validate.unwrap_or(false) && !p.dry_run;
            let before = if want_validate {
                b.offline_analysis().and_then(|a| a.validate_offline(&p.path, p.target.as_deref()).ok())
            } else {
                None
            };
            let mut res = cfg.edit_file_variables(&p)?;
            if let Some(before_res) = before {
                if res.written {
                    if let Some(Ok(after_res)) = b.offline_analysis().map(|a| a.validate_offline(&res.path, p.target.as_deref())) {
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
    #[tool(title = "Export Variables to CSV", annotations(read_only_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_variable_export_csv(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzVariableExportCsvRequest>) -> Result<Json<VdzVariableExportCsvResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.offline_variables(), Capability::OfflineVariables, b)?.vdz_variable_export_csv(&p)).await
    }

    /// Checks whether a variable exists and its data type in an open project (`project`) or directly in a `.vdz` (`path`).
    #[tool(title = "Look Up Variable", annotations(read_only_hint = true, open_world_hint = false))]
    async fn variable_lookup(&self, Parameters(p): Parameters<VariableLookupParams>) -> Result<Json<VariableLookup>, CallToolResult> {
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
    #[tool(title = "Find Variable Cross-References", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_cross_references(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzCrossReferencesParams>) -> Result<Json<XrefOut>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
            if p.only_unused && p.only_broken {
                return Err(VijeoError::invalid("only_unused/only_broken", "specify at most one of the two"));
            }
            let cfg = ops(b.offline_variables(), Capability::OfflineVariables, b)?;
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

    /// Writes a variables CSV in Vijeo's Export Variables format, ready for Variables › Import Variables.
    /// Validates types, addresses, initial values, and alarms; with `project`, warns about existing names and
    /// unknown scan groups. Does not import anything into the project.
    #[tool(title = "Generate Variables CSV", annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn variables_generate_csv(&self, Parameters(p): Parameters<VariableCsvRequest>) -> Result<Json<VariableCsvResult>, CallToolResult> {
        self.blocking(move |b| ops(b.files(), Capability::VariableCsv, b)?.variables_csv(&p)).await
    }

    /// Bulk-imports variables from CSV (`csv` / `csv_text`) or `variables`: offline into a `.vdz` (`path`, with `save_as`/`overwrite`/`dry_run`) or into an open project (`project`, via UI `Import Variables`).
    #[tool(title = "Import Variables from CSV", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn variables_import(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VariablesImportParams>) -> Result<Json<VariablesImportOut>, CallToolResult> {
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
                let r = ops(b.offline_variables(), Capability::OfflineVariables, b)?.vdz_variables_import(&req)?;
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
}