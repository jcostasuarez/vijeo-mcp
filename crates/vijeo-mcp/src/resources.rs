//! MCP resources (reference guides, live server/catalog views, and URI templates).

use rmcp::model::{
    Annotations, ListResourceTemplatesResult, ListResourcesResult, ReadResourceResult, Resource,
    ResourceContents, ResourceTemplate, Role,
};
use rmcp::ErrorData as McpError;
use vijeo_core::{DriverFilter, ModelFilter, Support};

use crate::server::{BackendPool, DriversOut, FamiliesOut, InstallationOut, InstallationsOut, ModelsOut, StatusOut};

pub const URI_STATUS: &str = "vijeo://status";
pub const URI_INSTALLATIONS: &str = "vijeo://installations";
pub const URI_CATALOG_FAMILIES: &str = "vijeo://catalog/families";
pub const URI_TEMPLATE_MODELS: &str = "vijeo://catalog/models/{family}";
pub const URI_TEMPLATE_DRIVERS: &str = "vijeo://catalog/drivers/{query}";

/// Live resource URIs whose contents change when switching active Vijeo-Designer versions.
pub const LIVE_RESOURCE_URIS: &[&str] = &[URI_STATUS, URI_INSTALLATIONS, URI_CATALOG_FAMILIES];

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
        description: "Offline-first workflow, tool profiles, validation, atomic batching, I/O, subsystems, resources, peripherals, and target lifecycle without opening Vijeo-Designer.",
        content: r#"# Offline tools (.vdz)

## Tool profiles & golden offline-first workflow
`vijeo-mcp` exposes four `--profile` presets:
- **`offline-build` (default, 78 tools)**: all **76 offline tools** + `project_build` + `project_show_in_vijeo`. Keeps agents offline-first and uses Vijeo-Frame only to compile and display the finished `.vdz`.
- **`offline` / `--offline-only` (76 tools)**: pure offline `.vdz`/`.SwxCF` tools with zero Vijeo-Frame UI dependency.
- **`compact` (21 tools)**: core offline orientation, version switching, batching, validation, rendering, and project creation tools (`vijeo_select_version`, `vdz_project_new`, `vdz_overview`, `vdz_batch`, `project_validate_offline`, `project_diagnose`, `vdz_panel_render`, read tools) for token-constrained clients.
- **`full` (93 tools)**: all 76 offline tools + all 17 online Vijeo-Frame UI tools (for legacy UI sessions or XML export).

Recommended offline-first workflow:
1. **Create or orient**: `vdz_project_new` (create a brand-new `.vdz` offline for any model/resolution/IP) or `vdz_overview` (1-call executive summary of an existing `.vdz`).
2. **Edit atomically**: chain multi-step edits with `vdz_batch` (in-memory transaction with rollback) or targeted `vdz_*` / `target_config_set` / `target_migrate` tools. Offline mutators refuse to write to files currently open via `project_open` (`project_save` + `project_close` first) and support `save_as`, `overwrite`, and `dry_run`.
3. **Validate & inspect visually**: run `project_validate_offline` / `project_diagnose` (< 1 s, parity with Vijeo-Designer 6.3 + `ScriptEngine.dll`) and `vdz_panel_render(include_image: true)` to verify layout and overlaps.
4. **Live compiler check & handoff**: run `project_build(path)` (optionally `preflight: true`) to confirm 0 Vijeo-Designer 6.3 compiler errors, then `project_show_in_vijeo(path)` when the user wants the project imported into Vijeo-Manager and opened in the IDE.

## Inspection, validation, diagnostics, diff, and documentation
- `vdz_overview`: 1-call executive summary (targets, model, resolution, ETH1/ETH2 network, `initial_panel_id`, variable/folder/type counts, equipment/scan groups, screens, actions, subsystems; `path` or `project`).
- `project_validate_offline`: offline compiler-parity validator (< 1 s, Feedback Zone `BuildResult` + `ScriptEngine.dll`).
- `project_validate_diff`: compares offline diagnostics between `before_path` and `after_path` (`added`, `resolved`, `unchanged`, `regression`).
- `project_diagnose`: offline diagnostics with actionable remediation suggestions (Levenshtein, `ExprMgr`, capabilities, I/O, security).
- `project_unused_audit`: audits unused variables, panels, and popups plus a compact cross-reference map.
- `vdz_validate`: structured static validation report (`path` or `project`, `include_scripts`, `include_unused`).
- `vdz_repair`: preview repairs using `path`. Review `changes` and `review`. Set `dry_run: false` and provide a new `save_as` to write a verified copy, optionally with `backup_path`. Explicit `scaling`, `panels` and `eth2` corrections require `target`. Set `automatic: false` for explicit edits alone.
- `vdz_simulate`: read-only offline replay of 15 heartbeat scenarios for a single target. Select `heartbeat` and `permit` when ambiguous. Optional `samples` (null means bad quality), `startup_ip`, constant `inputs`, `watch` and `attempts` add a custom trace. Optional `coverage` measures modeled outcomes and generates additional cases with observed gains. Optional `compare.path` replays a candidate VDZ with the same stimuli, matching gates and checking explicit expectations. Optional `diagnose` compares single-input interventions and replays proposed extra restrictions in memory. Check preserved openings, unknowns and static writers. Optional `infer` learns equality rules and reports bounded checks with support and counterexamples. Optional `explore` enumerates prefixes of an input alphabet and checks exact-delay implications. Inspect coverage, unknowns and counterexamples. Check `scope`, `notes`, `completed` and unknown inputs before interpreting results. An open switch interlock does not prove operator access or PLC acceptance.
  - With `samples`, use `sequence.frames` for process changes and restarts, `sequence.machine` for declared states, goals and dwell limits, and `sequence.feedback` for hypothetical feedback edges. Tick 0 events describe the declared graph. Unvisited states may be reachable. `sequence.compare_order` checks two action orders at an identical period, stopping when the final tag values differ.
- `target_migrate_check`, `variable_type_impact`, `variable_rename_preview`: read-only pre-flight impact analyzers before hardware migration, type changes, or variable renames.
- `vdz_panel_list` / `vdz_panel_objects` / `vdz_panel_render`: inspect base, master, and popup screens and objects (with `kind`/`text` filters and `limit`/`offset` pagination) and render to SVG 1.1 or PNG (`save_svg`, `save_png`, `include_image: true`) with `layout_issues` overlap/bounds checks.
- `vdz_diff`: semantic diff between two `.vdz`/`.SwxCF` files (`path_a` vs `path_b`; `summary_only: true` for a fast overview).
- `vdz_doc_export`: complete Markdown technical documentation (`save_to` writes directly to disk).
- `vdz_action_list` / `vdz_panel_report` / `vdz_cross_references`: inspect global actions (paginated), panel actions, and variable cross-references (`only_unused`, `only_broken`).
- `vdz_subsystems`: reads `security` (groups, users, password policy), `recipes` (groups, manager, ingredients, recipes), `data_logging`, `alarms`, and `resources` (`TextLibrary`, `ColorLibrary`, `ImageLibrary`, `FontLibrary`, `managed_bitmaps`) with `section` filter.
- `vdz_language_list` / `vdz_toolchest` / `target_config`: inspect target languages & translations (`include_translations`), offline Toolchest libraries/parts (`list`/`inspect`), and full target/driver/equipment/scan-group/extended/secondary config.

## Multi-step transactional batch (`vdz_batch`)
Opens the `.vdz`/`.SwxCF` once in memory, sequentially executes any of the 33 step types (`variables`, `config`, `panel_create`, `panel_clone`, `panel_rename`, `panel_delete`, `panel_props_edit`, `panel_move`, `panel_folder_create`, `panel_folder_rename`, `panel_folder_delete`, `panel_import`, `panel_edit`, `panel_insert`, `actions`, `equipment_add`, `equipment_rename`, `equipment_remove`, `scan_group_edit`, `driver_edit`, `plc_dialog_table`, `alarm_group_edit`, `target_lifecycle`, `security_users`, `recipes`, `data_logging`, `popup_window_edit`, `target_migrate`, `languages`, `resource_edit`, `data_files`, `function_keys`, `peripherals`), optionally validates with `validate_after` (`fail_on_validation_errors: true` by default), and writes atomically once with clean rollback on failure.

## Offline project, target, and hardware lifecycle
- `vdz_project_new`: creates a new Vijeo-Designer 6.3 `.vdz` from scratch offline (without Vijeo-Frame), configuring `project_name`, `target_name`, hardware `model` (resolved via `TargetInfo` catalog, e.g. `HMIGTO2310`, `HMIG3U:HMIDT642`) or explicit `family`/`model`/`width`/`height`/`display_unit_index`/`color_mode`, `ip_address`, `subnet_mask`, and `description`.
- `vdz_copy` / `vdz_rename` / `vdz_delete` (moves to Recycle Bin; confirm with the user before deleting).
- `target_migrate`: migrates a target's hardware model, family, resolution, display unit, and color mode directly in `.vdz` and reports capability changes and diagnostic diffs (preview first with `target_migrate_check`).
- `vdz_target_lifecycle`: lists (`op: "list"`), deep-clones (`op: "clone"`, with optional `new_model` or explicit hardware overrides), or deletes (`op: "delete"`) targets offline.
- `target_config_set`: edits ETH1 (`download`), ETH2 (`eth2`), target properties (`props`: `description`, `download_path`, `serial_port`, `baud_rate`, `initial_panel_id`, `new_name`, welcome screen, time management), **`extended`** settings (buzzer, startup delay, code integrity, `download_method`, WebServer, WebGate, DataSharing, Remote Display, target discovery), **`secondary`** settings (ETH1/ETH2 DHCP/DNS, DataLocations, SRAM flush rate, low-space notification, Windows control, Design'Air port `vjda_port`, remote save password), `drivers`, and `equipment` (rename via `new_name`, serial/IEC/backup, scan rate). Supports `dry_run` and `validate: true`.

## Offline I/O & communications
- `vdz_driver_edit`: adds built-in drivers (`op: "add"` for `modbus_tcp`, `modbus_rtu`, `somachine`), deletes drivers (`op: "delete"`, optional `force: true`), or imports drivers (and optionally equipment) from another `.vdz` (`op: "import"` with `from_vdz`).
- `vdz_equipment_add` / `vdz_equipment_remove`: adds/clones equipment under any existing driver (Modbus TCP/RTU, SoMachine OMS, etc.; supports `clone_from`, `protocol_id`, `config_overrides`, and initial scan rate) or removes equipment safely (refusing if variables still reference its scan groups).
- `vdz_scangroup_edit`: adds (`op: "add"`), edits (`op: "edit"`), or deletes (`op: "delete"`) scan groups across all 4 Vijeo 6.3 scan modes (`fast`=50 ms, `medium`=250 ms, `slow`=1000 ms, `user_defined` with `scan_interval` `MM:SS` in `00:02..=60:00` or `scan_rate_ms`) and renames via `new_name`.
- `vdz_plc_dialog_table`: lists (`op: "list"`), reads (`op: "read"`), or edits (`op: "edit"`) an equipment's PLC Dialog Table (`enabled`, `start_address`, `read_address`, `cycle_time_ms`, alarm group, time formats, `functions`/`add_functions`/`remove_functions`, table sizes).

## Offline subsystems, resources, data files, and peripherals
- `vdz_action_edit` / `vdz_scripts`: global & panel actions with structured native operations and compiled scripts, plus target-wide script listing, validation, and recompilation (see `vijeo://guide/variables-and-scripts`).
- `vdz_alarm_group_edit`: adds, edits (`history_records`, `log_records`, `alarm_behavior`, `save_to_file`, `data_location`, dynamic text, etc.), or deletes (`force: true`) alarm groups directly in `.vdz`.
- `vdz_security_user_edit`: manages users, groups (`add`/`set`/`remove`, `add_group`/`set_group`/`remove_group` with privileges), target security config (`set_config`: logout panels, inactivity timeout, mode, `secured_object_display`, `webgate_security`, `data_manager_security`, `download_security`), and `set_password_policy`, auto-initializing security DBs when absent.
- `vdz_recipes_edit`: full CRUD for recipe groups, manager settings, ingredients, and recipes (`add_group`, `delete_group`, `edit_group`, `edit_manager`, `add_ingredient`, `remove_ingredient`, `edit_ingredient`, `add_recipe`, `set_recipe`, `delete_recipe`, `rename_group`).
- `vdz_datalogging_edit`: manages data logging groups and schedules (`add_group`, `set_group`, `delete_group`, `set_schedule`).
- `vdz_resource_edit`: creates, edits, or deletes `ResourceLibrary` entries (`add_text`/`edit_text`/`delete_text`, `add_color`/`edit_color`/`delete_color`, `add_image`/`edit_image`/`delete_image` via `empty`, `existing_bitmap_id`, `existing_bitmap_key`, `import_file`, or `import_base64`).
- `vdz_data_files`: lists, adds, deletes, or edits properties of target DataFiles (`sound`, `text`, `video`, `browser`, `fep`; auto-normalizes UTF-8 text files to UTF-16LE BOM and keeps `.SwxCF` and `DataFilesBackup` synchronized).
- `vdz_function_keys`: lists or edits hardware `FunctionKeys` (`F1`..`F26`, `System`, `Print` with `when_touch`/`while_touch`/`when_release`, interlock, security group, hold delay) and `IlluminatedSwitches` (`1..=5`).
- `vdz_peripherals`: reads or edits `backlight_timezone` (saver, timeout, color, brightness, TimeZone/DST, USB keyboard/mouse, touch), `email` (SMTP servers & recipient groups), `printer` (serial/LPR/IPP/USB driver & paper settings), and read-only `forms` metadata.
- Offline panels, popups, languages, and widgets (`panel_create`, `vdz_panel_clone`, `vdz_panel_props_edit`, `vdz_panel_move`, `vdz_panel_folder_*`, `vdz_panel_import`, `vdz_popup_window_edit`, `vdz_language_edit`, `panel_edit`, `panel_insert`): see `vijeo://guide/panels-and-ui`.
"#,
    },
    Guide {
        uri: "vijeo://guide/variables-and-scripts",
        name: "variables-and-scripts",
        title: "Variables, actions, and scripts guide",
        description: "Variable/UDT CRUD, retyping, alarm groups, CSV import/export, native actions, target scripts, and ScriptEngine linting.",
        content: r#"# Variables, actions, and scripts

## Reading, searching, and impact analysis
- `vdz_variable_list`: reads variables from a `.vdz` (`path`) or open project (`project`, `sync_from_ui` defaults to `false`).
  - Filters: `target`, `text`, `source` (`Internal`/`External`), `folder`, `data_type`, `has_alarm`, `include_elements`, `include_system`.
  - Pagination: `limit` and `offset` (returns `total`, `returned`, `truncated`).
- `variable_lookup`: checks existence, type, and address of a single variable (`path` or `project`).
- `vdz_cross_references` / `project_unused_audit`: finds variable usages, unused variables/panels/popups (`only_unused`), and broken links (`only_broken`).
- `variable_type_impact`: simulates changing a variable's data type (`new_type`) and reports expressions/actions that would break before calling `retype`.
- `variable_rename_preview`: previews name validity, collisions, and all references affected by renaming a variable.

## Offline variable, UDT, and alarm editing (`vdz_variable_edit` & `vdz_alarm_group_edit`)
Preferred over opening Vijeo or importing CSV. Operations in `vdz_variable_edit` are applied atomically in order (supports `dry_run: true` and `validate: true` to return `validation_diff`):
- `add` / `set`: types `BOOL`, `INT`, `UINT`, `DINT`, `UDINT`, `Integer`, `REAL`, `STRING` (supports optional in-place `data_type` retype). Settings: `source`, `scan_group`, `address`, `description`, `initial_value`, `logging_group`, `string_bytes`, `sharing` (`None`/`Read Only`), `retentive`, `input_range` (`{enabled, min, max}`), `data_scaling` (`{enabled, raw_min, raw_max, scaled_min, scaled_max}`), and `alarm` for both BOOL (`{enabled, message, trigger, severity, group}`) and numeric (`{enabled, message, alarm_type, deadband, lolo, lo, hi, hihi, target, minor, major, severity, group}`; `null` disables a limit).
- `retype`: changes a variable's data type in place while preserving its internal `var_id` (preview impact first with `variable_type_impact`).
- `delete` (refuses if in use unless `force: true`), `delete_alarm` (BOOL and numeric).
- `rename`, `rename_folder`, `move`, `move_folder`: automatically rewrite usages across panels, actions, scripts, alarms, and indirect templates.
- `add_folder`, `delete_folder`.
- **UDT (Data Type) CRUD**:
  - `add_data_type`: creates a structured data type (UDT) with `members`.
  - `edit_data_type`: modifies an existing UDT (`new_name`, `add_members`, `remove_members`, `rename_members`, `retype_members`).
  - `delete_data_type`: deletes a UDT (refuses if instantiated unless `force: true`).
  - `add_structure_variable`: instantiates a UDT with `settings` and `member_settings`.
- `add_indirect` / `set_indirect_template`: creates or updates indirect variables (`%s` + `param_var`).
- `clone`: clones a simple variable preserving its properties, with optional overrides for `scan_group`, `alarm_group`, `description`, and/or `alarm_message`.
- **Alarm groups**: `add_alarm_group` / `rename_alarm_group` inside `vdz_variable_edit`, or **`vdz_alarm_group_edit`** for full offline alarm-group CRUD (`add`, `edit` with `new_name`, `description`, `history_records`, `log_records`, `alarm_behavior`, `save_to_file`, `data_location`, `save_to_subfolder`, `auto_increment`, `alarm_data_sharing`, `alarm_dynamic_enabled`, `alarm_update_dynamic_text`, and `delete` with optional `force: true`).

## Bulk CSV import and export
- `variables_import`: with `path`, imports CSV (`csv` or `csv_text`) or a `variables` list directly into a `.vdz` (`replace_existing`, `save_as`, `overwrite`, `dry_run`); with `project` (`--profile full`), uses Vijeo's `Variables › Import Variables`.
- `vdz_variable_export_csv`: exports variables offline from a `.vdz`/`.SwxCF` to Vijeo-Designer 6.3 CSV format (round-trippable with `variables_import`), with filters (`folder`, `source`, `equipment`, `prefix`, `include_system`, `include_indirect`) and optional `save_to`.
- `variables_generate_csv`: generates a Vijeo Export/Import format CSV file with reserved-word validation.

## Actions and scripts (`vdz_action_edit`, `vdz_scripts`, `script_lint`)
- `vdz_action_list` / `vdz_panel_report`: inspect global actions (paginated) and panel actions directly from `ActionsManagerStream`.
- `vdz_action_edit`: creates, updates, or deletes global and panel actions (`add_global`, `update_global`, `delete_global`, `add_panel_action`, `update_panel_action`, `delete_panel_action`) offline in `.vdz` (`save_as`, `overwrite`, `dry_run`, `validate: true`). Supports both:
  - **Structured native operations** (`operations`): `bit_set`/`bit_reset`/`bit_toggle`/`bit_momentary_on`/`bit_momentary_off`, `word_set`/`add`/`subtract`/`and`/`or`/`xor`, `string_overwrite`/`add`, `change_panel`, `previous_panel`, `open_popup`, `close_popup`, `play_sound`, `stop_sound`, `beep`, `login`/`logout`, `lock_input`/`unlock_input`, `restart_runtime`/`exit_runtime`, `configuration`, `event_log`, `open_alarm_panel`, `controller_start`/`stop`, `backlight_color`, `set_language`/`set_system_language`, `delay`, `alarm_summary`, `decision`, `other`.
  - **Compiled script operations** (`script`): resolves `TagDb` OIDs and compiles bytecode via `vijeo-script-x86.exe`.
- `vdz_scripts`: target-wide script management offline across global actions, panel actions, and switches: `op: "list"`, `op: "validate"`, or `op: "recompile"` (with `dry_run`, `save_as`, `overwrite`). Reports `supports_user_functions: false` per Vijeo-Designer 6.3 (no standalone User Functions / Script Library subsystem exists in `.SwxCF`).
- `script_lint`: checks scripts in an offline `.vdz` (`path`), open project (`project`), or standalone `script` snippet using `ScriptEngine.dll` via `vijeo-script-x86.exe` plus static rules (syntax, types, variable casing, API).
- Note: `project_build` does NOT compile action script sources — always verify scripts with `project_validate_offline`, `vdz_scripts(op: "validate")`, or `script_lint`.
"#,
    },
    Guide {
        uri: "vijeo://guide/panels-and-ui",
        name: "panels-and-ui",
        title: "Screens, widgets, rendering, and build guide",
        description: "Offline panel/popup/language management, panel_edit, panel_insert (widgets, images, cross-VDZ, Toolchest), rendering, builds, and legacy UI workflow.",
        content: r#"# Screens, widgets, rendering, and builds

## Offline-first screen workflow (default `--profile offline-build`)
All screen creation, layout editing, widget insertion, Toolchest insertion, language management, and rendering run directly on `.vdz` files with `path` — no `Vijeo-Frame.exe` window or clipboard needed:
1. **Create or orient**: `vdz_project_new` (new `.vdz`) or `vdz_overview` / `vdz_panel_list` / `vdz_panel_objects` (inspect existing screens and widgets with `kind`/`text` filters and `limit`/`offset` pagination).
2. **Manage panels, popups, folders, and languages**:
   - `panel_create` (`path`): creates an empty `base` panel (optionally in `folder`), a `master` panel, or a `popup` window (with empty inner `Panel1`).
   - `vdz_panel_clone`: clones a base, master, or popup panel (`group`, `panel_id`, `master_panel_id`, `empty: true` on base). Set `panel_id_map` (e.g. `{"10031":10051}`) to redirect native popup and navigation actions on the copy. Set `skip_on_open_scripts: true` to omit OnOpen scripts. Defaults preserve destinations and scripts. Java text is unchanged.
   - `panel_rename` / `panel_delete`: renames (including unnamed/corrupt popup windows via `kind: "popup"`) or deletes panels/popups (refuses if referenced unless `force: true`).
   - `vdz_panel_props_edit`: reads or edits `WindowObject` properties (`back_color` `"RRGGBB"`, `description`, `security_group`, `publish_to_webgate` / `publish_to` `"HMIRuntime"`/`"WebGate"`/`"All"`, `panel_id`).
   - `vdz_panel_move`: moves a panel across folders (or to root) without changing its `PanelID`.
   - `vdz_panel_folder_create` / `vdz_panel_folder_rename` / `vdz_panel_folder_delete`: creates, renames/repairs, or deletes panel folders (`recursive`, `force`).
   - `vdz_panel_import`: imports an entire base panel or popup window (objects, remapped `LangManagerData` strings/fonts, embedded bitmaps, and destination variable OIDs) from another `.vdz`/`.SwxCF` (`from_vdz` + `from_panel`, optional `replace` rules).
   - `vdz_popup_window_edit`: edits popup window geometry (`width`, `height`, `top`, `left`) and display properties (`mode` `"Persistent"`/`"PanelOnly"`, `always_on_top`, `window_style` `"None"`/`"FrameOnly"`/`"FrameWithTitleBar"`, `lock_out_base_panel`, `description`).
   - `vdz_language_list` / `vdz_language_edit`: lists target languages & translations (`include_translations`) and edits languages (`add`, `remove`, `rename`, `set_initial`, `set_active`, `set_default_font`, `import_translations`).
3. **Edit objects (`panel_edit` with `path`)**:
   - Geometry, Z-order & grouping: `rename`, `move`, `move_to`, `resize`, `scale` (scales an object or the entire panel recursively, refitting groups and optionally scaling fonts via `scale_fonts: true`), `bring_to_front`, `send_to_back`, `move_forward`, `move_backward`, `group` (`objects` + optional `group_name`), `ungroup`.
   - Content, actions & styling: `set_text`, `replace` (across strings, variables, expressions, interlocks/visibility, alarm groups), `delete`, `animate`, `remove_animations`, `set_actions`, `set_colors`, `remap_panel_ids` (batch-updates `PanelID` on `Switch` and `TouchAnimation`), `set_master_panel`.
   - `set_properties`: in-place property & variable rebinding preserving layout/styles:
     - Fonts (`font`, `font_type`, `font_face`, `font_size`, `font_width`, `font_style`, `font_bold`), alignment (`text_align`/`h_align`/`v_align`), line styling (`line_width`, `line_style`), `TouchAnimation` (`touch_*`).
     - Direct variable rebinding (`variable`) and numeric/string formatting (`data_type`, `format`, `whole_digits`, `decimal_digits`, `zero_suppress`, `display_zero`, `digit_grouping`, `display_length`) on `DataDisplay` and `ValueAnimation`, plus `NativeList`, `Lamp`/`NStateLamp` (`variable`/`bit0..bit4`), `BarGraph`/`Meter`, `TrendGraph` (`channel_1..channel_8`), `Switch`, and SmartObjects.
   - Pass `return_objects: false` to save tokens, `dry_run: true` to preview, and `validate: true` for `validation_diff`.
4. **Insert objects (`panel_insert` with `path`)**:
   - `create`: 17 native widgets — `switch`, `lamp`, `numeric_display`, `string_display`, `text`, `rectangle`, `ellipse`, `line`, `bar_graph`, `meter`, `arc`, `polyline`, `polygon`, `trend_graph`, `alarm_summary`, `message_display`, `image_display`.
   - `image_path`: embeds a PNG/JPG/BMP from disk directly into `BitmapManager` and places an `Image` object.
   - `from_panel` + `object`: copies an object from another panel in the same target.
   - `from_vdz` + `from_panel` (with `object`, `objects`, or omitted to copy all top-level objects): cross-VDZ offline object copy.
   - `toolchest_part` (+ optional `bindings`): inserts installed Vijeo 6.3 Toolchest parts offline directly into `.SwxCF` (browse/inspect parts first with `vdz_toolchest` `op: "list"` / `"inspect"`).
5. **Render, validate, build, and display**:
   - `vdz_panel_render`: renders any base, master, or popup panel to SVG 1.1 (`< 10 ms`) or PNG (`save_png` or `include_image: true` as multimodal image) and reports out-of-bounds or overlapping objects in `layout_issues`.
   - `project_validate_offline` / `project_diagnose`: < 1 s offline compiler parity check.
   - `project_build(path)`: compiles the `.vdz` in Vijeo-Designer 6.3 (`preflight: true` skips launching Vijeo-Frame if offline validation finds errors; pass `include_output: true` for raw Feedback Zone text).
   - `project_show_in_vijeo(path)`: opens the `.vdz` in Vijeo-Designer for the user and imports it into Vijeo-Manager (MCP-created/saved `.vdz` files do not appear in Vijeo-Manager until opened this way).

## Legacy online Vijeo-Frame UI workflow (`--profile full` only)
Only needed for `.vxml` export (`project_export_xml`), uncommon drivers without an existing template via Vijeo's New Driver wizard (`equipment_add`), or interactive UI sessions (`project_open`, `project_new`, `project_goto`, `target_*`, `project_save`, `project_close`):
- Each open project runs in its own `Vijeo-Frame.exe` process on a temporary copy (`Vijeo-Manager\MCP_TMP_*`, cleaned up on `project_close`). The source `.vdz` only changes on `project_save`.
- When chaining online `panel_edit`/`panel_insert` calls (`project` mode, including legacy `toolchest` via `toolchest_list`), pass `defer_save: true` on intermediate steps and `return_objects: false`.
- Referenced variables must already exist before saving/building (unbound SmartObjects trigger error `4336`).
- Offline helpers `xml_validate` (validates `.vxml` against `public.xsd`) and `data_convert` (converts `.rcp`/`.dat` <-> CSV via `DataConverter.exe`) remain available in offline profiles.
"#,
    },
];

fn guide_annotations() -> Annotations {
    Annotations::default()
        .with_audience(vec![Role::Assistant])
        .with_priority(0.8)
}

fn live_annotations(audience: Vec<Role>, priority: f32) -> Annotations {
    Annotations::default()
        .with_audience(audience)
        .with_priority(priority)
}

pub fn list_resources() -> ListResourcesResult {
    let mut resources: Vec<Resource> = GUIDES
        .iter()
        .map(|g| {
            Resource::new(g.uri, g.name)
                .with_title(g.title)
                .with_description(g.description)
                .with_mime_type("text/markdown")
                .with_size(g.content.len() as u64)
                .with_annotations(guide_annotations())
        })
        .collect();

    resources.push(
        Resource::new(URI_STATUS, "status")
            .with_title("Active server status")
            .with_description("Live JSON snapshot of the active Vijeo-Designer backend, capabilities, instances, open projects, and loaded backends.")
            .with_mime_type("application/json")
            .with_annotations(live_annotations(vec![Role::Assistant, Role::User], 0.9)),
    );
    resources.push(
        Resource::new(URI_INSTALLATIONS, "installations")
            .with_title("Discovered Vijeo-Designer installations")
            .with_description("Live JSON list of discovered Vijeo-Designer installations, registered backends, and the currently selected version.")
            .with_mime_type("application/json")
            .with_annotations(live_annotations(vec![Role::Assistant, Role::User], 0.7)),
    );
    resources.push(
        Resource::new(URI_CATALOG_FAMILIES, "catalog-families")
            .with_title("HMI hardware families")
            .with_description("Live JSON list of HMI hardware families from the active Vijeo-Designer installation catalog.")
            .with_mime_type("application/json")
            .with_annotations(live_annotations(vec![Role::Assistant], 0.6)),
    );

    ListResourcesResult::with_all_items(resources)
}

pub fn list_resource_templates() -> ListResourceTemplatesResult {
    let templates = vec![
        ResourceTemplate::new(URI_TEMPLATE_MODELS, "catalog-models-by-family")
            .with_title("HMI models by hardware family")
            .with_description("Live JSON list of HMI models in the given hardware family (e.g. `vijeo://catalog/models/HMIGTO`).")
            .with_mime_type("application/json")
            .with_annotations(live_annotations(vec![Role::Assistant], 0.6)),
        ResourceTemplate::new(URI_TEMPLATE_DRIVERS, "catalog-drivers-search")
            .with_title("Communication drivers search")
            .with_description("Live JSON list of installed communication drivers matching `{query}` (e.g. `vijeo://catalog/drivers/modbus`).")
            .with_mime_type("application/json")
            .with_annotations(live_annotations(vec![Role::Assistant], 0.5)),
    ];
    ListResourceTemplatesResult::with_all_items(templates)
}

pub fn is_known_uri(uri: &str) -> bool {
    GUIDES.iter().any(|g| g.uri == uri)
        || LIVE_RESOURCE_URIS.contains(&uri)
        || uri.starts_with("vijeo://catalog/models/")
        || uri.starts_with("vijeo://catalog/drivers/")
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn json_resource(uri: &str, value: &impl serde::Serialize) -> Result<ReadResourceResult, McpError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| McpError::internal_error(format!("failed to serialize resource '{uri}': {e}"), None))?;
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(text, uri).with_mime_type("application/json"),
    ]))
}

pub fn read_resource(uri: &str) -> Result<ReadResourceResult, McpError> {
    let Some(g) = GUIDES.iter().find(|g| g.uri == uri) else {
        return Err(McpError::resource_not_found(format!("resource not found: {uri}"), None));
    };
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(g.content, g.uri).with_mime_type("text/markdown"),
    ]))
}

pub fn read_resource_for_pool(uri: &str, pool: &BackendPool) -> Result<ReadResourceResult, McpError> {
    if GUIDES.iter().any(|g| g.uri == uri) {
        return read_resource(uri);
    }
    if uri == URI_INSTALLATIONS {
        let active_backend = pool.active().map(|b| b.info());
        let selected_dir = active_backend
            .as_ref()
            .filter(|info| !info.frame_dir.as_os_str().is_empty())
            .map(|info| info.frame_dir.as_path());
        let installations = pool
            .installations()
            .iter()
            .map(|i| {
                let d = pool.registry().describe(i);
                InstallationOut {
                    backend: d.map(|(id, _)| id.to_owned()),
                    support: d.map(|(_, s)| s).unwrap_or(Support::No),
                    selected: selected_dir == Some(i.frame_dir.as_path()),
                    installation: i.clone(),
                }
            })
            .collect();
        let out = InstallationsOut {
            installations,
            backends: pool.registry().ids().into_iter().map(String::from).collect(),
            active_backend,
            error: pool.error(),
        };
        return json_resource(uri, &out);
    }
    if uri == URI_STATUS {
        let Some(b) = pool.active() else {
            let msg = pool.error().unwrap_or_else(|| "no backend available".into());
            return json_resource(uri, &serde_json::json!({ "active_backend": null, "error": msg, "loaded_backends": pool.loaded() }));
        };
        let out = StatusOut {
            backend: b.info(),
            capabilities: b.capabilities().clone(),
            status: b.status(),
            projects: b.projects().map(|p| p.list()).unwrap_or_default(),
            loaded_backends: pool.loaded(),
        };
        return json_resource(uri, &out);
    }
    if uri == URI_CATALOG_FAMILIES {
        let families = pool
            .active()
            .and_then(|b| b.catalog().map(|c| c.families()))
            .unwrap_or_default();
        return json_resource(uri, &FamiliesOut { families });
    }
    if let Some(raw_family) = uri.strip_prefix("vijeo://catalog/models/") {
        let family = percent_decode(raw_family);
        let family = family.trim();
        if family.is_empty() {
            return Err(McpError::invalid_params("missing family segment in resource URI", None));
        }
        let filter = ModelFilter { family: Some(family.to_owned()), ..Default::default() };
        let models = pool
            .active()
            .and_then(|b| b.catalog().map(|c| c.models(&filter)))
            .unwrap_or_default();
        return json_resource(uri, &ModelsOut { count: models.len(), models });
    }
    if let Some(raw_query) = uri.strip_prefix("vijeo://catalog/drivers/") {
        let query = percent_decode(raw_query);
        let query = query.trim();
        let filter = DriverFilter {
            text: (!query.is_empty() && query != "*").then(|| query.to_owned()),
            ..Default::default()
        };
        let drivers = pool
            .active()
            .and_then(|b| b.catalog().map(|c| c.drivers(&filter)))
            .unwrap_or_default();
        return json_resource(uri, &DriversOut { count: drivers.len(), drivers });
    }
    Err(McpError::resource_not_found(format!("resource not found: {uri}"), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guide_text(uri: &str) -> String {
        let res = read_resource(uri).unwrap_or_else(|e| panic!("failed to read {uri}: {e:?}"));
        assert_eq!(res.contents.len(), 1);
        match &res.contents[0] {
            ResourceContents::TextResourceContents { text, mime_type, .. } => {
                assert_eq!(mime_type.as_deref(), Some("text/markdown"));
                text.clone()
            }
            other => panic!("expected text resource for {uri}, got {other:?}"),
        }
    }

    #[test]
    fn lists_guides_and_live_resources_with_annotations_and_templates() {
        let list = list_resources();
        let uris: Vec<&str> = list.resources.iter().map(|r| r.uri.as_str()).collect();
        assert_eq!(
            uris,
            vec![
                "vijeo://guide/offline-tools",
                "vijeo://guide/variables-and-scripts",
                "vijeo://guide/panels-and-ui",
                URI_STATUS,
                URI_INSTALLATIONS,
                URI_CATALOG_FAMILIES,
            ]
        );
        for r in &list.resources {
            assert!(r.annotations.is_some(), "missing annotations on {}", r.uri);
            if r.uri.starts_with("vijeo://guide/") {
                assert!(r.size.unwrap_or(0) > 0, "empty guide: {}", r.uri);
            }
        }
        let templates = list_resource_templates();
        let tmpl_uris: Vec<&str> = templates.resource_templates.iter().map(|t| t.uri_template.as_str()).collect();
        assert_eq!(tmpl_uris, vec![URI_TEMPLATE_MODELS, URI_TEMPLATE_DRIVERS]);
        for t in &templates.resource_templates {
            assert!(t.annotations.is_some(), "missing annotations on template {}", t.uri_template);
        }
    }

    #[test]
    fn guides_cover_v21_offline_first_workflow_and_tools() {
        let offline = guide_text("vijeo://guide/offline-tools");
        for tok in [
            "offline-build",
            "vdz_project_new",
            "vdz_overview",
            "vdz_batch",
            "project_validate_offline",
            "vdz_validate",
            "vdz_repair",
            "vdz_simulate",
            "project_build",
            "project_show_in_vijeo",
            "target_migrate",
            "vdz_target_lifecycle",
            "vdz_driver_edit",
            "vdz_plc_dialog_table",
            "vdz_alarm_group_edit",
            "vdz_security_user_edit",
            "vdz_recipes_edit",
            "vdz_resource_edit",
            "vdz_data_files",
            "vdz_function_keys",
            "vdz_peripherals",
            "vdz_toolchest",
            "extended",
            "secondary",
        ] {
            assert!(offline.contains(tok), "offline-tools guide missing {tok:?}");
        }

        let vars = guide_text("vijeo://guide/variables-and-scripts");
        for tok in [
            "vdz_variable_edit",
            "retype",
            "edit_data_type",
            "delete_data_type",
            "vdz_alarm_group_edit",
            "vdz_variable_export_csv",
            "vdz_action_edit",
            "vdz_scripts",
            "supports_user_functions: false",
            "script_lint",
        ] {
            assert!(vars.contains(tok), "variables-and-scripts guide missing {tok:?}");
        }

        let panels = guide_text("vijeo://guide/panels-and-ui");
        for tok in [
            "offline-build",
            "vdz_panel_props_edit",
            "vdz_panel_move",
            "vdz_panel_folder_delete",
            "vdz_panel_import",
            "vdz_popup_window_edit",
            "vdz_language_list",
            "vdz_language_edit",
            "bring_to_front",
            "ungroup",
            "scale_fonts",
            "TouchAnimation",
            "image_path",
            "from_vdz",
            "toolchest_part",
            "message_display",
            "image_display",
            "vdz_panel_render",
            "project_build",
            "project_show_in_vijeo",
        ] {
            assert!(panels.contains(tok), "panels-and-ui guide missing {tok:?}");
        }
    }

    #[test]
    fn unknown_resource_returns_not_found() {
        let err = read_resource("vijeo://guide/does-not-exist").unwrap_err();
        assert!(err.message.contains("resource not found"), "{err:?}");
    }
}
