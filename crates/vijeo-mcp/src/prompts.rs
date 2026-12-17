//! Reusable MCP prompts for common Vijeo-Designer workflows.

use rmcp::model::{
    GetPromptRequestParams, GetPromptResult, JsonObject, ListPromptsResult, Prompt, PromptArgument, PromptMessage, Role,
};
use rmcp::ErrorData as McpError;

fn arg(name: &str, description: &str, required: bool) -> PromptArgument {
    PromptArgument::new(name).with_description(description).with_required(required)
}

fn req_arg(args: Option<&JsonObject>, key: &str) -> Result<String, McpError> {
    let val = args
        .and_then(|m| m.get(key))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match val {
        Some(s) => Ok(s.to_owned()),
        None => Err(McpError::invalid_params(
            format!("missing required argument '{key}'"),
            None,
        )),
    }
}

fn opt_arg(args: Option<&JsonObject>, key: &str) -> Option<String> {
    args.and_then(|m| m.get(key))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub fn list_prompts() -> ListPromptsResult {
    let prompts = vec![
        Prompt::new(
            "audit_project",
            Some("Audit a .vdz project offline: static validation, cross-references, scripts, and subsystems."),
            Some(vec![
                arg("path", "Full path to the .vdz or .SwxCF file to audit.", true),
                arg("target", "Name of the HMI target to audit (optional; defaults to all).", false),
            ]),
        )
        .with_title("Audit HMI project"),
        Prompt::new(
            "create_hmi_screen",
            Some("Design, create, and visually verify an HMI screen offline using vdz_batch and vdz_panel_render."),
            Some(vec![
                arg("path", "Full path to the project .vdz file.", true),
                arg("panel_name", "Name of the new base panel (no spaces or dots).", true),
                arg("description", "Functional description and desired elements on the screen (optional).", false),
            ]),
        )
        .with_title("Create HMI screen"),
        Prompt::new(
            "clone_equipment_and_variables",
            Some("Atomically clone a PLC equipment, its variables, and associated screens with vdz_batch."),
            Some(vec![
                arg("path", "Full path to the project .vdz file.", true),
                arg("source_equipment", "Name of the source equipment to clone.", true),
                arg("new_equipment", "Name of the new destination equipment.", true),
                arg("new_ip", "IPv4 address of the new destination equipment.", true),
            ]),
        )
        .with_title("Clone equipment and variables"),
        Prompt::new(
            "document_project",
            Some("Generate Markdown technical documentation for a .vdz project, including subsystems and validation status."),
            Some(vec![
                arg("path", "Full path to the project .vdz file.", true),
                arg("output_path", "Output .md file path where the documentation should be saved (optional).", false),
            ]),
        )
        .with_title("Document HMI project"),
        Prompt::new(
            "review_alarms",
            Some("Audit BOOL and numeric alarms in a .vdz project, checking configuration and cross-references."),
            Some(vec![
                arg("path", "Full path to the project .vdz file.", true),
                arg("target", "Name of the HMI target to review (optional; defaults to all).", false),
            ]),
        )
        .with_title("Review alarms"),
    ];
    ListPromptsResult::with_all_items(prompts)
}

pub fn get_prompt(request: &GetPromptRequestParams) -> Result<GetPromptResult, McpError> {
    let args = request.arguments.as_ref();
    match request.name.as_str() {
        "audit_project" => {
            let path = req_arg(args, "path")?;
            let target = opt_arg(args, "target");
            let target_hint = target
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
        "create_hmi_screen" => {
            let path = req_arg(args, "path")?;
            let panel_name = req_arg(args, "panel_name")?;
            let description = opt_arg(args, "description");
            let desc_block = description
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
        "clone_equipment_and_variables" => {
            let path = req_arg(args, "path")?;
            let source_equipment = req_arg(args, "source_equipment")?;
            let new_equipment = req_arg(args, "new_equipment")?;
            let new_ip = req_arg(args, "new_ip")?;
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
        "document_project" => {
            let path = req_arg(args, "path")?;
            let output_path = opt_arg(args, "output_path");
            let save_hint = match output_path.as_deref() {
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
        "review_alarms" => {
            let path = req_arg(args, "path")?;
            let target = opt_arg(args, "target");
            let target_hint = target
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
        other => Err(McpError::invalid_params(format!("unknown prompt: {other}"), None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Map, Value};

    fn args_obj(v: Value) -> Option<JsonObject> {
        match v {
            Value::Object(m) => Some(m),
            _ => Some(Map::new()),
        }
    }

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
                "create_hmi_screen",
                "clone_equipment_and_variables",
                "document_project",
                "review_alarms",
            ]
        );
        for p in &res.prompts {
            assert!(p.description.as_deref().is_some_and(|d| !d.is_empty()), "missing description: {}", p.name);
            assert!(p.arguments.as_ref().is_some_and(|a| !a.is_empty()), "missing arguments: {}", p.name);
        }
    }

    #[test]
    fn get_prompt_works_for_all_five_prompts() {
        let cases = [
            (
                "audit_project",
                json!({"path": "C:\\proj\\A.vdz", "target": "HMI1"}),
                &["vdz_validate", "vdz_cross_references", "script_lint", "vdz_subsystems", "project_build", "HMI1"][..],
            ),
            (
                "create_hmi_screen",
                json!({"path": "C:\\proj\\A.vdz", "panel_name": "Pumps", "description": "Control of 2 pumps"}),
                &["vdz_panel_list", "vdz_variable_list", "vdz_batch", "panel_create", "panel_insert", "vdz_validate", "vdz_panel_render", "project_build", "Pumps", "Control of 2 pumps"][..],
            ),
            (
                "clone_equipment_and_variables",
                json!({"path": "C:\\proj\\A.vdz", "source_equipment": "PLC1", "new_equipment": "PLC2", "new_ip": "192.168.1.20"}),
                &["target_config", "vdz_variable_list", "vdz_batch", "equipment_add", "panel_clone", "remap_panel_ids", "project_build", "PLC1", "PLC2", "192.168.1.20"][..],
            ),
            (
                "document_project",
                json!({"path": "C:\\proj\\A.vdz", "output_path": "C:\\proj\\doc.md"}),
                &["vdz_doc_export", "vdz_subsystems", "vdz_validate", "C:\\proj\\doc.md"][..],
            ),
            (
                "review_alarms",
                json!({"path": "C:\\proj\\A.vdz", "target": "HMI1"}),
                &["vdz_variable_list", "has_alarm: true", "vdz_cross_references", "BOOL", "HMI1"][..],
            ),
        ];

        for (name, args, expected_tokens) in cases {
            let mut req = GetPromptRequestParams::new(name);
            req.arguments = args_obj(args);
            let res = get_prompt(&req).unwrap_or_else(|e| panic!("failed {name}: {e:?}"));
            assert_eq!(res.messages.len(), 1);
            assert_eq!(res.messages[0].role, Role::User);
            let txt = text_of(&res);
            for tok in expected_tokens {
                assert!(txt.contains(tok), "prompt {name} does not contain {tok:?}:\n{txt}");
            }
        }
    }

    #[test]
    fn get_prompt_rejects_unknown_and_missing_required() {
        let err = get_prompt(&GetPromptRequestParams::new("does_not_exist")).unwrap_err();
        assert!(err.message.contains("unknown"), "{err:?}");

        let err = get_prompt(&GetPromptRequestParams::new("audit_project")).unwrap_err();
        assert!(err.message.contains("path"), "{err:?}");

        let mut req = GetPromptRequestParams::new("clone_equipment_and_variables");
        req.arguments = args_obj(json!({"path": "C:\\a.vdz", "source_equipment": "PLC1"}));
        let err = get_prompt(&req).unwrap_err();
        assert!(err.message.contains("new_equipment"), "{err:?}");
    }
}
