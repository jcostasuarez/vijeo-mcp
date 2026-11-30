//! MCP resources (reference guides) to keep `INSTRUCTIONS` and docstrings compact.

use rmcp::model::{ListResourcesResult, ReadResourceResult, Resource, ResourceContents};
use rmcp::ErrorData as McpError;

struct Guide {
    uri: &'static str,
    name: &'static str,
    title: &'static str,
    description: &'static str,
    content: &'static str,
}

const GUIDES: &[Guide] = &[
    Guide {
        uri: "vijeo://guide/offline-tools",
        name: "offline-tools",
        title: "Offline tools guide (.vdz)",
        description: "Editing, inspection, validation, and lifecycle management of panels and configuration without opening Vijeo-Designer.",
        content: r#"# Offline tools (.vdz)

The `vdz_*` and `target_config*` tools operate directly on `.vdz` files in milliseconds without opening Vijeo-Designer (use `--profile compact` to expose only the 17 core tools and reduce schema token usage).
They refuse to write to files currently open in the MCP (`project_save` + `project_close` first). After finishing any offline edit on a `.vdz`, **always** run `vdz_validate` followed by a real build with `project_build` (`path`) when Vijeo-Frame is available to confirm 0 real compiler errors.

## Inspection, rendering, diff, and documentation
- `vdz_overview`: executive summary of the project in 1 call (target, model, resolution, ETH1/ETH2 network, `initial_panel_id`, variable/folder/type counts, equipment/scan groups, panel summary, actions, and subsystems; `path` or `project`).
- `vdz_panel_list`: base panels (with folders and `panel_ref` `BP:\...`), master panels, and popup windows (`path` or `project` + `sync_from_ui`).
- `vdz_panel_objects`: reads objects (position, text, variables, smart objects, and rich widgets such as `BarGraph`, `Meter`, `Arc`, `Polyline`, `Polygon`, `Image`, `NativeList`, `TrendGraph`) from base, master, or popup panels directly from `.SwxCF` (`path` or `project` + `sync_from_ui`, without clipboard); supports `kind`, `text` filters and `limit`/`offset` pagination.
- `vdz_panel_render`: renders a panel (base, popup, or master) to SVG 1.1 in `< 10 ms`, detecting out-of-bounds or overlapping objects (`layout_issues`). With `save_svg` saves the SVG, with `save_png` saves a rasterized PNG, and with `include_image: true` returns a PNG preview in `ContentBlock::image` (omits SVG from JSON unless `include_svg: true`).
- `vdz_diff`: semantic comparison between two `.vdz`/`.SwxCF` files (`path_a` vs `path_b`): targets, network/driver/equipment config, variables, screens, graphical objects, actions, and scripts; use `summary_only: true` for a fast high-level diff without objects or scripts.
- `vdz_doc_export`: exports complete technical documentation in Markdown (`path` or `project`), with a `save_to` option to write to disk without dumping the text into tokens.
- `vdz_action_list` / `vdz_panel_report`: global actions and panel actions directly from `.SwxCF` (`path` or `project` + `sync_from_ui`); `vdz_action_list` supports `limit`/`offset` pagination.
- `vdz_subsystems`: reads security (groups, users, password policy), recipes (groups, ingredients, recipes), and data logging (`data_logging`) with `section` filter.
- `vdz_cross_references`: where each variable is used, unused variables (`only_unused`), and broken links (`only_broken`), with `limit`/`offset` pagination.
- `vdz_validate`: pre-build static validation (broken links, actions, variables, scripts with `include_scripts`, unused with `include_unused`).
- `target_config`: drivers, equipment (with `scan_group_details`: name, storage, `scan_mode`, `scan_interval`, `scan_rate_display`, `scan_rate_ms`, `data_sharing`), IP/mask/gateway, and download properties.

## Multi-step transactional batch (`vdz_batch`)
- `vdz_batch`: opens the `.vdz`/`.SwxCF` once in memory, sequentially executes `variables`, `config`, `panel_create`, `panel_clone`, `panel_rename`, `panel_delete`, `panel_folder_create`, `panel_folder_rename`, `panel_edit`, `panel_insert`, `actions`, `equipment_add`, `equipment_rename`, `equipment_remove`, `scan_group_edit`, `security_users`, `recipes`, and `data_logging` steps, optionally validates with `validate_after` (`fail_on_validation_errors: true` by default), and writes the `.vdz` atomically once (clean rollback if any step or validation fails).

## Offline actions, security, recipes, and data logging
- `vdz_action_edit`: creates, updates, or deletes global and panel actions (`add_global`, `update_global`, `delete_global`, `add_panel_action`, `update_panel_action`, `delete_panel_action`), resolving OIDs from `TagDb` and compiling scripts via `vijeo-script-x86.exe` (`save_as`, `overwrite`, `dry_run`).
- `vdz_security_user_edit`: creates, modifies, or deletes security users and groups (`add`, `set`, `remove`, `add_group`, `remove_group`), automatically initializing security in projects with a short `/Document` (`has_user_db == 0`) or without `SecurityManagerStream` and generating Vijeo 6.3-compatible password hashes (`save_as`, `overwrite`, `dry_run`).
- `vdz_recipes_edit`: creates, modifies, or deletes recipes, renames groups, and creates new recipe groups with `ingredients` even from scratch (`add_group`, `add_recipe`, `set_recipe`, `delete_recipe`, `rename_group`) directly in `.vdz`.
- `vdz_datalogging_edit`: creates, modifies, or deletes data logging groups and changes the schedule (`add_group`, `set_group`, `delete_group`, `set_schedule`) directly in `.vdz`.

## Offline I/O (equipment and scan groups)
- `vdz_equipment_add`: adds/clones a Modbus TCP equipment (`Schneider_Modbus_PDL_TCP`) under an existing driver with its initial scan group (`scan_mode`/`scan_interval`/`scan_rate_ms`, `save_as`, `overwrite`, `dry_run`). Pass `clone_from` to choose the template equipment (required when existing equipment under the driver have differing Modbus `ProtocolConfig` profiles; also supported on `vdz_batch` `equipment_add` steps).
- `vdz_equipment_remove`: removes an equipment and its scan groups from `ProtocolList`, `NameServer`, and `TagDatabase` (refusing if variables still reference its scan groups; `save_as`, `overwrite`, `dry_run`).
- `vdz_scangroup_edit`: configures equipment/scan-group scan rate across all 4 Vijeo 6.3 modes (`scan_mode`: `"fast"`=50 ms, `"medium"`=250 ms, `"slow"`=1000 ms, `"user_defined"` with `scan_interval` `MM:SS` in `00:02..=60:00`, default `00:05`, or validated `scan_rate_ms`) and/or renames a scan group in `DeviceProperties`, `DeviceList`, `NameServer`, and `TagDatabase`. Target directly by `equipment` (omitting `scan_group` when the equipment has a single scan group) or by `scan_group` (`save_as`, `overwrite`, `dry_run`).

## Offline file and panel lifecycle
- `vdz_copy` / `vdz_rename` / `vdz_delete` (moves to Recycle Bin; confirm with the user first).
- `panel_create` (`path` or `project`): creates an empty base panel (`kind: "base"`, optionally in `folder`) or a new popup window (`kind: "popup"`, with empty inner `Panel1`).
- `vdz_panel_clone`: clones an existing panel (with `empty: true` clears it); supports `group` (`"Base Panels"`, `"Popup Windows"`, `"Master Panels"`), explicit `panel_id` (`PanelID`/`WindowID`), and `master_panel_id` to link base panels to a master panel.
- `panel_rename` (`path` or `project`): renames a base/master/inner popup panel or a popup window (including multi-panel, 0-panel, and unnamed/corrupt windows via `kind: "popup"` and name, `W<id>`, `UniqueNameK`, or `""`) while preserving its ID.
- `panel_delete` (`path` or `project`): deletes a panel or popup (refuses if references exist unless `force: true`).
- `vdz_panel_folder_create`: creates a base panel folder.
- `vdz_panel_folder_rename`: renames (or repairs a corrupt/empty name on) a base, master, or popup panel folder by decoded name or storage name (`Folder0`).
- `panel_edit` / `panel_insert` (`path` or `project`): edits (including `set_properties` to directly rebind `variable` in-place on `NativeList` [MessageDisplay/TextDisplay], `DataDisplay`, `Lamp`/`NStateLamp` [`variable`/`bit0..bit4`], `BarGraph`, `Meter`, `TrendGraph` [`channel_1..channel_8`], `ValueAnimation`, and SmartObjects while preserving layout, styles, and resource lists, as well as changing numeric display formatting [`data_type`, `format`, `whole_digits`, `decimal_digits`, `zero_suppress`, `display_zero`, `digit_grouping`, `display_length`] on `DataDisplay` and `ValueAnimation`; `remap_panel_ids` to batch-update `PanelID` in `Switch` `ChangePanel`/`PopupOpen`/`PopupOpenCentered`/`PopupClose` actions; and `set_master_panel` to link/unlink a base panel to a master panel offline) or inserts objects (`create`: `switch`, `lamp`, `numeric_display`, `string_display`, `text`, `rectangle`, `ellipse`, `line`, `bar_graph`, `meter`, `arc`, `polyline`, `polygon`, `trend_graph`, `alarm_summary`; or `from_panel`) in base, master, or popup panels directly in the `.vdz` with `path` (with `dry_run` and `return_objects: false`; `toolchest` parts require `project`).

## Extended configuration (`target_config_set`)
Modifies without opening Vijeo:
- `download`: ETH1 IP, subnet mask, and gateway (on `dual_ethernet` models, gateway is validated against ETH2).
- `eth2`: second Ethernet IP, subnet mask, and gateway (HMIG2U/G3U/G3X).
- `props`: `description`, `download_path`, `serial_port`, `baud_rate`, `initial_panel_id` (`InitialPanelID`), `new_name` (rename target).
- `drivers`: key/value settings in `DriverConfig` (`null` deletes the key).
- `equipment`: rename (`new_name`, updating `ProtocolList`, `NameServer`, and `TagDatabase` scan group labels), IP, port, `unit_id`, `transport`, `secondary_ip`, `frame_length`, `uses_iec_syntax`, `word_order`, `byte_order`, `iec_address_mode`, `slave_address`, plus equipment scan rate (`scan_mode`, `scan_interval` `MM:SS`, or `scan_rate_ms`).
Use `dry_run: true` to preview changes before writing.
"#,
    },
    Guide {
        uri: "vijeo://guide/variables-and-scripts",
        name: "variables-and-scripts",
        title: "Variables and scripts guide",
        description: "Editing variables, data types (UDT), structures, indirect variables, alarms, CSV import, and script linting.",
        content: r#"# Variables and scripts

## Reading and searching
- `vdz_variable_list`: reads variables from a `.vdz` (`path`) or open project (`project`, `sync_from_ui` defaults to `false`).
  - Filters: `target`, `text`, `source` (`Internal`/`External`), `folder`, `data_type`, `has_alarm`, `include_elements`, `include_system`.
  - Pagination: `limit` and `offset` (returns `total`, `returned`, `truncated`).
- `variable_lookup`: checks existence and data type of a variable in an open project (`project`) or directly in a `.vdz` (`path`).

## Offline editing (`vdz_variable_edit`)
Preferred over opening Vijeo and importing CSV. Operations (`op`) are applied in order (atomic; use `dry_run: true` to verify):
- `add` / `set`: types `BOOL`, `INT`, `UINT`, `DINT`, `UDINT`, `Integer`, `REAL`, `STRING`. Settings: `source`, `scan_group`, `address`, `description`, `initial_value`, `logging_group`, `string_bytes`, `sharing` (`None`/`Read Only`), `retentive`, `input_range` (`{enabled, min, max}`), `data_scaling` (`{enabled, raw_min, raw_max, scaled_min, scaled_max}`), and `alarm` for both BOOL (`{enabled, message, trigger, severity, group}`) and numeric (`{enabled, message, alarm_type, deadband, lolo, lo, hi, hihi, target, minor, major, severity, group}`; `null` on a limit disables it).
- `delete` (refuses if in use unless `force: true`), `delete_alarm` (BOOL and numeric).
- `rename`, `rename_folder`, `move`, `move_folder`: automatically update usages in panels, actions, scripts, alarms, and indirect variable templates.
- `add_folder`, `delete_folder`.
- `add_data_type`: creates a structured data type (UDT) with `members`.
- `add_structure_variable`: instantiates a UDT with `settings` and `member_settings`.
- `add_indirect` / `set_indirect_template`: creates or updates indirect variables (`%s` + `param_var`).
- `clone`: clones a simple variable preserving its properties, with optional overrides for `scan_group`, `alarm_group`, `description`, and/or `alarm_message`.
- `add_alarm_group` / `rename_alarm_group`: creates an alarm group offline (assignable in the same batch) or renames an existing one.

## Bulk import
- `variables_import`: with `path`, imports CSV (`csv` or `csv_text`) or a `variables` list directly into a `.vdz` without opening Vijeo (supports `replace_existing`, `save_as`, `overwrite`, and `dry_run`); with `project`, uses `Variables › Import Variables` in Vijeo.
- `variables_generate_csv`: generates a CSV file in Vijeo's Export/Import Variables format.

## Scripts (`script_lint`)
- Accepts `path` (offline `.vdz`) or `project` (open project), optionally with `script` to check a standalone snippet.
- Compiles with `ScriptEngine.dll` via the native 32-bit Rust helper `vijeo-script-x86.exe` (no PowerShell/C#/.NET) and applies static rules (syntax, types, variable casing, API).
- `project_build` does NOT compile action script sources: always use `script_lint` or `vdz_validate`.
"#,
    },
    Guide {
        uri: "vijeo://guide/panels-and-ui",
        name: "panels-and-ui",
        title: "Screen editing and UI workflow guide",
        description: "Open projects in Vijeo-Frame, panel clipboard, new objects, animations, Toolchest, and builds.",
        content: r#"# Screen editing and UI workflow

## Open project lifecycle
1. `project_open` (existing `.vdz`) or `project_new` (with a first target from `catalog_list_models` with `creatable: true`) → returns `project` (id).
2. Each open project runs in its own `Vijeo-Frame.exe` process on a temporary copy (`Vijeo-Manager\MCP_TMP_*`, removed on close).
3. The `.vdz` only changes on `project_save`. When done, close with `project_close`.
4. `.vdz` files created/saved by the MCP do not appear in the Vijeo-Manager list until opened with `project_show_in_vijeo`.

## Visual panel editing (offline with `path` or online with `project`)
- `vdz_panel_objects`: reads objects from a base, master, or popup panel (`path` or `project`, directly from `.SwxCF` without clipboard).
- `panel_edit`: `rename`, `move`, `move_to`, `resize`, `set_text`, `replace`, `delete`, `animate`, `remove_animations`, `set_actions`, `set_colors`, `set_properties`, `remap_panel_ids`, `set_master_panel` (accepts offline `path` or online `project`).
- `panel_insert`: inserts new objects (`create`: `switch`, `lamp`, `numeric_display`, `string_display`, `text`, `rectangle`, `ellipse`, `line`, `bar_graph`, `meter`, `arc`, `polyline`, `polygon`, `trend_graph`, `alarm_summary`), copies from another panel (`from_panel` + `object`), or, with `project`, parts from `toolchest_list` (`toolchest` + `properties` on smart objects).
- Efficiency for chained edits: use `defer_save: true` on intermediate steps (to avoid save pauses) and `return_objects: false` when you don't need the full object list in the response.
- Referenced variables must already exist in the target. After editing: `project_build` (a smart object without variables produces error 4336) and `project_save`.

## Building and exporting
- `project_build` / `target_build`: accept `project` or `path`. After finishing offline edits on a `.vdz`, **always** run `vdz_validate` and then `project_build` with `path` (if Vijeo-Frame is available) to confirm 0 real compiler errors. By default they omit the raw `output` log when `messages` parsed cleanly (pass `include_output: true` to see it in full).
- `project_export_xml` / `xml_validate` / `data_convert`: `.vxml` export, validation against `public.xsd`, and `.rcp`/`.dat` conversion.
"#,
    },
];

pub fn list_resources() -> ListResourcesResult {
    let resources = GUIDES
        .iter()
        .map(|g| {
            Resource::new(g.uri, g.name)
                .with_title(g.title)
                .with_description(g.description)
                .with_mime_type("text/markdown")
                .with_size(g.content.len() as u64)
        })
        .collect();
    ListResourcesResult::with_all_items(resources)
}

pub fn read_resource(uri: &str) -> Result<ReadResourceResult, McpError> {
    let Some(g) = GUIDES.iter().find(|g| g.uri == uri) else {
        return Err(McpError::resource_not_found(format!("resource not found: {uri}"), None));
    };
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(g.content, g.uri).with_mime_type("text/markdown"),
    ]))
}
