//! Actions, scripts, languages, alarms, security, recipes, data logging, resources, toolchest, data files, function keys, and peripherals.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::service::RequestContext;
use rmcp::{tool, tool_router, Json, RoleServer};
use vijeo_core::*;

use super::{ops, paginate, VijeoServer};
use crate::server::outputs::*;
use crate::server::params::*;
#[tool_router(router = tools_subsystems, vis = "pub(super)")]
impl VijeoServer {
    /// Lists global actions directly from a `.vdz` (`path`) or open project (`project`), without exporting XML. Supports pagination (`limit`/`offset`).
    #[tool(title = "List Global Actions", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_action_list(&self, Parameters(p): Parameters<VdzActionListParams>) -> Result<Json<ActionsOut>, CallToolResult> {
        self.blocking(move |b| {
            let cfg = ops(b.offline_subsystems(), Capability::OfflineActions, b)?;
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

    /// Creates, updates, or deletes global and panel actions (`add_global`, `update_global`, `delete_global`, `add_panel_action`, `update_panel_action`, `delete_panel_action`) directly in a `.vdz`, supporting both full structured native operations (`bit_set`/`set`, `bit_reset`/`reset`, `bit_toggle`/`toggle`, `bit_momentary_on`/`momentary_on`, `bit_momentary_off`/`momentary_off`, `word_set`/`add`/`subtract`/`and`/`or`/`xor`, `string_overwrite`/`add`, `change_panel`, `previous_panel`, `open_popup`, `close_popup`, `play_sound`, `stop_sound`, `beep`, `login`/`logout`, `lock_input`/`unlock_input`, `restart_runtime`/`exit_runtime`, `configuration`, `event_log`, `open_alarm_panel`, `controller_start`/`stop`, `backlight_color`, `set_language`, `set_system_language`, `delay`, `alarm_summary`, `decision`, `other`) and compiled `script` operations via `vijeo-script-x86.exe`. Supports `save_as`, `overwrite`, `dry_run`, and `validate: true` (returns `validation_diff`).
    #[tool(title = "Edit Actions and Scripts", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_action_edit(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzActionEditRequest>) -> Result<Json<VdzActionEditResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
            let cfg = ops(b.offline_subsystems(), Capability::OfflineActions, b)?;
            let want_validate = p.validate.unwrap_or(false) && !p.dry_run;
            let before = if want_validate {
                b.offline_analysis().and_then(|a| a.validate_offline(&p.path, p.target.as_deref()).ok())
            } else {
                None
            };
            let mut res = cfg.vdz_action_edit(&p)?;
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

    /// Lists (`op: "list"`), validates (`op: "validate"`), or recompiles (`op: "recompile"`, with optional `dry_run`/`save_as`/`overwrite`) all scripts in a target (global actions, panel actions, and switches) offline. Reports `supports_user_functions: false` per Vijeo-Designer 6.3 (no standalone User Functions / Script Library subsystem exists in `.SwxCF`).
    #[tool(title = "Manage Target Scripts", annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_scripts(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzScriptsRequest>) -> Result<Json<VdzScriptsResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| ops(b.offline_subsystems(), Capability::OfflineActions, b)?.vdz_scripts(&p)).await
    }

    /// Checks scripts in an open project (`project`), an offline `.vdz` (`path`), or a standalone `script` snippet, using the Vijeo compiler and static rules.
    #[tool(title = "Lint Action Scripts", annotations(read_only_hint = true, open_world_hint = false))]
    async fn script_lint(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<ScriptLintParams>) -> Result<Json<ScriptLintOut>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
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

    /// Reads target subsystems offline from a `.vdz`/`.SwxCF` (`path`) or open project (`project`): security (groups, users, password policy), recipes (detailed groups, manager settings, ingredients with variables/limits/editability, recipes), data logging (`data_logging`), alarm groups (`alarms`), and resource libraries (`resources`: `TextLibrary`, `ColorLibrary`, `ImageLibrary`, `FontLibrary`, `managed_bitmaps`). Filter with `section`.
    #[tool(title = "Inspect Target Subsystems", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_subsystems(&self, ctx: RequestContext<RoleServer>, Parameters(p): Parameters<VdzSubsystemsParams>) -> Result<Json<VdzSubsystemsResult>, CallToolResult> {
        self.blocking_with_progress(ctx, move |b| {
            let cfg = ops(b.offline_subsystems(), Capability::OfflineSubsystems, b)?;
            match (p.project, &p.path) {
                (Some(id), None) => cfg.project_subsystems(ProjectId(id), p.target.as_deref(), p.section, p.sync_from_ui),
                (None, Some(path)) => cfg.file_subsystems(path, p.target.as_deref(), p.section),
                _ => Err(VijeoError::invalid("project/path", "specify exactly one of the two")),
            }
        })
        .await
    }

    /// Lists target languages (index, name, description, default font, entry count, initial/active flags) from a `.vdz`/`.SwxCF` (`path`) or open project (`project`). Pass `include_translations: true` (with optional `limit`/`offset`) to export all translation rows (`string_id` → `{language: text}`).
    #[tool(title = "List Target Languages", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_language_list(&self, Parameters(p): Parameters<VdzLanguageListParams>) -> Result<Json<VdzLanguageListResult>, CallToolResult> {
        self.blocking(move |b| {
            let cfg = ops(b.offline_subsystems(), Capability::OfflineSubsystems, b)?;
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
    #[tool(title = "Edit Languages and Translations", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_language_edit(&self, Parameters(p): Parameters<VdzLanguageEditRequest>) -> Result<Json<VdzLanguageEditResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_subsystems(), Capability::OfflineSubsystems, b)?.vdz_language_edit(&p)).await
    }

    /// Creates, edits, or deletes target ResourceLibrary entries (`add_text`, `edit_text`, `delete_text`, `add_color`, `edit_color`, `delete_color`, `add_image`, `edit_image`, `delete_image`) directly in a `.vdz` (`ResourceManagerStream` + `BitmapManagerData` + `LangManagerData`). Names start with a letter, contain only letters and digits (32 UTF-16 units max) and must be unique across libraries. New lists require 1 to 255 states. Text and image lists use unique signed 32-bit integer triggers. Resource blink is 0 (None), 1 (Slow) or 2 (Fast). Omit pattern for plain color lists. Labels allow up to 255 UTF-16 units per language. Check variable types and quote literal text in timestamps. Image states support `empty`, `existing_bitmap_id`, `existing_bitmap_key`, `import_file` (PNG/JPEG/BMP on disk), or `import_base64`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Edit Resource Libraries", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_resource_edit(&self, Parameters(p): Parameters<VdzResourceEditRequest>) -> Result<Json<VdzResourceEditResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_subsystems(), Capability::OfflineSubsystems, b)?.vdz_resource_edit(&p)).await
    }

    /// Browses/searches (`op: "list"`, with optional `filter`, `category`, `roots`, `limit`/`offset`) and inspects (`op: "inspect"`, with `part_path` as addressable path or `Category\PartName`/`Category\PartNNN` query) installed Vijeo-Designer 6.3 Toolchest parts offline, returning widget trees, SmartObject definitions, bindable parameters, texts, embedded bitmaps, and `insertable_offline` status.
    #[tool(title = "Browse Offline Toolchest", annotations(read_only_hint = true, open_world_hint = false))]
    async fn vdz_toolchest(&self, Parameters(p): Parameters<VdzToolchestRequest>) -> Result<Json<VdzToolchestResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_subsystems(), Capability::OfflineSubsystems, b)?.vdz_toolchest(&p)).await
    }

    /// Lists (`op: "list"`), adds (`op: "add"`), deletes (`op: "delete"`), or edits properties (`op: "edit_properties"`) of target DataFiles (`sound`, `text`, `video`, `browser`, `fep`) directly in a `.vdz`, keeping `.SwxCF` `DataFileList/*` and `.vdz` `DataFilesBackup/T_<N>/*` synchronized. Supports `source_path`, `content_text`, or `content_base64`, plus `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Manage Data Files", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_data_files(&self, Parameters(p): Parameters<VdzDataFilesRequest>) -> Result<Json<VdzDataFilesResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_subsystems(), Capability::OfflineSubsystems, b)?.vdz_data_files(&p)).await
    }

    /// Lists or edits target hardware FunctionKeys (`op: "list"`, `op: "edit_key"` for `F1`..`F26`/`System`/`Print` with `when_touch`/`while_touch`/`when_release` actions, interlock, security group, hold delay, or `remove: true`) and IlluminatedSwitches (`op: "list_illuminated"`, `op: "edit_illuminated"` for switches `1..=5`) directly in a `.vdz`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Edit Hardware Function Keys", annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_function_keys(&self, Parameters(p): Parameters<VdzFunctionKeysRequest>) -> Result<Json<VdzFunctionKeysResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_subsystems(), Capability::OfflineSubsystems, b)?.vdz_function_keys(&p)).await
    }

    /// Reads (`op: "read"`) or edits (`op: "edit"`) target peripherals offline in a `.vdz`: `backlight_timezone` (backlight saver/timeout/color/brightness, TimeZone & DST, USB keyboard/mouse, panel touch), `email` (SMTP servers and recipient groups), `printer` (serial/LPR/IPP/USB driver, paper size/orientation/margins), and read-only `forms` metadata. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Manage Target Peripherals", annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_peripherals(&self, Parameters(p): Parameters<VdzPeripheralsRequest>) -> Result<Json<VdzPeripheralsResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_subsystems(), Capability::OfflineSubsystems, b)?.vdz_peripherals(&p)).await
    }

    /// Adds (`op: "add"`), edits (`op: "edit"`), or deletes (`op: "delete"`, with optional `force: true` to unbind referencing variables) alarm groups directly in a `.vdz` (`Alarms/AlarmUnitManager`, `Alarms/AlarmUnits`, `TagDatabase`, and `LangManagerData`). Supports all `AlarmGroupChanges` fields (`new_name`, `description`, `history_records`, `log_records`, `alarm_behavior`, `save_to_file`, `data_location`, `save_to_subfolder`, `auto_increment`, `alarm_data_sharing`, `alarm_dynamic_enabled`, `alarm_update_dynamic_text`), `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Edit Alarm Groups", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_alarm_group_edit(&self, Parameters(p): Parameters<VdzAlarmGroupEditRequest>) -> Result<Json<VdzAlarmGroupEditResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_subsystems(), Capability::OfflineSubsystems, b)?.vdz_alarm_group_edit(&p)).await
    }

    /// Creates, modifies, or deletes security users, groups, target security config, and password policy (`add`, `set`, `remove`, `add_group`, `set_group`, `remove_group`, `set_config` incl. logout panels, inactivity timeout, mode, `secured_object_display`, `webgate_security`, `data_manager_security`, `download_security`, and `set_password_policy`) directly in a `.vdz`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Edit Security Users and Groups", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_security_user_edit(&self, Parameters(p): Parameters<VdzSecurityUserEditRequest>) -> Result<Json<VdzSecurityUserEditResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_subsystems(), Capability::OfflineSubsystems, b)?.vdz_security_user_edit(&p)).await
    }

    /// Creates, modifies, or deletes recipes, recipe groups, ingredients, and manager settings (`add_group`, `delete_group`, `edit_group`, `edit_manager`, `add_ingredient`, `remove_ingredient`, `edit_ingredient`, `add_recipe`, `set_recipe`, `delete_recipe`, `rename_group`) directly in a `.vdz`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Edit Recipes", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_recipes_edit(&self, Parameters(p): Parameters<VdzRecipesEditRequest>) -> Result<Json<VdzRecipesEditResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_subsystems(), Capability::OfflineSubsystems, b)?.vdz_recipes_edit(&p)).await
    }

    /// Creates, modifies, or deletes data logging groups and schedule (`add_group`, `set_group`, `delete_group`, `set_schedule`) directly in a `.vdz`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Edit Data Logging", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_datalogging_edit(&self, Parameters(p): Parameters<VdzDataLoggingEditRequest>) -> Result<Json<VdzDataLoggingEditResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_subsystems(), Capability::OfflineSubsystems, b)?.vdz_datalogging_edit(&p)).await
    }
}