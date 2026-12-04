# vijeo-mcp

[![Release](https://img.shields.io/github/v/release/jcostasuarez/vijeo-mcp?label=release)](https://github.com/jcostasuarez/vijeo-mcp/releases/latest)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-0078D6)](#requirements)
[![Language](https://img.shields.io/badge/Rust-100%25%20native-DEA584)](#architecture-and-building)
[![MCP](https://img.shields.io/badge/MCP-75%20default%20%7C%2073%20offline%20%7C%2020%20compact%20%7C%2090%20full-2ea44f)](#tool-catalog)

A **Model Context Protocol (MCP)** server over `stdio`, written in pure Rust (`rmcp` 3.12), to create, inspect, validate, render, edit, and build **Vijeo-Designer 6.3** projects from any AI agent.

### What It Offers

- **Offline-first in milliseconds (even without Vijeo installed)**: creates brand-new `.vdz` projects (`vdz_project_new`) and reads, validates, migrates, and edits `.vdz` / `.SwxCF` files directly in memory (variables, BOOL & numeric alarms, UDTs, indirects, base/popup/master panels, all 17 native widgets, images, offline Toolchest parts, languages/translations, native & scripted actions, drivers/equipment/scan groups/PLC Dialog Tables, security, recipes, data logging, resource libraries, data files, function keys, and peripherals) **without opening `Vijeo-Frame.exe` or touching the clipboard**; if Vijeo-Designer is not installed, it automatically starts in pure offline mode.
- **Compiler-parity offline validation & `< 1 ms` script compilation**: validates `.vdz` files in `< 1 s` with Vijeo-Designer 6.3 Feedback Zone parity (`project_validate_offline`, `project_diagnose`, `project_validate_diff`) and compiles action scripts natively via the 32-bit COM bridge `vijeo-script-x86.exe` against `ScriptEngine.dll` (no PowerShell or C#/.NET).
- **Atomic transactions (`vdz_batch`)**: chains up to 33 operation types on the same `.SwxCF` in memory, validates with `validate_after`, and writes the `.vdz` once (clean rollback on any error).
- **Visual SVG/PNG preview, Executive Overview, Diff, and Documentation**: inspects a project in 1 call (`vdz_overview`), renders panels to SVG in `< 10 ms` and to **PNG** with multimodal preview (`include_image: true` / `save_png`) detecting overlaps (`vdz_panel_render`), compares two `.vdz` files (`vdz_diff`), and exports technical documentation in Markdown (`vdz_doc_export`).
- **Offline-first default with live build & IDE handoff (`--profile offline-build`)**: by default exposes all **73 offline tools** plus **`project_build`** and **`project_show_in_vijeo`** (75 tools), hiding the 15 legacy UI-editing tools so agents stay fast and offline-first while still verifying builds in `Vijeo-Frame.exe` and opening finished projects for the user.

---

## Quick Start

### 1. Download the Release

Download **`vijeo-mcp-2.1.0.zip`** from [Releases](https://github.com/jcostasuarez/vijeo-mcp/releases/latest) and extract it to a fixed directory (for example `C:\tools\vijeo-mcp\`).

The package contains:
- `vijeo-mcp.exe` (x64 MCP server, static CRT — no VC++ redistributable required).
- `vijeo-script-x86.exe` (native x86 COM bridge for `ScriptEngine.dll`; must remain next to `vijeo-mcp.exe`).
- `README.md`.

### 2. Verify the Environment

```powershell
C:\tools\vijeo-mcp\vijeo-mcp.exe --doctor
```

Checks the Vijeo-Designer 6.3 installation, `vijeo-script-x86.exe` (cold and warm self-test), `TargetInfo`/`Toolchest` catalogs, `public.xsd`, `DataConverter.exe`, and temporary directories.

### 3. Register in Your MCP Client

**Claude Code:**

```bash
# Default mode: offline-build (75 tools: all 73 offline + project_build + project_show_in_vijeo)
claude mcp add vijeo -- C:\tools\vijeo-mcp\vijeo-mcp.exe

# Pure offline mode (73 tools, zero Vijeo-Frame UI dependency)
claude mcp add vijeo -- C:\tools\vijeo-mcp\vijeo-mcp.exe --profile offline

# Compact mode (20 essential offline tools: vdz_project_new, vdz_overview, vdz_batch, project_validate_offline, vdz_panel_render, reads...)
claude mcp add vijeo -- C:\tools\vijeo-mcp\vijeo-mcp.exe --profile compact

# Full mode (90 tools: all 73 offline + all 17 online Vijeo-Frame UI tools, for legacy UI workflows)
claude mcp add vijeo -- C:\tools\vijeo-mcp\vijeo-mcp.exe --profile full
```

**Generic MCP Client (`.mcp.json` / Cursor / Antigravity / Claude Desktop):**

```json
{
  "mcpServers": {
    "vijeo": {
      "command": "C:\\tools\\vijeo-mcp\\vijeo-mcp.exe",
      "args": []
    }
  }
}
```

> Defaults to `--profile offline-build` (**75 tools**). Pass `["--profile", "offline"]` (or `["--offline-only"]`) for pure offline mode (**73 tools**), `["--profile", "compact"]` for the **20** core offline tools, or `["--profile", "full"]` to also expose all 15 legacy Vijeo-Frame UI-editing tools (**90 tools**).

---

## Quick Examples

### CLI Diagnostics and Benchmark

```powershell
# Environment diagnostics (supports --json)
vijeo-mcp.exe --doctor

# Reproducible offline benchmark (cold vs. warm SwxCache and ScriptEngine)
vijeo-mcp.exe --bench C:\projects\MyPlant.vdz
```

Example `--doctor` output:

```text
[OK] Installation  Vijeo-Designer 6.3.0.103 (vd63, exact)
[OK] ScriptEngine  vijeo-script-x86.exe | self-test cold 35.2 ms, warm 0.29 ms
[OK] TargetInfo    59 models (56 creatable, 15 families) | cache: hit (8.3 ms)
[OK] Toolchest     139 libraries, 4481 parts | cache: hit
[OK] Helpers       public.xsd: OK | DataConverter.exe: OK
```

### Transactional Batch with `vdz_batch`

In a single call you can create variables with numeric alarms, create a panel, insert a `BarGraph`, and validate everything before writing the `.vdz`:

```json
{
  "path": "C:\\projects\\Plant.vdz",
  "save_as": "C:\\projects\\Plant_v2.vdz",
  "validate_after": true,
  "steps": [
    {
      "step": "variables",
      "operations": [
        {
          "op": "add",
          "name": "TankLevel",
          "data_type": "REAL",
          "settings": {
            "alarm": { "enabled": true, "lolo": 5.0, "lo": 15.0, "hi": 85.0, "hihi": 95.0, "deadband": 1.0, "group": "AlarmGroup1" }
          }
        }
      ]
    },
    { "step": "panel_create", "name": "Tanks" },
    {
      "step": "panel_insert",
      "panel": "Tanks",
      "items": [
        {
          "create": { "type": "bar_graph", "variable": "TankLevel", "min": 0, "max": 100 },
          "name": "BG_Level",
          "x": 40,
          "y": 40,
          "width": 60,
          "height": 220
        }
      ]
    }
  ]
}
```

---

## Command-Line Options

| Option | Description |
|---|---|
| `--profile <offline-build\|offline\|compact\|full>` | Exposed tool profile: `offline-build` (**75**, default — all 73 offline tools + `project_build` + `project_show_in_vijeo`), `offline` (**73** pure offline tools), `compact` (**20** essential offline tools), or `full` (**90** — all 73 offline + all 17 online UI tools) |
| `--offline-only` | Compatibility alias for `--profile offline` (hides all 17 online UI tools) |
| `-V`, `--version` | Prints the `vijeo-mcp` version and exits |
| `--doctor [--json]` | Environment diagnostics without starting the server (exit `0` if healthy) |
| `--bench <path.vdz> [--json]` | Offline benchmark (cold vs. warm) on a `.vdz` or `.SwxCF` |
| `--probe-models` / `--probe-only <text>` | Probes Vijeo for which models the installed license can create and caches the result in `%LOCALAPPDATA%\vijeo-mcp` |
| `--vijeo-version 6.3` | Pins the Vijeo-Designer version to use |
| `--max-instances 3` | Maximum simultaneous `Vijeo-Frame.exe` instances |
| `--start-timeout 30` | Base startup timeout (minimum 180 s when opening/creating projects due to version migration) |
| `--call-timeout 60` / `--build-timeout 600` | Timeouts for UI operations and build / XML export |
| `--dialog-grace 1500` | Grace period (ms) before failing on an unknown dialog |
| `--protect <dir>` | Additional write-protected directory (repeatable) |
| `--cache-dir <dir>` / `--log-file <path>` | Cache directory and log file (level set via `RUST_LOG`) |

---

## Requirements

- **Windows** (x64). For all 73 offline tools on `.vdz`/`.SwxCF` (`vdz_*`, `target_config*`, `target_migrate*`, `panel_*` with `path`, etc.), **Vijeo-Designer does not need to be installed**: if no installation is detected, the server automatically starts in pure offline mode.
- **Vijeo-Designer 6.3** (`6.3.0.103` verified, with `TargetInfo`, `HMI IO`, `Toolchest`, and `ScriptEngine.dll`) and an interactive desktop session only for script compilation with `ScriptEngine.dll`, installation catalogs, and online tools that launch `Vijeo-Frame.exe` (`project_build`, `project_show_in_vijeo`, and legacy `--profile full` UI tools).
- Only for `project_export_xml` (`--profile full`): registry key `HKLM\SOFTWARE\WOW6432Node\Schneider Electric\Vijeo-Designer63\Vijeo-Frame\Options\SupportsXMLImportExport = 1` (DWORD). No offline tool (`vdz_*`, `script_lint`, `variable_lookup`) requires this key or `Export Project`.

---

## Tool Catalog

> **75 tools** in default `offline-build` mode (73 offline + `project_build` + `project_show_in_vijeo`) · **73 tools** with `--profile offline` / `--offline-only` · **20 tools** with `--profile compact` · **90 tools** with `--profile full` · **3 MCP Resources** (`vijeo://guide/offline-tools`, `vijeo://guide/variables-and-scripts`, `vijeo://guide/panels-and-ui`) · **5 MCP Prompts** (`audit_project`, `create_hmi_screen`, `clone_equipment_and_variables`, `document_project`, `review_alarms`).
>
> Unified tools accept **`path`** (offline on `.vdz`, preferred) or **`project`** (open project in Vijeo-Frame under `--profile full`; on reads pass `sync_from_ui: true` only if you edited manually in the Vijeo window).

### Project Lifecycle, Executive Overview, Batching, Diff, and Documentation (8 offline tools)

| Tool | Mode | What It Does |
|---|---|---|
| `vdz_project_new` | Offline | Creates a brand-new Vijeo-Designer 6.3 `.vdz` project from scratch offline with custom `project_name`, `target_name`, hardware `model` (resolved via `TargetInfo` or explicit `family`/`model`/`width`/`height`/`display_unit_index`/`color_mode`), `ip_address`, `subnet_mask`, and `description` |
| `vdz_overview` | `path` / `project` | One-call project executive summary: target/model/resolution/ETH1-ETH2 network, variable, equipment, panel, action, and subsystem counts |
| `vdz_batch` | Offline | Atomic multi-step in-memory transaction (33 operation types covering variables, config, panels, popups, languages, widgets, offline Toolchest, actions, drivers, equipment, scan groups, PLC dialog tables, alarm groups, target lifecycle/migration, security, recipes, data logging, resources, data files, function keys, and peripherals) with `validate_after` and automatic rollback |
| `vdz_diff` | Offline | Semantic comparison between two `.vdz`/`.SwxCF` files (`path_a` vs `path_b`: targets, I/O, variables, alarms, panels, objects, actions, and scripts; `summary_only: true` for a quick summary) |
| `vdz_doc_export` | `path` / `project` | Generates complete technical documentation in Markdown (communications, variables, alarms, panels, actions, and cross-references), with optional `save_to` |
| `vdz_copy`, `vdz_rename`, `vdz_delete` | Offline | Copies (with a clean project name), renames (file and/or internal project name), or sends `.vdz` files to the Recycle Bin without opening Vijeo |

### Offline Validation, Diagnostics, and Impact Analysis (8 offline tools)

| Tool | Mode | What It Does |
|---|---|---|
| `project_validate_offline` | Offline | Validates a `.vdz` offline in `< 1 s` with Vijeo-Designer 6.3 compiler parity (Feedback Zone `BuildResult` + `ScriptEngine.dll`), without launching `Vijeo-Frame.exe` |
| `project_validate_diff` | Offline | Compares offline diagnostics between two `.vdz` files (`before_path` vs `after_path`), reporting `added`, `resolved`, `unchanged`, and `regression` |
| `project_diagnose` | Offline | Diagnoses a `.vdz` offline (including `ScriptEngine.dll`) and returns actionable fix suggestions (Levenshtein, `ExprMgr`, hardware capabilities, I/O, security) |
| `project_unused_audit` | Offline | Audits unused variables, panels, and popups offline along with a compact cross-reference map |
| `vdz_validate` | `path` / `project` | Structured pre-build static validator: broken links (`4310`), empty smart objects (`4336`), dangling `PanelID`s (`2010`), network/ETH2 (`1125`/`1126`/`1331`), variable rules (`1110`/`2003`), unused items, and scripts |
| `target_migrate_check` | Offline | Simulates migrating a target to another HMI model (`new_model`) and reports capability changes and new/resolved diagnostics |
| `variable_type_impact` | Offline | Simulates changing a variable's data type (`new_type`) and reports expressions and actions that would break |
| `variable_rename_preview` | Offline | Previews renaming a variable: identifier validity, name collisions, and all affected references |

### Variables, Alarms, and Cross-References (8 offline tools)

| Tool | Mode | What It Does |
|---|---|---|
| `vdz_variable_list` | `path` / `project` | Lists variables with filters (`folder`, `data_type`, `source`, `text`, `has_alarm`, `include_system`, `include_elements`) and pagination (`limit`/`offset`) |
| `variable_lookup` | `path` / `project` | Checks existence, data type, and address of a variable without exporting `.vxml` |
| `vdz_variable_edit` | Offline | Atomic batch CRUD: variables (`add`, `set`, in-place `retype`, `clone`, `delete`, `rename`, `move`), folders (`add_folder`, `rename_folder`, `move_folder`, `delete_folder`), UDTs (`add_data_type`, `edit_data_type`, `delete_data_type`), structures (`add_structure_variable`), indirects (`add_indirect`, `set_indirect_template`), alarm groups (`add_alarm_group`, `rename_alarm_group`), BOOL and **numeric** alarms, `retentive`, `sharing`, `input_range`, `data_scaling`, and `validate: true` |
| `vdz_variable_export_csv` | Offline | Exports variables offline from `.vdz`/`.SwxCF` to Vijeo-Designer 6.3 CSV format (round-trippable with `variables_import`), with filters (`folder`, `source`, `equipment`, `prefix`, `include_system`, `include_indirect`) and optional `save_to` |
| `variables_import` | `path` / `project` | Bulk import from CSV (`csv`, `csv_text`) or a `variables` list (offline directly into `.vdz` or online via Vijeo) |
| `variables_generate_csv` | Offline / `project` | Generates a Vijeo Export/Import format CSV while validating reserved words, types, addresses, and alarms |
| `vdz_cross_references` | `path` / `project` | Usage map per variable, unused variables (`only_unused`), and broken links (`only_broken`), with pagination |
| `vdz_alarm_group_edit` | Offline | Adds, edits (`new_name`, `description`, `history_records`, `log_records`, `alarm_behavior`, `save_to_file`, `data_location`, dynamic text, etc.), or deletes (`force: true`) alarm groups directly in `.vdz` |

### Panels, Popups, Widgets, Languages, and Rendering (19 offline tools)

| Tool | Mode | What It Does |
|---|---|---|
| `vdz_panel_list` | `path` / `project` | Lists base panels (with `BP:\Folder\Panel` folders), master panels, and popups with `PanelID`/`WindowID` and object count |
| `vdz_panel_objects` | `path` / `project` | Inspects objects on **base, popup, or master** panels directly from `.SwxCF` (including `BarGraph`, `Meter`, `Arc`, `Polyline`, `Polygon`, `Image`, `NativeList`, `TrendGraph`, and `SmartObject`), with `kind`/`text` filters and pagination |
| `vdz_panel_render` | `path` / `project` | Renders any panel to **SVG 1.1** in `< 10 ms` and to **PNG** (`save_png` or `include_image: true` as `ContentBlock::image` for multimodal visual inspection), detecting out-of-bounds or overlapping objects (`layout_issues`), with optional `save_svg` |
| `panel_create`, `panel_rename`, `panel_delete` | `path` / `project` | Creates (`base`, `popup`, or offline `master` via `kind`), renames (including unnamed/corrupt popup windows), or deletes panels/popups |
| `vdz_panel_clone` | Offline | Clones base, master, or popup panels (`group`, `panel_id`, `master_panel_id`, isolated `LangManagerData`, `empty: true` for base) |
| `vdz_panel_props_edit` | Offline | Reads or edits panel `WindowObject` properties (`back_color`, `description`, `security_group`, `publish_to_webgate`/`publish_to`, `panel_id`) |
| `vdz_panel_move` | Offline | Moves a base, master, or popup panel across folders (or to root) without changing its `PanelID` |
| `vdz_panel_folder_create`, `vdz_panel_folder_rename`, `vdz_panel_folder_delete` | Offline | Creates nested panel folders, renames/repairs folders across Base/Master/Popup groups, or deletes folders (`recursive`, `force`) |
| `vdz_panel_import` | Offline | Imports a complete base panel or popup window (objects, remapped strings/fonts, bitmaps, and destination variable OIDs) from another `.vdz`/`.SwxCF` (`from_vdz` + `from_panel`) |
| `vdz_popup_window_edit` | Offline | Edits popup window geometry (`width`, `height`, `top`, `left`) and display properties (`mode`, `always_on_top`, `window_style`, `lock_out_base_panel`, `description`) |
| `panel_edit` | `path` / `project` | Edits objects on base, master, or popup panels: `rename`, `move`, `move_to`, `resize`, `scale` (with optional `scale_fonts`), Z-order (`bring_to_front`, `send_to_back`, `move_forward`, `move_backward`), `group`/`ungroup`, `set_text`, `replace`, `delete`, `animate`/`remove_animations`, `set_actions`, `set_colors`, `set_properties` (fonts, alignment, line styles, `TouchAnimation`, in-place variable rebinding & numeric formatting), `remap_panel_ids`, `set_master_panel`, and `validate: true` |
| `panel_insert` | `path` / `project` | Inserts objects on base, master, or popup panels: `create` (all 17 native widgets including `trend_graph`, `alarm_summary`, `message_display`, `image_display`), offline `image_path` (PNG/JPG/BMP), `from_panel` copy, offline `from_vdz` cross-project copy, offline `toolchest_part` (+ `bindings`), or online `toolchest` |
| `vdz_toolchest` | Offline | Browses/searches (`op: "list"`) and inspects (`op: "inspect"`) installed Vijeo-Designer 6.3 Toolchest parts offline (widget trees, SmartObject definitions, bindable parameters, embedded bitmaps, `insertable_offline`) |
| `vdz_language_list`, `vdz_language_edit` | `path` / `project`, Offline | Lists target languages and translation tables (`include_translations` + pagination) and edits languages & batch translations (`add`, `remove`, `rename`, `set_initial`, `set_active`, `set_default_font`, `import_translations`) |

### Actions and Scripts (5 offline tools)

| Tool | Mode | What It Does |
|---|---|---|
| `vdz_action_list`, `vdz_panel_report` | `path` / `project` | Reads global actions (paginated) and panel actions directly from `ActionsManagerStream` |
| `vdz_action_edit` | Offline | Creates, updates, or deletes global and panel actions supporting both **structured native operations** (`bit_*`, `word_*`, `string_*`, `change_panel`, `open_popup`, `beep`, `login`/`logout`, `set_language`, `delay`, `alarm_summary`, `decision`, etc.) and compiled `script` operations via `vijeo-script-x86.exe` (with optional `validate: true`) |
| `vdz_scripts` | Offline | Lists (`list`), validates (`validate`), or recompiles (`recompile`) all scripts in a target (global actions, panel actions, and switches) offline; reports `supports_user_functions: false` per Vijeo 6.3 |
| `script_lint` | `path` / `project` / text | Rust linter + real compilation against `ScriptEngine.dll` (supports `Sys`, `Sound`, `LPopupWindow`, `LAlarmGroup`, `LAlarm`, `LRecipe`, `TextFile`, `LPanel`, etc.) |

### Targets, Communications, and I/O (9 offline tools)

| Tool | Mode | What It Does |
|---|---|---|
| `target_config` | `path` / `project` | Reads download settings (ETH1/ETH2), drivers, equipment (`scan_group_details`), startup/time settings, `extended` target settings (WebServer, WebGate, DataSharing, Remote Display), and `secondary` settings (DHCP/DNS, DataLocations, SRAM flush, Design'Air) |
| `target_config_set` | Offline | Edits ETH1 (`download`), ETH2 (`eth2`), `props` (incl. rename, `initial_panel_id`, welcome screen, time), **`extended`**, **`secondary`**, `drivers`, and `equipment` (incl. rename, serial/IEC/backup, scan rate), with `dry_run` and `validate: true` |
| `target_migrate` | Offline | Migrates a target's hardware model, family, screen resolution, display unit, and color mode directly in `.vdz` (e.g., `HMIG3U` → `HMIGTO2310`), reporting capability changes and diagnostic diffs |
| `vdz_target_lifecycle` | Offline | Lists (`list`), deep-clones (`clone`, with optional `new_model` or explicit hardware overrides), or deletes (`delete`) targets directly in `.vdz` |
| `vdz_driver_edit` | Offline | Adds built-in I/O drivers (`modbus_tcp`, `modbus_rtu`, `somachine`), deletes drivers (`force: true`), or imports drivers (and optionally equipment) from another `.vdz` |
| `vdz_equipment_add`, `vdz_equipment_remove` | Offline | Adds/clones equipment under an existing driver (Modbus TCP/RTU, SoMachine OMS, or any driver with a template via `clone_from`/`config_overrides`) or safely removes equipment and its scan groups |
| `vdz_scangroup_edit` | Offline | Adds, edits, renames (`new_name`), or deletes equipment scan groups across all 4 Vijeo 6.3 scan-rate modes (`fast`, `medium`, `slow`, `user_defined` `MM:SS` / `scan_rate_ms`) |
| `vdz_plc_dialog_table` | Offline | Lists, reads, or edits an equipment's PLC Dialog Table (`enabled`, addresses, `cycle_time_ms`, alarm group, time formats, functions, table sizes) |

### Subsystems, Resources, Data Files, and Peripherals (8 offline tools)

| Tool | Mode | What It Does |
|---|---|---|
| `vdz_subsystems` | `path` / `project` | Reads security (groups, users, password policy), recipes (groups, manager, ingredients, recipes), data logging (`data_logging`), alarm groups (`alarms`), and resource libraries (`resources`: `TextLibrary`, `ColorLibrary`, `ImageLibrary`, `FontLibrary`, `managed_bitmaps`) |
| `vdz_security_user_edit` | Offline | Full CRUD for security users, groups (`add_group`, `set_group`, `remove_group` with privileges), target security config (`set_config`: logout panels, inactivity timeout, mode, WebGate/DataManager/Download security), and `set_password_policy` with Vijeo 6.3-compatible password hashes |
| `vdz_recipes_edit` | Offline | Full CRUD for recipe groups, manager settings, ingredients, and recipes (`add_group`, `delete_group`, `edit_group`, `edit_manager`, `add_ingredient`, `remove_ingredient`, `edit_ingredient`, `add_recipe`, `set_recipe`, `delete_recipe`, `rename_group`) |
| `vdz_datalogging_edit` | Offline | Adds, edits, and deletes data logging groups and schedules (`add_group`, `set_group`, `delete_group`, `set_schedule`) |
| `vdz_resource_edit` | Offline | Creates, edits, or deletes `ResourceLibrary` entries (`add`/`edit`/`delete` for text, color, and image resources with `import_file`/`import_base64`/existing bitmap support) |
| `vdz_data_files` | Offline | Lists, adds, deletes, or edits properties of target DataFiles (`sound`, `text`, `video`, `browser`, `fep`), keeping `.SwxCF` and `DataFilesBackup` synchronized |
| `vdz_function_keys` | Offline | Lists or edits target hardware `FunctionKeys` (`F1`..`F26`, `System`, `Print`) and `IlluminatedSwitches` (`1..=5`) |
| `vdz_peripherals` | Offline | Reads or edits target `backlight_timezone`, `email` (SMTP & recipient groups), `printer` (serial/LPR/IPP/USB & paper), and read-only `forms` metadata |

### Status, Catalogs, and Utilities (8 offline tools)

| Tool | What It Does |
|---|---|
| `vijeo_installations`, `vijeo_status` | Detected installations, capabilities, open instances, and orphaned temporary folders |
| `catalog_list_models`, `catalog_list_families`, `catalog_list_drivers` | Installed HMI and communication driver catalogs (lazy-loaded with disk cache) |
| `toolchest_list` | Libraries and cached indexed search of installed Toolchest parts |
| `xml_validate`, `data_convert` | Validates `.vxml` against `public.xsd` (persistent worker) and converts `.rcp`/`.dat` ↔ CSV with `DataConverter.exe` |

### Vijeo-Frame Build and Display (2 online tools — included in default `--profile offline-build` and `--profile full`)

| Tool | Mode | What It Does |
|---|---|---|
| `project_build` | `path` / `project` | Runs Vijeo-Designer 6.3 `Build All` with structured Feedback Zone diagnostics (`preflight: true` validates offline in `< 100 ms` first and skips launching Vijeo-Frame if errors exist; `include_output: true` for raw log) |
| `project_show_in_vijeo` | `path` / `project` | Opens a `.vdz` in Vijeo-Designer for the user and imports it into Vijeo-Manager so MCP-created/saved projects become visible in the IDE |

<details>
<summary><strong>Legacy Online Vijeo-Frame UI Tools (15 tools — exposed only with <code>--profile full</code>)</strong></summary>

| Tool | What It Does |
|---|---|
| `project_new`, `project_open`, `project_info`, `project_save`, `project_close`, `project_rename` | Interactive session lifecycle for open projects in visible `Vijeo-Frame.exe` instances (on temporary copies; superseded for most tasks by `vdz_project_new` and offline `path` tools) |
| `target_list`, `target_add`, `target_rename`, `target_delete` | Target management in an open Vijeo-Frame project (offline equivalent: `vdz_target_lifecycle` + `target_config_set`) |
| `target_build`, `project_messages` | Single-target build and live Feedback Zone output reader for open projects |
| `project_export_xml` | Exports `<project>.vxml` and images from an open project (requires `SupportsXMLImportExport=1`) |
| `project_goto` | Opens a base, master/model, or popup panel (`group`) in the Vijeo-Frame window |
| `equipment_add` | Adds equipment/drivers (Modbus TCP/RTU, XWAY, Siemens, Rockwell…) via the interactive New Driver wizard |

</details>

---

## Performance, MCP Protocol, and Safety

- **Caching and low latency**: lazy loading with disk cache (`%LOCALAPPDATA%\vijeo-mcp`) for `TargetInfo` and `Toolchest`; in-memory `SwxCache` keyed by `(path, mtime, size)` for `.vdz`/`.SwxCF`; native `vijeo-script-x86.exe` bridge in `< 1 ms` warm and persistent XSD worker in `~10 ms`.
- **Full MCP protocol**: `notifications/progress` on long operations when the client sends `progressToken`, cooperative cancellation, structured `{code, message, hint}` errors with *"Did you mean...?"* suggestions, pagination/filters, 3 MCP Resources, and 5 MCP Prompts.
- **Protection of real projects**: never opens or saves inside `Vijeo-Manager` (except its own temporary folders `MCP_TMP_<pid>_<n>`), the installation directory, or `--protect` paths. There are no HMI download tools.
- **Atomic writes with verification**: all offline mutators (`vdz_project_new`, `vdz_batch`, `target_config_set`, `target_migrate`, `vdz_target_lifecycle`, `vdz_driver_edit`, `vdz_equipment_*`, `vdz_scangroup_edit`, `vdz_plc_dialog_table`, `vdz_variable_edit`, `variables_import`, `vdz_alarm_group_edit`, `panel_*`, `vdz_panel_*`, `vdz_popup_window_edit`, `vdz_language_edit`, `vdz_action_edit`, `vdz_scripts`, `vdz_security_user_edit`, `vdz_recipes_edit`, `vdz_datalogging_edit`, `vdz_resource_edit`, `vdz_data_files`, `vdz_function_keys`, `vdz_peripherals`) write to a unique temp file `<dest>.mcp-tmp-<pid>-<n>`, verify the full roundtrip before atomically renaming, and reject destinations currently open via `project_open`.
- **Clean shutdown**: on `stdin` EOF or `Ctrl+C`, closes all Vijeo instances without saving and terminates child workers with no orphan processes left behind.

---

## Architecture and Building

The workspace is split into 7 Rust crates:

- `crates/vijeo-core` — domain models, capabilities, errors, suggestions, and backend traits.
- `crates/vijeo-dat` — `.dat` catalog reader/writer.
- `crates/vijeo-vdz` — pure offline `.vdz`/`.SwxCF` binary engine (seed project creation, variables, panels, widgets, actions, subsystems, resources, peripherals, validation, SVG/PNG rendering, diff, and docs; zero Win32/`vijeo-ui` dependencies).
- `crates/vijeo-ui` — Win32/OLE automation, persistent STA clipboard, and process management.
- `crates/vijeo-backend-vd63` — Vijeo-Designer 6.x driver (verified for 6.3, parameterized via `Vd6xProfile`/`UiProfile` and `Vd6xFactory` for future 6.2/6.4 profiles), UI automation, caching/orchestration, and offline fallback.
- `crates/vijeo-script-x86` — native 32-bit COM bridge (`i686-pc-windows-msvc`) that loads `ScriptEngine.dll` directly from the selected installation's `Vijeo-Frame` directory (`DllGetClassObject`, with `CoCreateInstance` fallback).
- `crates/vijeo-mcp` — MCP server (`rmcp` 3.12), CLI (`--profile`, `--doctor`, `--bench`, `--version`, `check`), MCP Resources, and MCP Prompts (decoupled from concrete backends except in `main.rs::registry()`).

### Adding Support for Another Vijeo-Designer 6.x Version (6.2 / 6.4+)

The workspace is structured so adding an exact backend for Vijeo-Designer `6.2` or `6.4` requires minimal changes:

1. **Installation discovery & side-by-side scripts**: `vijeo-ui::discover_installations()` discovers all `Vijeo-Designer*\<NN.NN>` registry entries automatically, and `vijeo-script-x86` loads `<frame_dir>\ScriptEngine.dll` directly via `VIJEO_MCP_FRAME_DIR` so side-by-side installations do not collide on global COM registration.
2. **Backend & UI profile**: define a new `Vd6xProfile` / `UiProfile` (overriding only the `Main.ENU` command/dialog IDs or wizard model names that differ from `VD63_PROFILE` using struct update syntax `..VD63_PROFILE`), wrap it in `Vd6xFactory::new(&VD62_PROFILE)` (or a dedicated crate), and register it in `crates/vijeo-mcp/src/main.rs::registry()`. Until an exact profile is registered, `6.2` and `6.4+` installations match as `Support::Compatible` with unverified UI/write capabilities safely gated.
3. **Binary `.SwxCF` format deltas**: use `vijeo_vdz::format::inspect_swx_format` (decodes root `/Version` `created_version`/`saved_version` and `/Services/TagDatabase` header, also surfaced in `vdz_overview`) and compare any changed stream/widget class versions against `vijeo_vdz::format::VD63_SCHEMA`.

### Building from Source

Requires the Rust MSVC toolchain with the `x86_64-pc-windows-msvc` and `i686-pc-windows-msvc` targets:

```bash
rustup target add i686-pc-windows-msvc
cargo build --release -p vijeo-mcp
cargo build --release --target i686-pc-windows-msvc -p vijeo-script-x86
```

### Tests

```bash
# Offline suite (unit, integration, and MCP server smoke tests)
cargo test --workspace

# Live Vijeo-Designer 6.3 suite (opens visible windows on copies in %TEMP%)
cargo test --workspace --features vijeo-backend-vd63/live-vijeo,vijeo-mcp/live-vijeo -- --test-threads=1
```

### Releases

```powershell
.\scripts\release.ps1                 # tests + x64/x86 build + dist\vijeo-mcp-<version>.zip + .sha256
.\scripts\release.ps1 -Publish        # clippy + test + build + create release v<version> and upload zip/sha256
```

See the full change history in [CHANGELOG.md](CHANGELOG.md).
