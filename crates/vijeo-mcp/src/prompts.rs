//! Reusable MCP prompts for common Vijeo-Designer workflows, routed via `#[prompt_router]`.

use rmcp::handler::server::router::prompt::PromptRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{GetPromptResult, PromptMessage, Role};
#[cfg(test)]
use rmcp::model::ListPromptsResult;
use rmcp::{prompt, prompt_router, ErrorData as McpError};
use schemars::JsonSchema;
use serde::Deserialize;

/// Stateless handler target for `PromptRouter`.
#[derive(Clone, Default)]
pub struct PromptHandlers;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AuditProjectArgs {
    /// Full path to the .vdz or .SwxCF file to audit.
    pub path: String,
    /// Name of the HMI target to audit (optional; defaults to all).
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateHmiScreenArgs {
    /// Full path to the project .vdz file.
    pub path: String,
    /// Name of the new base panel (no spaces or dots).
    pub panel_name: String,
    /// Functional description and desired elements on the screen (optional).
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CloneEquipmentArgs {
    /// Full path to the project .vdz file.
    pub path: String,
    /// Name of the source equipment to clone.
    pub source_equipment: String,
    /// Name of the new destination equipment.
    pub new_equipment: String,
    /// IPv4 address of the new destination equipment.
    pub new_ip: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DocumentProjectArgs {
    /// Full path to the project .vdz file.
    pub path: String,
    /// Output .md file path where the documentation should be saved (optional).
    #[serde(default)]
    pub output_path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReviewAlarmsArgs {
    /// Full path to the project .vdz file.
    pub path: String,
    /// Name of the HMI target to review (optional; defaults to all).
    #[serde(default)]
    pub target: Option<String>,
}

fn require_non_empty(key: &str, val: &str) -> Result<String, McpError> {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        Err(McpError::invalid_params(format!("missing required argument '{key}'"), None))
    } else {
        Ok(trimmed.to_owned())
    }
}

fn clean_opt(val: Option<String>) -> Option<String> {
    val.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

#[prompt_router(router = "router", vis = "pub")]
impl PromptHandlers {
    /// Audit a .vdz project offline: static validation, cross-references, scripts, and subsystems.
    #[prompt(title = "Audit HMI project")]
    async fn audit_project(
        &self,
        Parameters(args): Parameters<AuditProjectArgs>,
    ) -> Result<GetPromptResult, McpError> {
        let path = require_non_empty("path", &args.path)?;
        let target_hint = clean_opt(args.target)
            .as_deref()
            .map(|t| format!(" (filtering by `target: \"{t}\"` in each tool)"))
            .unwrap_or_default();
        let text = format!(
            "Perform a complete offline technical audit of the Vijeo-Designer project at `{path}`{target_hint}.\n\n\
             Follow these steps in order without opening Vijeo-Designer:\n\
             1. Run `project_validate_offline` and `project_diagnose` with `path: \"{path}\"` (Vijeo 6.3 offline checks, MCP editor constraints (990xx) + `ScriptEngine.dll` + actionable suggestions), or `vdz_validate` if you prefer the structured report.\n\
             2. Run `vdz_cross_references` with `only_broken: true` to list all broken references, then `project_unused_audit` (or `vdz_cross_references` with `only_unused: true`) to detect orphaned variables, panels, and popups.\n\
             3. Run `script_lint` with `path: \"{path}\"` to inspect compilation and static rules for action scripts in detail.\n\
             4. Run `vdz_subsystems` with `path: \"{path}\"` to inspect security (groups, users, and password policy), recipes, and data logging (`data_logging`).\n\
             5. If the server has online mode with Vijeo-Frame available and you need final verification in the IDE, run `project_build` (`path: \"{path}\"`, `preflight: true`).\n\
             6. Present a structured report grouped by severity (Critical / Warning / Info) with concrete remediation recommendations."
        );
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
            .with_description("Offline static audit of the Vijeo-Designer project"))
    }

    /// Design, create, and visually verify an HMI screen offline using vdz_batch and vdz_panel_render.
    #[prompt(title = "Create HMI screen")]
    async fn create_hmi_screen(
        &self,
        Parameters(args): Parameters<CreateHmiScreenArgs>,
    ) -> Result<GetPromptResult, McpError> {
        let path = require_non_empty("path", &args.path)?;
        let panel_name = require_non_empty("panel_name", &args.panel_name)?;
        let desc_block = clean_opt(args.description)
            .as_deref()
            .map(|d| format!("\nFunctional requirements specified by the user:\n> {d}\n"))
            .unwrap_or_default();
        let text = format!(
            "Create the new HMI screen `{panel_name}` in the project `{path}` using the offline workflow.{desc_block}\n\
             Follow these steps:\n\
             1. Inspect existing screens with `vdz_panel_list` (`path: \"{path}\"`) to match naming conventions, folders, numbering, and master panels.\n\
             2. Check available variables with `vdz_variable_list` (`path: \"{path}\"`, using `folder`, `text`, or `data_type` filters if the project is large) so you only bind existing variables.\n\
             3. Use `vdz_batch` with `path: \"{path}\"` (test first with `dry_run: true` if complex), combining the steps:\n\
                - `panel_create` to create the base panel `{panel_name}`.\n\
                - `panel_insert` to insert the required widgets (`text`, `numeric_display`, `string_display`, `switch`, `lamp`, `bar_graph`, `meter`, shapes, etc.) with clean coordinates and no overlaps.\n\
                - Enable `validate_after: true` to guarantee atomicity.\n\
             4. Run `vdz_validate` (`path: \"{path}\"`) to confirm no broken links or errors were introduced.\n\
             5. Run `vdz_panel_render` on `{panel_name}` (with `include_image: true`) to check `layout_issues` (out-of-bounds or overlapping objects) and visually verify the result.\n\
             6. If online mode with Vijeo-Frame is available, run a real build with `project_build` (`path: \"{path}\"`) to confirm 0 Vijeo-Designer compiler errors."
        );
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
            .with_description("Offline creation and visual verification of an HMI screen"))
    }

    /// Atomically clone a PLC equipment, its variables, and associated screens with vdz_batch.
    #[prompt(title = "Clone equipment and variables")]
    async fn clone_equipment_and_variables(
        &self,
        Parameters(args): Parameters<CloneEquipmentArgs>,
    ) -> Result<GetPromptResult, McpError> {
        let path = require_non_empty("path", &args.path)?;
        let source_equipment = require_non_empty("source_equipment", &args.source_equipment)?;
        let new_equipment = require_non_empty("new_equipment", &args.new_equipment)?;
        let new_ip = require_non_empty("new_ip", &args.new_ip)?;
        let text = format!(
            "Clone equipment `{source_equipment}` as `{new_equipment}` (IP `{new_ip}`) along with its variables and associated screens in `{path}`.\n\n\
             Follow these steps safely and atomically:\n\
             1. Run `target_config` with `path: \"{path}\"` to identify the target, driver, equipment `{source_equipment}`, its network configuration, and its `scan_group_details`.\n\
             2. Run `vdz_variable_list` with `path: \"{path}\"` filtering by `{source_equipment}`'s equipment or folder to inventory all variables and scan/alarm groups to replicate.\n\
             3. Identify associated screens with `vdz_panel_list` and `vdz_cross_references`.\n\
             4. Execute a single transactional batch with `vdz_batch` (`path: \"{path}\"`, testing first with `dry_run: true` and `validate_after: true`) chaining:\n\
                - `equipment_add`: create `{new_equipment}` under the same driver with `ip_address: \"{new_ip}\"` and its new scan group.\n\
                - `variables` (`clone` operation): clone each variable from `{source_equipment}` pointing to the new `scan_group` and adjusting `alarm_group`/`description`/`alarm_message` as applicable.\n\
                - `panel_clone`: clone the screens of `{source_equipment}` for `{new_equipment}`.\n\
                - `panel_edit` with `remap_panel_ids` (and any needed variable/text replacements): update navigation (`ChangePanel`/`PopupOpen`) to the new `PanelID` values.\n\
             5. Verify the result with `vdz_validate` and, if online mode with Vijeo-Frame is available, run a real build with `project_build` (`path: \"{path}\"`) to confirm 0 real compiler errors before summarizing the added equipment, cloned variables, and remapped panels."
        );
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
            .with_description("Atomic cloning of equipment, variables, and screens with vdz_batch"))
    }

    /// Generate Markdown technical documentation for a .vdz project, including subsystems and validation status.
    #[prompt(title = "Document HMI project")]
    async fn document_project(
        &self,
        Parameters(args): Parameters<DocumentProjectArgs>,
    ) -> Result<GetPromptResult, McpError> {
        let path = require_non_empty("path", &args.path)?;
        let save_hint = match clean_opt(args.output_path).as_deref() {
            Some(out) => format!("with `save_to: \"{out}\"` to save the Markdown to disk without dumping the full text into the response"),
            None => "inline (or propose a `save_to` path next to the `.vdz` if the project is very large)".to_owned(),
        };
        let text = format!(
            "Generate complete technical documentation for the Vijeo-Designer project at `{path}`.\n\n\
             Follow these steps:\n\
             1. Run `vdz_doc_export` with `path: \"{path}\"`, `include_scripts: true`, `include_xrefs: true`, {save_hint}.\n\
             2. Run `vdz_subsystems` with `path: \"{path}\"` to collect details on security (groups/users/policy), recipes, and data logging (`data_logging`).\n\
             3. Run `vdz_validate` with `path: \"{path}\"` (`include_scripts: true`) to attach the current project health status (errors and warnings).\n\
             4. Deliver an executive summary with key metrics (targets, drivers/equipment, variables, screens, subsystems, and validation result) and report the generated document path if saved to disk."
        );
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
            .with_description("Markdown technical documentation generation for the project"))
    }

    /// Audit BOOL and numeric alarms in a .vdz project, checking configuration and cross-references.
    #[prompt(title = "Review alarms")]
    async fn review_alarms(
        &self,
        Parameters(args): Parameters<ReviewAlarmsArgs>,
    ) -> Result<GetPromptResult, McpError> {
        let path = require_non_empty("path", &args.path)?;
        let target_hint = clean_opt(args.target)
            .as_deref()
            .map(|t| format!(" on target `{t}`"))
            .unwrap_or_default();
        let text = format!(
            "Audit all alarms (BOOL and numeric/analog) in project `{path}`{target_hint}.\n\n\
             Follow these steps:\n\
             1. Run `vdz_variable_list` with `path: \"{path}\"` and `has_alarm: true` (paginating with `limit`/`offset` if `truncated: true`) to retrieve all variables with alarms configured.\n\
             2. Classify the alarms into:\n\
                - **BOOL alarms**: check message, trigger (`ActiveHigh`/`ActiveLow`), severity, and alarm group.\n\
                - **Numeric/analog alarms**: check `alarm_type`, deadband (`AlarmDeadband`), limits (`AlarmLoLo`, `AlarmLo`, `AlarmHi`, `AlarmHiHi` or `target`/`minor`/`major`), range consistency (`LoLo < Lo < Hi < HiHi`), severity, and group.\n\
             3. Run `vdz_cross_references` with `path: \"{path}\"` to check which alarm variables are used in screens, actions, or scripts, and detect alarms with missing messages, missing groups, or broken links.\n\
             4. Present a summary table of findings and anomalies (empty messages, inverted limits, missing deadbands, inconsistent groups, or unreferenced variables) and suggest fixes applicable via `vdz_variable_edit`."
        );
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
            .with_description("Audit of BOOL and numeric alarms in the project"))
    }
}

pub fn prompt_router() -> PromptRouter<PromptHandlers> {
    PromptHandlers::router()
}

#[cfg(test)]
pub fn list_prompts() -> ListPromptsResult {
    ListPromptsResult::with_all_items(prompt_router().list_all())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(res: &GetPromptResult) -> &str {
        res.messages[0]
            .content
            .as_text()
            .expect("text message")
            .text
            .as_str()
    }

    #[test]
    fn list_prompts_returns_all_five() {
        let res = list_prompts();
        let names: Vec<&str> = res.prompts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "audit_project",
                "clone_equipment_and_variables",
                "create_hmi_screen",
                "document_project",
                "review_alarms",
            ]
        );
        for p in &res.prompts {
            assert!(p.title.as_deref().is_some_and(|t| !t.is_empty()), "missing title: {}", p.name);
            assert!(p.description.as_deref().is_some_and(|d| !d.is_empty()), "missing description: {}", p.name);
            assert!(p.arguments.as_ref().is_some_and(|a| !a.is_empty()), "missing arguments: {}", p.name);
        }
    }

    #[tokio::test]
    async fn prompt_handlers_work_and_validate_required_args() {
        let h = PromptHandlers;

        let r1 = h
            .audit_project(Parameters(AuditProjectArgs {
                path: "C:\\proj\\A.vdz".into(),
                target: Some("HMI1".into()),
            }))
            .await
            .unwrap();
        let t1 = text_of(&r1);
        for tok in ["vdz_validate", "vdz_cross_references", "script_lint", "vdz_subsystems", "project_build", "HMI1"] {
            assert!(t1.contains(tok), "audit_project missing {tok:?}");
        }

        let r2 = h
            .create_hmi_screen(Parameters(CreateHmiScreenArgs {
                path: "C:\\proj\\A.vdz".into(),
                panel_name: "Pumps".into(),
                description: Some("Control of 2 pumps".into()),
            }))
            .await
            .unwrap();
        let t2 = text_of(&r2);
        for tok in ["vdz_panel_list", "vdz_variable_list", "vdz_batch", "panel_create", "panel_insert", "vdz_panel_render", "Pumps", "Control of 2 pumps"] {
            assert!(t2.contains(tok), "create_hmi_screen missing {tok:?}");
        }

        let r3 = h
            .clone_equipment_and_variables(Parameters(CloneEquipmentArgs {
                path: "C:\\proj\\A.vdz".into(),
                source_equipment: "PLC1".into(),
                new_equipment: "PLC2".into(),
                new_ip: "192.168.1.20".into(),
            }))
            .await
            .unwrap();
        let t3 = text_of(&r3);
        for tok in ["target_config", "vdz_variable_list", "vdz_batch", "equipment_add", "panel_clone", "remap_panel_ids", "PLC1", "PLC2", "192.168.1.20"] {
            assert!(t3.contains(tok), "clone_equipment_and_variables missing {tok:?}");
        }

        let r4 = h
            .document_project(Parameters(DocumentProjectArgs {
                path: "C:\\proj\\A.vdz".into(),
                output_path: Some("C:\\proj\\doc.md".into()),
            }))
            .await
            .unwrap();
        let t4 = text_of(&r4);
        for tok in ["vdz_doc_export", "vdz_subsystems", "vdz_validate", "C:\\proj\\doc.md"] {
            assert!(t4.contains(tok), "document_project missing {tok:?}");
        }

        let r5 = h
            .review_alarms(Parameters(ReviewAlarmsArgs {
                path: "C:\\proj\\A.vdz".into(),
                target: Some("HMI1".into()),
            }))
            .await
            .unwrap();
        let t5 = text_of(&r5);
        for tok in ["vdz_variable_list", "has_alarm: true", "vdz_cross_references", "BOOL", "HMI1"] {
            assert!(t5.contains(tok), "review_alarms missing {tok:?}");
        }

        // Blank required argument is rejected cleanly.
        let err = h
            .audit_project(Parameters(AuditProjectArgs { path: "   ".into(), target: None }))
            .await
            .unwrap_err();
        assert!(err.message.contains("path"), "{err:?}");
    }
}
