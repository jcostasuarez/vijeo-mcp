# vijeo-mcp

[![Release](https://img.shields.io/github/v/release/jcostasuarez/vijeo-mcp?label=release)](https://github.com/jcostasuarez/vijeo-mcp/releases/latest)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-0078D6)](#requirements)
[![Language](https://img.shields.io/badge/Rust-100%25%20native-DEA584)](#architecture-and-building)
[![MCP](https://img.shields.io/badge/MCP-78%20default%20%7C%2076%20offline%20%7C%2021%20compact%20%7C%2093%20full-2ea44f)](#tool-catalog)

A **Model Context Protocol (MCP)** server over `stdio`, written in pure Rust (`rmcp` 3.16), to create, inspect, validate, render, edit, and build **Vijeo-Designer 6.2 SP9 / 6.3** projects from any AI agent.

### What It Offers

- **Offline-first in milliseconds (even without Vijeo installed)**: creates brand-new `.vdz` projects (`vdz_project_new`) and reads, validates, migrates, and edits `.vdz` / `.SwxCF` files directly in memory (variables, BOOL & numeric alarms, UDTs, indirects, base/popup/master panels, all 25 native widgets, images, offline Toolchest parts, languages/translations, native & scripted actions, drivers/equipment/scan groups/PLC Dialog Tables, security, recipes, data logging, resource libraries, data files, function keys, and peripherals) **without opening `Vijeo-Frame.exe` or touching the clipboard**; if Vijeo-Designer is not installed, it automatically starts in pure offline mode.
- **Offline validation and script compilation** checks Vijeo-Designer 6.3 project structures, selected editor constraints and compiler diagnostics (`project_validate_offline`, `project_diagnose`, `project_validate_diff`). The 32-bit COM bridge `vijeo-script-x86.exe` compiles action scripts with `ScriptEngine.dll`.
- **Atomic transactions (`vdz_batch`)**: chains up to 33 operation types on the same `.SwxCF` in memory, validates with `validate_after`, and writes the `.vdz` once (clean rollback on any error).
- **Visual SVG/PNG preview, Executive Overview, Diff, and Documentation**: inspects a project in 1 call (`vdz_overview`), renders panels to SVG in `< 10 ms` and to **PNG** with multimodal preview (`include_image: true` / `save_png`) detecting overlaps (`vdz_panel_render`), compares two `.vdz` files (`vdz_diff`), and exports technical documentation in Markdown (`vdz_doc_export`).
- **Offline-first default with live build & IDE handoff (`--profile offline-build`)**: by default exposes all **76 offline tools** plus **`project_build`** and **`project_show_in_vijeo`** (78 tools), hiding the 15 legacy UI-editing tools so agents stay fast and offline-first while still verifying builds in `Vijeo-Frame.exe` and opening finished projects for the user.
- **Multi-version runtime switching & granular capabilities**: manages multiple installed/offline Vijeo backends (`6.2 SP9`, `6.3`, pure offline) in one process via `vijeo_select_version`, dynamically rebuilding the exposed tool list per backend capability and emitting MCP `notifications/tools/list_changed`.

---

## Quick Start

### 1. Download or Build

**Option A — Precompiled Windows binaries (recommended):**

Download `vijeo-mcp-1.3.0.zip` (and optional `vijeo-mcp-1.3.0.zip.sha256`) from [GitHub Releases](https://github.com/jcostasuarez/vijeo-mcp/releases/latest) and extract the `vijeo-mcp` folder (for example, to `C:\tools\vijeo-mcp`). Keep `vijeo-mcp.exe` and `vijeo-script-x86.exe` in the same directory.

**Option B — Build from source:**

Extract the [source archive](https://github.com/jcostasuarez/vijeo-mcp/archive/refs/tags/v1.3.0.zip) or clone the repository. Install Rust with the MSVC toolchain and Visual Studio Build Tools with the C++ desktop workload and Windows SDK, then run these commands in PowerShell from the repository root:

```powershell
rustup target add i686-pc-windows-msvc
.\scripts\release.ps1 -SkipTests
```

Use the two executables together in the generated `dist\vijeo-mcp` folder. The examples below assume the binaries are in `C:\tools\vijeo-mcp`; substitute your actual directory if different.

### 2. Verify the Environment

```powershell
C:\tools\vijeo-mcp\vijeo-mcp.exe --doctor
```

Checks the Vijeo-Designer 6.3 installation, `vijeo-script-x86.exe` (cold and warm self-test), `TargetInfo`/`Toolchest` catalogs, `public.xsd`, `DataConverter.exe`, and temporary directories.

### 3. Register in Your MCP Client

**Claude Code:**

```bash
# Default mode: offline-build (78 tools: all 76 offline + project_build + project_show_in_vijeo)
claude mcp add vijeo -- C:\tools\vijeo-mcp\vijeo-mcp.exe

# Pure offline mode (76 tools, zero Vijeo-Frame UI dependency)
claude mcp add vijeo -- C:\tools\vijeo-mcp\vijeo-mcp.exe --profile offline

# Compact mode (21 essential offline tools: vijeo_select_version, vdz_project_new, vdz_overview, vdz_batch, project_validate_offline, vdz_panel_render, reads...)
claude mcp add vijeo -- C:\tools\vijeo-mcp\vijeo-mcp.exe --profile compact

# Full mode (93 tools: all 76 offline + all 17 online Vijeo-Frame UI tools, for legacy UI workflows)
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

> Defaults to `--profile offline-build` (**78 tools**). Pass `["--profile", "offline"]` (or `["--offline-only"]`) for pure offline mode (**76 tools**), `["--profile", "compact"]` for the **21** core offline tools, or `["--profile", "full"]` to also expose all 15 legacy Vijeo-Frame UI-editing tools (**93 tools**).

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

### First Project from Scratch (Offline Demo)

On Windows, download the release or build from source as shown in Quick Start, and register the server in your MCP client. The server includes a minimal seed template and three MCP guides. You do not need third-party projects, the `docs/` folder, or another PC's configuration.

Create an empty working folder outside `Vijeo-Manager`. Replace `C:\projects` with its absolute path in both examples. The JSON blocks are MCP tool arguments. You can also paste this prompt into your MCP-enabled assistant and attach the `vdz_batch` block below:

> Work offline in C:\projects without overwriting files. Create Plant.vdz with vdz_project_new and verify the model and initial screen with vdz_overview. Apply the vdz_batch example into Plant_v2.vdz. Validate that copy with project_validate_offline, show me the errors and warnings, and render Tanks with vdz_panel_render and include_image=true. Do not open the IDE or transfer anything to the HMI.

For the first step, call `vdz_project_new` with these arguments:

```json
{ "dest": "C:\\projects\\Plant.vdz" }
```

The demo uses an `HMIGTO5310` at 640 × 480. The copy should contain two screens: `Panel1` remains the initial screen, and `Tanks` shows a bar graph bound to `TankLevel`. Expect zero offline errors; network and security warnings may appear.

For a real project, confirm with your team the HMI model and resolution, protocol, network settings, variable addresses and types, engineering units, alarms, and navigation. The demo values are fictional. Review all warnings and verify compilation with `project_build` on a PC with Vijeo-Designer 6.2 SP9 / 6.3 and the default profile. Keep `vijeo-script-x86.exe` next to the server binary to compile scripts.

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
          "data_type": "INT",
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
          "create": { "type": "bar_graph", "variable": "TankLevel", "min": "0", "max": "100" },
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
| `--profile <offline-build\|offline\|compact\|full>` | Exposed tool profile: `offline-build` (**78**, default — all 76 offline tools + `project_build` + `project_show_in_vijeo`), `offline` (**76** pure offline tools), `compact` (**21** essential offline tools), or `full` (**93** — all 76 offline + all 17 online UI tools) |
| `--offline-only` | Compatibility alias for `--profile offline` (hides all 17 online UI tools) |
| `--no-output-schemas` | Omit JSON `outputSchema` from `tools/list` to reduce client prompt size (enabled by default for MCP `structuredContent` validation) |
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

- **Windows** (x64). For all 76 offline tools on `.vdz`/`.SwxCF` (`vdz_*`, `target_config*`, `target_migrate*`, `panel_*` with `path`, etc.), **Vijeo-Designer does not need to be installed**: if no installation is detected, the server automatically starts in pure offline mode.
- **Vijeo-Designer 6.3** (`6.3.0.103` verified) or **Vijeo-Designer 6.2 SP9** (`6.2.9.36` verified, with `TargetInfo`, `HMI IO`, `Toolchest`, and `ScriptEngine.dll`) and an interactive desktop session only for script compilation with `ScriptEngine.dll`, installation catalogs, and online tools that launch `Vijeo-Frame.exe` (`project_build`, `project_show_in_vijeo`, and legacy `--profile full` UI tools). Use `--vijeo-version 6.2` or `--vijeo-version 6.3` when both are installed side by side.
- Only for `project_export_xml` (`--profile full`): registry key `HKLM\SOFTWARE\WOW6432Node\Schneider Electric\Vijeo-Designer63\Vijeo-Frame\Options\SupportsXMLImportExport = 1` (or `Vijeo-Designer62B` on 6.2 SP9, DWORD). No offline tool (`vdz_*`, `script_lint`, `variable_lookup`) requires this key or `Export Project`.

---

## Tool Catalog

> **78 tools** in default `offline-build` mode (76 offline + `project_build` + `project_show_in_vijeo`) · **76 tools** with `--profile offline` / `--offline-only` · **21 tools** with `--profile compact` · **93 tools** with `--profile full` · **6 MCP Resources** (3 guides + live `vijeo://status`, `vijeo://installations`, `vijeo://catalog/families`) · **2 Resource Templates** (`vijeo://catalog/models/{family}`, `vijeo://catalog/drivers/{query}`) · **5 MCP Prompts** (`audit_project`, `clone_equipment_and_variables`, `create_hmi_screen`, `document_project`, `review_alarms`) + `completion/complete`.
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

### Offline Validation, Diagnostics, and Impact Analysis (9 offline tools)

| Tool | Mode | What It Does |
|---|---|---|
| `project_validate_offline` | Offline | Checks a `.vdz` with selected Vijeo 6.3 compiler and editor rules. Returns Feedback Zone diagnostics and MCP findings (990xx) without launching `Vijeo-Frame.exe`. |
| `project_validate_diff` | Offline | Compares offline diagnostics between two `.vdz` files (`before_path` vs `after_path`), reporting `added`, `resolved`, `unchanged`, and `regression` |
| `project_diagnose` | Offline | Diagnoses a `.vdz` offline (including `ScriptEngine.dll`) and returns actionable fix suggestions (Levenshtein, `ExprMgr`, hardware capabilities, I/O, security) |
| `project_unused_audit` | Offline | Audits unused variables, panels, and popups offline along with a compact cross-reference map |
| `vdz_repair` | Offline | [Preview or save a verified repair copy](#repairing-legacy-projects) with optional explicit target corrections and backup |
| `vdz_simulate` | Offline | [Replay heartbeat scenarios](#offline-logic-simulation) against compiled global scripts and direct bit switch interlocks without writing a project or contacting the PLC |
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
| `vdz_panel_clone` | Offline | Clones base, master, or popup panels (`group`, `panel_id`, `master_panel_id`, isolated `LangManagerData`, `empty: true` for base). Set `panel_id_map` (e.g. `{"10031":10051}`) to redirect native navigation, including image popups. Set `skip_on_open_scripts: true` to omit opening scripts. Defaults preserve original links and scripts. Java text is unchanged. |
| `vdz_panel_props_edit` | Offline | Reads or edits panel `WindowObject` properties (`back_color`, `description`, `security_group`, `publish_to_webgate`/`publish_to`, `panel_id`) |
| `vdz_panel_move` | Offline | Moves a base, master, or popup panel across folders (or to root) without changing its `PanelID` |
| `vdz_panel_folder_create`, `vdz_panel_folder_rename`, `vdz_panel_folder_delete` | Offline | Creates nested panel folders, renames/repairs folders across Base/Master/Popup groups, or deletes folders (`recursive`, `force`) |
| `vdz_panel_import` | Offline | Imports a complete base panel or popup window (objects, remapped strings/fonts, bitmaps, and destination variable OIDs) from another `.vdz`/`.SwxCF` (`from_vdz` + `from_panel`) |
| `vdz_popup_window_edit` | Offline | Edits popup window geometry (`width`, `height`, `top`, `left`) and display properties (`mode`, `always_on_top`, `window_style`, `lock_out_base_panel`, `description`) |
| `panel_edit` | `path` / `project` | Edits objects on base, master, or popup panels: `rename`, `move`, `move_to`, `resize`, `set_line_points`, `scale` (with optional `scale_fonts`), Z-order (`bring_to_front`, `send_to_back`, `move_forward`, `move_backward`), `group`/`ungroup`, `set_text`, `replace`, `delete`, `animate`/`remove_animations`, `set_actions`, `set_colors`, `set_properties` (fonts, alignment, line styles, `TouchAnimation`, in-place variable rebinding & numeric formatting), `remap_panel_ids`, `set_master_panel`, and `validate: true` |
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
| `vijeo_installations`, `vijeo_select_version`, `vijeo_status` | Detected installations, runtime version/offline backend switching (rebuilds `tools/list` + emits `notifications/tools/list_changed`), capabilities, loaded backends, open instances, and orphaned temporary folders |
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

## Repairing legacy projects

Call `vdz_repair` with an absolute `path` to preview the saved archive. The default is `dry_run: true`. Omit `target` to inspect all targets. The tool applies the proposed edits in memory, compares static diagnostics for the entire project and reports `changes`, `review`, and before/after error and warning counts. Review entries describe the original file.

For a verified copy, use new paths in existing directories. The original is preserved. The extra byte-for-byte backup is optional. No files are created for a preview or an empty plan.

```json
{
  "path": "C:\\projects\\legacy.vdz",
  "dry_run": false,
  "save_as": "C:\\projects\\repaired.vdz",
  "backup_path": "C:\\projects\\legacy-backup.vdz"
}
```

Automatic repairs preserve numeric values when converting active scaling and input range limits, require matching NameServer IDs for single-group equipment labels, and only raise panel and native style counters to observed usage. Unknown styles and lost limits require review.

To preview only confirmed corrections, set `automatic` to false and specify a target. The example uses illustrative values. Supply the four limits in raw minimum, raw maximum, scaled minimum and scaled maximum order.

```json
{
  "path": "C:\\projects\\legacy.vdz",
  "target": "Target1",
  "automatic": false,
  "scaling": {"Drive.Speed": [0, 4095, 0, 1500]},
  "panels": [{"panel_id": 52, "popup_map": {"10031": 10051}}]
}
```

Only set `remove_on_open_scripts: true` on a specific panel after reviewing its opening actions. It removes all Java operations on that panel's OnOpen event. Other events are retained. The optional `eth2` object requires `ip_address`, `subnet_mask` and `default_gateway` from a trusted configuration, a recognized static layout and a dual-Ethernet model in the catalog. The preceding address slot remains unchanged.

Writing requires a filesystem with hard-link support. The tool verifies the staged archive, checks for new static errors and repeats the automatic analysis before publishing. Check `written` to confirm publication. Existing errors may remain even if `verified` is true. Open the copy and run Build All in Designer before transfer.

## Editor checks before transfer

Run `vijeo-mcp.exe check path/to/copy.vdz` or use `project_validate_offline` and `vdz_validate`. The 99xxx codes belong to this MCP. A native Build All can succeed with these findings. Keep an unmodified backup, check the indicated objects in Designer and test on an isolated target before transfer. A successful offline check covers only the rules implemented here.

The offline build checks group restrictions when download security is disabled (2106) and target security without Web Gate security (2107). For 2133 it assumes the default runtime Ethernet transfer setting when a valid nonzero download IP is configured. Confirm explicit overrides in Designer. Alarm summary warning 2607 uses the total visible column width and one or two full rows. Borders, button space and text layout can cause additional clipping in Designer.

The visual audit (99218) uses common names for communication and IP permits and checks `_UserLevel` when present alongside them. It looks for nonempty text with direct visibility conditions such as `PLC_ComOK != 1`, `IP_OK == 0` or `_UserLevel < 1`. Conditional messages on other panels, compound expressions and custom indicators may require manual review. A match does not verify the wording, the intended authorization threshold, or the actual display at runtime.

For Vijeo 6.3 alarm summaries (v34), `vdz_panel_objects` reports `list=Active`, `list=History` or `list=Log` and visible column widths in display order. History groups state changes per occurrence. Log keeps a separate row per state change. A panel name alone cannot identify the list. To adjust widths without changing the list or group, pass a `panel_edit` operation such as `{"op":"set_properties","object":"AlarmSummary01","properties":{"column_widths":"60,54,60,210"}}`. Supply one positive pixel width per visible column, starting at order 1. Compare with `vdz_diff` using `include_objects=true` and confirm the layout in Designer.



| Code | What to review |
| --- | --- |
| 99001 | The combined switch events exceed 32 operations. |
| 99002 | An operation must come last in its event, or an operation that can appear only once is repeated. Logout followed by a panel change on touch is permitted. |
| 99003 | The switch operation is unavailable for this event. Navigation is allowed only on touch. While held, use word addition, subtraction or script through the high-level API. |
| 99004 | A direct scalar destination has the wrong type for a bit or word operation. |
| 99005 | The alarm summary's group name and NameServer ID disagree. A single resolvable field gives a warning. Conflicting groups or two unresolved fields give an error when the group table is available. |
| 99006 | A widget, animation or resource could not be fully decoded for editor checks. Review it in Designer. |
| 99007 | Display length or digits exceed format limits, or constant input limits are non-finite or reversed. Decimal integers allow 10 total digits and fixed/auto floats allow 17. |
| 99008 | An enabled switch hold delay falls outside 1 to 60 seconds. The property API accepts 0 to disable the delay. |
| 99009 | Message or image display settings, input expression or resource state count need review. The full target check warns about unresolved resource names. |
| 99010 | N-state lamps require 3 to 31 states for Word by Value or 3 to 32 for Bit and Word by Bit. A known 16-bit Word by Bit allows up to 17. |
| 99011 | An input field ID exceeds 2147483647, or a nonzero ID appears more than once in the target (warning). |
| 99012 | A trend description exceeds 255 UTF-16 units, or its samples, scroll step or ranges are invalid. The default horizontal layout reserves 38 pixels of width. |
| 99013 | The highest live graphical object ID exceeds the panel's saved counter (warning). Offline insertions allocate above both values and persist the new counter. |
| 99014 | A popup window ID is duplicated or outside 1–8999, or its dimensions violate the target limits. |
| 99015 | A supported on-disk widget references a missing native style key or the wrong style type in its component. An unreadable style registry raises 99006. |
| 99016 | A language name, description, number, internal ID or initial/active language reference is invalid. Language numbers must be unique in 1–32767. |
| 99017 | Invalid or duplicate library name across text, color, image and font resources, or too many libraries of a type. The limit is 256 per type, with a limit of 10 text libraries on tablet targets. |
| 99018 | Numbered state count outside the range for the supported objects. New list libraries need 1–255 states. Special rows such as Invalid, On and Off are counted separately. |
| 99019 | Two numbered states use the same nonempty trigger string. Check explicit values as well as automatically assigned indices. |
| 99020 | A resource label exceeds 255 UTF-16 code units in at least one language. This limit also applies to translations and the default row. |
| 99021 | A dynamic resource label has an unclosed insertion, malformed digit format, unpaired timestamp quote or unsupported alarm link. |
| 99022 | A simple variable is missing from the selected target or the format disagrees with its type. BOOL allows one digit, integers 10, REAL 17 and STRING 100. BOOL and STRING do not allow a decimal point. |
| 99023 | An unquoted timestamp character or repeated format token is invalid. Put literal text in single quotes. |
| 99024 | Resource blink must be 0 (None), 1 (Slow) or 2 (Fast). The four-value scale used by other objects does not apply to resource libraries. |
| 99025 | A blink, pattern or trigger column is unavailable for the supported objects, or a fill pattern is outside 0–9. Plain list resources have no pattern column. |
| 99026 | A state has an empty trigger, a non-integral or out-of-range integer trigger, or a second spelling of an existing integer trigger. Integer lists use the signed 32-bit range. |
| 99027 | A bar graph has an unknown native start point or a width over 100%, or a meter has invalid pivot or radius data. |
| 99028 | Bar creation rejects `alarm_low` and `alarm_high`. Earlier builds wrote these values into tick length and bar width. Configure alarm thresholds in Designer. |
| 99029 | A numeric tag has invalid scaling or input limits, including integer limits stored as floating-point properties. Reapply the intended settings on a copy. Check the source values before reusing a CSV that contains four zero limits. |
| 99030 | A single-group equipment entry uses the internal scan group name in TagDatabase. Compare equipment, group ID and address in Designer. This warning alone cannot establish a communication failure. |
| 99031 | A local variable link (`2:1`) stores an ID different from the ID assigned to that name in the selected target. Check the intended variable before rebinding. |
| 99032 | The source and primary compiled expression reference different sets of variables. Verify the intended destination or operands and recreate the binding in Designer. |
| 99033 | The secondary compiled expression has different variables or a different formula. Review its context. This warning does not block edits. |
| 99034 | The primary compiled formula differs in operators, grouping, literals or operand order. Compare the first reported difference with the original formula. This error blocks widget and stored action preflight. |
| 99035 | Stored dependency lists disagree with the source variables. Review the indicated list indices and rebind the expression if needed. This warning does not block edits. |
| 99036 | The compiled getter disagrees with the tag, member or array element type. A direct integer read explicitly configured as Float is accepted. Other integer-to-float conversions produce a warning. |
| 99037 | A static index is invalid for the array length or scalar variable. Scalar getters accept offset zero. |
| 99038 | The source and compiled expression use different in-range indices for the same array access. |
| 99039 | A local member link names a missing member or stores the wrong instance ID or member index. Check the selected target and the structure definition. |
| 99040 | An active animation field has no source or no usable compiled formula. Check the field in Designer. Uncompiled numeric constants can be valid. |
| 99041 | An active animation references a variable that cannot be resolved in the selected target. Check the folder, name and member path. |
| 99042 | An object contains duplicate animation records for the same class. Review the affected animation before editing. |
| 99043 | A script has executable text on only one side of the source/compiled pair. Recover the intended source before recompiling. |
| 99044 | The first difference involves a receiver, member, method or missing TagDB qualification. Verify the intended read or write target. |
| 99045 | Other Java differences include changed conditions, constants, indices, quoted literals or statement order. Review the operation and recompile the verified source. |
| 99046 | The script comparison was incomplete. Review unsupported compiler output, malformed text or scripts over 256 KiB. This warning does not block edits. |
| 99047 | A known value or destination type is incompatible with the write operation. Check the variable, getter and argument type. |
| 99048 | A write targets a documented read-only system variable. Use a writable control variable or disable manual input. |
| 99049 | A conversion may lose precision or change the intended boolean value. Review before deployment. This warning does not block edits. |
| 99050 | A constant assignment or internal initial value exceeds the declared numeric type, or an XW bit position exceeds its width. |
| 99051 | A constant write exceeds the enabled HMI input range. Check the explicit minimum and maximum. |
| 99052 | Precision warning for fractional truncation, integer division before a REAL write, REAL rounding or underflow. |
| 99053 | Constant Java integer arithmetic overflows 32 bits before the assignment. |
| 99054 | Division or remainder by a constant zero in Java or a recognized source expression. |
| 99055 | A local is read before initialization. A possible missing assignment on one path is a warning. |
| 99056 | A condition has a fixed result on the paths reaching it. Check the comparison and branch logic. |
| 99057 | A statement is unreachable after a control transfer or after both branches exit. |
| 99058 | A loop has a constant true condition and no visible exit. |
| 99059 | Adjacent writes to the same scalar destination may lose the first value. Review timing and intent. |
| 99060 | A local divisor is zero or may be zero. A direct divisor from an HMI getter also warrants review. |
| 99061 | Two actions with potentially overlapping triggers write different constants to one destination. |
| 99062 | Dynamic writes or read-modify-write operations on the same destination may interfere. |
| 99063 | An operator event and an automatic action may overwrite each other. |
| 99064 | Conditional triggers form a possible feedback loop. Review the named actions and variable chain. |
| 99065 | A read/write dependency cycle links actions that could run together. |
| 99066 | An external Java read has no recognized data quality guard for that variable. |
| 99067 | An external Java write has no recognized data quality guard for that variable. |
| 99068 | An external access occurs on the failed branch of a quality check. Review the intended fallback. |
| 99069 | A periodic action reads a variable faster than its configured scan group refreshes. |
| 99070 | Modbus addresses overlap on one equipment item. Verify intentional aliases and bit fields. |
| 99071 | The type, address width or bit selector may be incompatible. |
| 99072 | Review scan group mapping, unconfigured TCP equipment or missing Modbus scalar addresses. |
| 99073 | A periodic action can issue external script writes less than one second apart. The equipment may miss intermediate values. |
| 99074 | Two enabled alarms use the same Modbus signal on one device. |
| 99075 | Invalid or inconsistent alarm thresholds, deviation levels or target. |
| 99076 | No active level, unreachable trigger or condition active throughout the storage range. |
| 99077 | Invalid dead band, unreachable reset or overlapping recovery boundaries. |
| 99078 | Missing group, invalid severity or unknown trigger or mode. |
| 99079 | Missing alarm message ID or missing or blank text in a project language. |
| 99080 | External alarms without a recognized per-tag script quality check in live code. Counts include a breakdown by alarm group. A healthy heartbeat cannot rule out individual signal loss. Driver quality behavior is outside this check. |
| 99081 | No linked display identified for enabled alarms. |
| 99082 | Mandatory acknowledgment without a recognized ACK path. |
| 99083 | No static path to a base or popup panel from the initial panel or global controls. |
| 99219 | Unreadable master panel table, invalid endpoints or conflicting assignments on existing screens. Navigation and visual checks only inherit from a single valid master. Repeated identical links count once. Links from deleted screens are ignored. |
| 99084 | A reachable popup has no explicit close operation on a reachable panel or global control. |
| 99085 | A chain of unconditional OnOpen panel changes leads back to the same panel. |
| 99086 | A constant false condition disables a switch, stored action or touch row. |
| 99087 | A panel, switch or function key references a security group absent from the decoded target configuration. |
| 99088 | The only identified mandatory ACK controls are on panels with no static path. |
| 99089 | An object is outside the panel or popup, or part of a touch target is clipped. |
| 99090 | The visible width or height of a touch area is below 16 px. Findings are grouped by panel. |
| 99091 | Two touch areas overlap by at least 25% of the smaller area. |
| 99092 | A solid rectangle above a touch control covers its entire visible area. |
| 99093 | A fixed-cell GP label may exceed its box in a specific project language. |
| 99094 | Text contrast below 3:1 against an explicit solid background or the immediately preceding solid rectangle enclosing transparent text with the same visibility expression. Separate layers, gradients and dynamic colors require manual review. |
| 99222 | For internal quality indicators named prefix_Q_ExternalTag, review direct visibility, state colors, native lists and data displays missing a top-level visibility condition requiring the quality tag to equal 1. Switches, inherited gates, alternate conventions and driver-level handling require manual review. |
| 99095 | Indicator states share colors without a distinct label or image. |
| 99096 | A hidden object or transparent rectangle has touch operations. |
| 99218 | Switch interlocks reference communication or IP permits without recognized direct denial text on the same panel or its linked master. |
| 99097 | Configured periodic demand reaches 100 operations/s or 50 script calls/s. |
| 99098 | Periodic actions could issue 10 or more writes/s to the same destination. |
| 99099 | At least 2,000 potential tag updates/s on one equipment item at known scan rates. |
| 99100 | At least 250 graphical leaf objects or 512 KiB of serialized graphics on a panel, including masters. |
| 99101 | At least 100 enabled animation records on a panel, including masters. |
| 99102 | BMP originals would require at least 16 MiB together at 32 bits/pixel. |
| 99103 | A source BMP has at least four times the target display pixel count. |
| 99104 | Different original image keys have identical headers and payloads. |
| 99105 | Retention configured on an external, system, recipe or indirect variable. |
| 99106 | Retained data on HMISTO or HMISTU requires a review of simulated SRAM saves and shutdown. |
| 99107 | Startup or initial panel writes may replace a restored value. |
| 99108 | An internal variable without retention or an explicit initial value is read before a later constant assignment. |
| 99109 | Global startup and initial panel actions assign different constants to the same internal variable. |
| 99110 | Startup writes to equipment without a recognized quality check. |
| 99111 | A non-retained value written at shutdown is read during startup. |
| 99112 | Restart or exit triggered during startup or initial panel opening. |
| 99113 | A lifecycle action may trigger a recipe or parison command. |
| 99114 | A lifecycle action may clear logging memory, alarm messages or counters. |
| 99115 | Enabled alarms belong to groups without configured history, log or file saving. |
| 99116 | One event phase writes opposite levels to a bit without an intervening delay. |
| 99117 | One sequence asserts potentially opposing commands for the same equipment path. |
| 99118 | Release may restore the pressed level, depend on a condition or be interrupted by navigation. |
| 99119 | A pulse or jog request lacks a matching clear. Verify how the PLC resets it. |
| 99120 | A bit toggle may repeat while the control is held. |
| 99121 | An interlock is always true, tests its own command or is present on only some paths. |
| 99122 | External commands have no recognized local guard. Review communication quality handling. |
| 99123 | A lamp or monitor echoes the command, names its opposite or shows a constant. |
| 99124 | A switch has no recognized local interlock, lamp or monitor for an external command. |
| 99221 | External set/reset on touch to PulsoCierre, ClosePulse, CmdClose, CmdCerrar, RstCont or ResetCounter without a recognized script reading _UserName and all six clock fields and writing an internal string. This heuristic cannot establish data flow, retention, event delivery or native and PLC-side logging. |
| 99220 | Direct high write on touch to an external bit ending in PulsoCierre, ClosePulse, CmdClose or CmdCerrar without a recognized affirmative confirmation interlock. Simple conjunctions with ConfCierre, ConfirmarCierre, ConfirmClose or CloseConfirmed equal to 1 are recognized. Review custom confirmations, bit ownership, expiry and independent PLC feedback manually. |
| 99125 | Duplicate or empty account or group identifiers, or repeated user assignments. |
| 99126 | A target assignment references a missing group or user. |
| 99127 | Target security is active with no valid local user-to-group assignment. |
| 99128 | No positive inactivity timeout is enabled on a secured target. |
| 99129 | Logout or secured-object navigation refers to a missing, non-base or restricted panel. |
| 99130 | Groups remain assigned to panels or controls while target security is disabled. |
| 99131 | No configured group satisfies the combined panel and control restrictions. |
| 99132 | A privileged operator action lacks an active panel or control group restriction. |
| 99133 | Two paths to an operation or external command have different declared permissions. |
| 99134 | A maintenance or administration panel name suggests reviewing its missing group. |
| 99135 | Recognized external commands on a secured target have no panel or control group. Examples include the stored interlock when available. A custom expression needs separate review against the intended roles. |
| 99136 | Inconsistent recipe manager count, group ID, missing, repeated or unlisted group stream. |
| 99137 | Missing or repeated group sections, invalid row IDs or inconsistent ingredient and value counts. |
| 99138 | Unresolved control, duplicate control index or incompatible recipe and parison control assignment. |
| 99139 | Unresolved, read-only or unverified scalar ingredient destination, including invalid array indices. |
| 99140 | Two columns or multiple groups share a destination. |
| 99141 | Stored value cannot be represented by the destination type or exceeds declared string capacity. |
| 99142 | Invalid ingredient bounds or values outside ingredient or target input limits. |
| 99143 | Unconditional send with external destinations. Check recovery after a communication failure. |
| 99144 | Invalid constant operation mask. |
| 99145 | Consecutive requests, selection changes or ingredient writes after a request. |
| 99146 | No recognized Status or Error read in the actions analyzed for a triggered control. |
| 99147 | Periodic writers may overwrite parameters during a recipe transfer. |
| 99148 | Invalid constant selection or requested group or recipe absent from the decoded catalog. |
| 99149 | Missing or ambiguous logging group configuration or unresolved variable assignment. |
| 99150 | Invalid periodic interval, deadband, sampling type or logging schedule. |
| 99151 | Invalid memory capacity or file rotation settings. |
| 99152 | Periodic logging samples faster than the configured equipment scan. |
| 99153 | Logged external variables have an unknown scan rate or unavailable configured endpoint. |
| 99154 | Deadband covers the entire Boolean or integer type range. |
| 99155 | Logging trigger or status has an invalid type, constant condition, conflicting role or shared destination. |
| 99156 | Enabled trend channels repeat a variable or mix collection schedules. |
| 99157 | Trend requests more samples than configured memory-only history. |
| 99158 | A reachable script can clear in-memory logging data. |
| 99159 | A script can change the clock on a target with logged variables. |
| 99160 | Script requests a flush without a resolved file-backed destination. |
| 99161 | A separate action writes the logging completion status. |
| 99162 | External request asserted without a matching acknowledgement by name. |
| 99163 | Candidate acknowledgement has no recognized action read. |
| 99164 | Request asserted without a recognized HMI reset. |
| 99165 | Immediate feedback read may accept a previous PLC response. |
| 99166 | Duplicate assertion or possible repeated request from a loop, periodic or held action. |
| 99167 | Java loop polls feedback without a visible bound or exit. |
| 99168 | A second request follows before a recognized completion gate. |
| 99169 | HMI writes candidate feedback or the pair shares an address and scan group. |
| 99170 | Request asserted on a possible connection restoration trigger. |
| 99171 | Inferred command/state pairs without recognized action reads, grouped by target. |
| 99172 | Possible external heartbeat without a recognized action read. |
| 99173 | External bit changes back after a delay shorter than its scan interval. |
| 99174 | Different numeric values written to the same external tag within one nominal scan interval. |
| 99175 | Readback of an external tag before a full scan interval has elapsed since its write. |
| 99176 | Delayed acknowledgement check before a full feedback scan interval. |
| 99177 | Known delays in a single sequence meet or exceed its periodic trigger interval. |
| 99178 | Overlapping periodic writers include a read-modify-write of the same tag. |
| 99179 | Periodic computation consumes a tag faster than its single identified periodic writer updates it. |
| 99180 | Both scaled endpoints are identical, preventing a unique inverse conversion. |
| 99181 | A raw or scaled interval loses distinct finite endpoints at REAL precision. |
| 99182 | Manual input permits values outside the nominal scaled interval. |
| 99183 | An active limit alarm or deviation target lies outside the nominal scaled interval. |
| 99184 | A variable name suffix and a bracketed description indicate different units. |
| 99185 | A direct copy between related units has no visible conversion. |
| 99186 | A direct copy connects different physical quantities. |
| 99187 | An unchecked external sample may propagate into another tag. |
| 99188 | A value acquired on a failed quality check may reach a write. |
| 99189 | A quality guard at the write follows the acquisition of the stored sample. |
| 99190 | A decision references a local derived from an unchecked or invalid value. |
| 99191 | A value derived from an explicit Java NaN or infinity constant may reach a write. |
| 99192 | Equality or inequality with NaN cannot identify NaN. |
| 99193 | Multiple selected targets use the same name (case-insensitive). |
| 99194 | Targets share a configured IPv4 address with DHCP and runtime assignment disabled. |
| 99195 | Multiple targets declare the same host name. |
| 99196 | Different data types start at a common Modbus TCP point. |
| 99197 | Matching tags on a common point use different nominal engineering scales. |
| 99198 | Matching tags on a common point have different active alarm conditions. |
| 99199 | The same variable path maps to different addresses within one equipment address space. |
| 99200 | A heartbeat script read was found only outside global periodic supervision. |
| 99201 | A periodic heartbeat read lacks a recognized quality guard. |
| 99202 | No comparison with a stored previous sample was recognized for a periodic heartbeat. |
| 99203 | An action interlock or conditional operation can suspend the supervisor. |
| 99204 | A heartbeat script asserts a communication flag without an explicit reset in that script. |
| 99205 | A control writes the communication flag or multiple periodic actions write it. |
| 99206 | A control writes an external destination without a recognized communication requirement. |
| 99207 | The required flag is linked to another device or its origin is ambiguous. |
| 99208 | The control requires a flag without recognized periodic quality and progress checks. |
| 99209 | An interlock input has a slower configured scan than a heartbeat on that equipment. |
| 99210 | The interlock mentions a communication flag without requiring it positively on every alternative. |
| 99211 | An HMI action or control writes a suspected PLC heartbeat. |
| 99212 | A local communication flag has an enabled initial value. |
| 99213 | External alarms share equipment with a heartbeat, but there is no recognized local freshness flag with an active alarm. |
| 99214 | Every identified reset of a flag is inside a path that requires good heartbeat quality. |

Both offline validators report these warnings under **Communication freshness**. In `vdz_validate` the rule is `communication_freshness`. The analysis uses configured equipment and scan groups, live script calls and control interlocks. It recognizes names such as `Heartbeat`, `Watchdog`, `Vida`, `ComOK` and `Comm_OK`. Unmapped scan groups are excluded from device attribution. A process permissive, user level or IP match alone gives no evidence of sample age.

The checks look for simple comparisons of a sample with a variable read and written in the same script and explicit writes of both flag levels. They cannot prove that a timeout works, that the PLC is executing, or that each signal was refreshed. Multi-counter scripts, indirect addressing, custom logic and separate communication banners may require manual review. Warning 99080 concerns individual alarm sample quality. Warning 99213 concerns loss of freshness across the device. The same signals may appear in both counts.

These checks cover recognized static BSTR expressions in widgets and stored actions and active CArchive animation fields. They ignore name case, redundant parentheses, whitespace and the usual boolean read conversion. Constants can store a destination in `compiled2`. Dependency lists 0, 1 and 3 are compared as sets when present. Some native objects omit all three.

The animation reader checks visibility, blinking, color, position, size, fill, rotation, value and touch operations. The diagnostic includes the field, such as `Position.Horizontal.Control` or `Touch.Row1.BitDestination`. Uncompiled fields skip comparisons against potentially stale build strings. Missing-name checks exclude system names starting with an underscore. SmartObject animation records contain only an item ID.

Checks 99036–99038 use the declared types in the selected target. Recognized reads include `getIntValue`, `getFloatValue` and `getStringValue` with a literal integer index. Differences confined to `compiled2` are warnings. Array lengths and element types come from kind-6 records in the 4003 type table. Local member links use the stored member index, independent of display order.

The structural check can flag algebraically equivalent rewrites. It does not evaluate runtime behavior, quoted strings, dynamic indices, scripts or placeholders. It skips unsupported syntax and formulas exceeding 8 KiB of normalized input, 512 initial tokens, 128 reduced tokens or 16 levels of parentheses. Variable checks may still apply.

### Alarm retention and recovery

| Code | What to review |
| --- | --- |
| 99215 | Enabled alarms use History or Log with target SRAM alarm backup explicitly disabled. |
| 99216 | A visible Log buffer cannot fit a scenario with one activation, acknowledgment and return per enabled signal in that group. |
| 99217 | A History or Log viewer references a group whose corresponding buffer is disabled. |

Read `vdz_subsystems` with `section=alarms` or `all`. The optional target field `backup_alarm_group` identifies the Runtime restart setting for alarm groups. Missing means unknown. Inspect each group's `history_records`, `log_records` and `save_to_file` separately. Use `vdz_diff` to compare these settings. The offline validators use `alarm_retention` for 99215–99217. The sizing scenario counts distinct enabled signals and covers directly bound Log viewers. It is a planning check. Actual demand depends on alarm transitions, acknowledgment policy and the required time window.

Use native Build All to check available SRAM after changes. The backup setting alone cannot prove retention on the physical target. Check records before and after a Runtime restart on an isolated test unit. Verify file output separately, including the storage medium, trigger, numbering, status and errors. A CSV export is independent of restoring the Runtime alarm buffer.

### Offline logic simulation

Use `signal_quality` in `vdz_simulate` to supply constant Boolean quality hypotheses for individual external tags, e.g. `{"signal_quality":{"Pressure":false,"Level":true}}`. This does not set their values. Unspecified quality remains unknown and heartbeat quality comes from the sample sequence. Internal tags and duplicate case variants are rejected.

Call `vdz_simulate` with an absolute `path` and a `target` for multi-target archives. Omit `heartbeat` and `permit` when a unique external integer heartbeat and internal Boolean communication flag can be inferred. The built-in scenarios cover cold start, normal increments, two kinds of freeze, resumed progress, quality loss and recovery, zero and negative samples, rollover, counter reset, jumps, scan jitter, HMI restart and intermittent quality.

```json
{
  "path": "C:\\Lab\\Example.vdz",
  "heartbeat": "PLC_Heartbeat",
  "permit": "PLC_CommOK",
  "samples": [10, 11, null, 12, 13],
  "stale_after": 5,
  "watch": ["PreviousSample"],
  "startup_ip": "192.0.2.10",
  "inputs": {"Ready": 1},
  "attempts": [{"tick": 3, "control": "P1/Request"}]
}
```

Use the returned control IDs for optional attempts. Custom samples add one case of up to 128 ticks. A null sample marks bad quality and keeps the cached value if one exists. `stale_after` is an independent observation threshold of 1–60 equal repeats after a baseline. It never adjusts the script. Inputs are constant simulated external integers, bits or `_UserLevel`. Watch up to eight internal numeric or Boolean tags. Every case starts from configured initial values. The HMI restart case reinitializes that state, without simulating retained storage.

Read `scope` first. In `periodic` mode the tool evaluates supported global startup code and one periodic action once per sample. In `interlocks_only` mode there is no modeled periodic supervisor and the permission is unknown. In `unsupported` mode the tool returns notes and no scenarios. Review `completed` on each case. Missing inputs may produce unknown interlocks or stop a trace. A completed case only means the interpreter reached its last tick.

The bounded interpreter reads generated Java as data. It recognizes braced conditionals, local integers and strings, integer arithmetic and comparisons, quality checks, local writes and the startup Ethernet 1 query. It does not run arbitrary Java. Built-in traces assume a 1–32767 counter. Timing represents nominal samples and excludes latency and scheduling jitter in real devices. Attempts compare direct switch bit interlocks and flag opposing set/reset requests on the same destination in the same or adjacent ticks. They never generate PLC traffic. Visibility, user group access, panel navigation, communication drivers, PLC feedback and physical outcomes remain outside the simulation.

#### State machines and command sequences

The optional `sequence` object applies to the custom `samples` trace. This example assumes a simulated integer heartbeat, internal communication permit, external Boolean mode indication and a direct switch already listed by the tool. Use the actual names and control IDs for your project.

```json
{
  "path": "C:\\Lab\\Example.vdz",
  "heartbeat": "PLC_Heartbeat",
  "permit": "PLC_CommOK",
  "samples": [10, 11, 12, 13, 14],
  "inputs": {"ModeActive": 0},
  "attempts": [{"tick": 2, "control": "P1/Request"}],
  "sequence": {
    "frames": [{"tick": 4, "inputs": {"ModeActive": 1}}],
    "feedback": {"P1/Request": {"tag": "ModeActive", "expected": 1, "within": 3}},
    "machine": {
      "initial": "idle",
      "goals": ["active"],
      "states": [
        {"name": "idle", "when": {"ModeActive": 0}, "next": ["active"], "max_ticks": 4},
        {"name": "active", "when": {"ModeActive": 1}, "next": ["idle"]}
      ]
    }
  }
}
```

Each 1-based frame can update up to 64 external inputs or `_UserLevel` before scripts run. Unchanged inputs hold, including across a simulated HMI restart. A null update removes the known value. Set `restart: true` to reinitialize internal values and startup scripts, interrupt pending requests and split the state history. Use one frame per tick. No project tag is changed on disk.

Define up to 32 states with up to 16 integer equalities each. A state matches when all its equalities hold. Alongside numeric project tags the predicates accept `@sample`, `@quality`, `@permit`, `@stale`, `@pending`, `@open`, `@blocked` and `@unknown`. Booleans use 0 and 1. The first state after startup or restart is evaluated at the end of that tick. Self-transitions are implicit. A dwell limit alerts on the first tick beyond the limit. Unknown data, overlapping predicates and gaps interrupt transition inference.

Tick 0 findings describe reachability in the **declared** graph, independent of physical feasibility. `unvisited` means only that a state did not appear in the replay. `non_goal_end` refers to the chosen trace length. Repeated alternation may be an expected recovery. The top-level `transitions` aggregate observed communication changes across scenarios. The nested `sequence.transitions` count only changes in the custom machine.

Feedback mapping is an explicit hypothesis. At most 64 controls can map to separate external inputs. An open interlock starts tracking after the frame is sampled. A level already present does not confirm anything. A change from a known different value to the expected value must occur on a later tick with uninterrupted evidence. Bad quality or the configured repetition limit breaks continuity. The last allowed tick counts. Timeouts, late feedback, competing requests, retries and pending requests at trace end are distinct events. The first pending request retains its deadline. No input is automatically changed to match an attempt.

With `sequence.compare_order: true`, multiple periodic actions at the same period are evaluated in stored order and reversed action order from identical snapshots, preserving operation order within each action. A different final tag state stops replay as indeterminate. Equal results do not prove that all possible schedules are equivalent. Other periods, driver queues, hidden PLC transitions and retained storage are outside this model.

#### Bounded verification with vdz_simulate

Use `explore` to check implications on every nonempty prefix up to a selected depth. For example, this request checks a loss of quality and the following tick, and requires all modeled switch operations to be known and closed while stale.

```json
{
  "path": "C:\\Lab\\Example.vdz",
  "explore": {
    "depth": 7,
    "budget": 4096,
    "alphabet": [{"sample": 1}, {"sample": 2}, {"sample": null}],
    "properties": [
      {"name":"loss", "when":{"@quality":0}, "expect":{"@permit":0}},
      {"name":"following", "when":{"@quality":0}, "after":1, "expect":{"@permit":0}},
      {"name":"closed", "when":{"@stale":1}, "expect":{"@open":0,"@unknown":0}}
    ]
  }
}
```

- Each step specifies a heartbeat sample (null means bad quality), optional `restart` and optional sparse external `inputs` updates with the same semantics as sequence frames. List every combination to explore. A step couples its inputs. Unspecified inputs hold. Each word starts from the same initial state. Top-level IP, initial inputs, watch, selected target, heartbeat, permission and stale threshold apply. Custom samples, attempts and sequence contracts are independent.
- Search covers 1 to 16 alphabet entries, depth 1 to 12, 1 to 16 properties and up to 4096 prefixes (default 1024). The example evaluates 3279 prefixes. Duplicate steps count separately. The budget counts replayed words, not individual ticks. Unknown or unsupported models cannot establish safety.
- Keys are case sensitive and use exact integer equality. Omit `when` for an unconditional check. All its equalities must hold at the trigger tick. All `expect` equalities must hold exactly `after` ticks later (default zero, less than depth). Obligations can cross restarts. Each prefix evaluates a single endpoint per property. Prefixes shorter than `after + 1` do not contribute. Delays extending beyond the bound are outside coverage.
- Use `@quality`, `@sample`, `@previous` (immediate prior sample within the same run), `@first` (startup or restart), `@restart` (later restart), `@recovery` (bad to good quality without restart), `@repeats`, `@stale` (bad quality or repeated at least stale_after times), `@permit`, `@open`, `@blocked`, `@unknown` or an exact key from `watch`. Boolean values use 0 and 1. Missing samples and absent permissions remain unknown. Gate counts describe only decoded external bit operations. Include an expected total when checking coverage.
- `exploration` reports total and evaluated prefixes, last fully explored depth, incomplete replays and truncation. Checks count passed, violated, inactive and unknown endpoints. A known mismatch decides a conjunction even with other unknown values. Unknown guards count as unknown. Only a complete search with known outcomes and at least one activation yields `verified_bounded`. Other verdicts are `counterexample`, `truncated`, `inconclusive` and `untriggered`.
- `counterexample` and `first_unknown` are zero-based alphabet indices in increasing length and then alphabet order. To replay, map each index to its sample and copy restart/input fields to a sequence frame with a 1-based tick. A witness is shortest among detected outcomes for this alphabet. Finite coverage does not establish unbounded liveness, operator reachability, actual PLC responses or real timing.

#### Candidate invariant discovery

Use `vdz_simulate` with `"infer": {}` to mine equality implications without providing expected values. The default challenge alphabet contains samples 1 and 2, a quality loss, and a restart with sample 1. Depth defaults to 5, budget to 4096. Set an explicit alphabet to exercise project-specific boundaries, user levels and process inputs.

```json
{
  "path": "C:\\Lab\\Example.vdz",
  "infer": {
    "families": ["constant", "loss", "after_loss", "recovery", "repeats"],
    "min_support": 2,
    "min_cases": 2,
    "depth": 7,
    "alphabet": [{"sample": 1}, {"sample": 2}, {"sample": null}]
  }
}
```

Training uses the 15 standard cases plus the optional custom case. Each must complete. The miner tests `@permit`, `@open`, `@blocked`, `@unknown` and each internal tag named in `watch` separately. Each candidate predicts one value common to all matching endpoints. Varying values, missing evidence, uncertain guards and direct restatements of the guard are excluded. The defaults require two matching endpoints and one distinct case. Use 1..4096 for `min_support` and 1..16 for `min_cases`. These are observation counts. Cases may share prefixes.

| Family | Trigger |
|---|---|
| `constant` | All ticks |
| `first`, `restart` | First tick of a run including startup, or a subsequent restart only |
| `loss`, `recovery` | Bad quality, or first valid sample after bad quality |
| `zero`, `negative` | Valid zero or negative sample |
| `advance`, `rollback` | Increase or decrease between consecutive positive samples, without a restart |
| `wrap` | A 32767 to 1 transition, also included in rollback |
| `stale` | Bad quality or enough equal samples to meet the configured repetition threshold |
| `permit_on`, `permit_off` | Known communication permission |
| `after_loss` | Output one tick after bad quality, including a following restart within the case |
| `repeats` | Separate contexts for exactly 1 through 8 repetitions |

Omit `families` or pass an empty list for all families. The delayed family needs depth at least 2. The event fields `@advance`, `@rollback`, `@wrap` and `@negative` are also available to explicit exploration. They indicate observed events and are zero when required samples are absent.

Inspect `inference.families` for support, uncertain guards, missing outputs and varying outputs. Match each `inference.candidates[].property.name` to `inference.validation.checks[].name`. Each property can be copied into an explicit exploration (up to 16 per call). The `also_constant` flag identifies a conditional prediction already constant across the entire training suite. A count of unknown gates is a known observation about the model, not a claim about the corresponding gate states.

Validation replays fresh words using the same project and startup settings. It does not alter the learned rules. Words may overlap training traces. A candidate can be untriggered, disproved, inconclusive, truncated or verified within the declared bounds. Check the returned alphabet indices against the requested alphabet. An empty candidate list makes no claim. Recheck with different alphabets before generalizing any result. The model cannot establish actual operator access or machine safety.

#### Causal contrasts and correction proposals

Set `diagnose` on `vdz_simulate` to replay the 15 built-in cases and optional custom case from fresh state. Use the following example after selecting a supported target. Adjust the test policy to the review scope.

```json
{
  "path": "C:\\Lab\\Example.vdz",
  "inputs": {"_UserLevel": 0},
  "samples": [1, 2, 2, null, 3, 4],
  "diagnose": {
    "contrasts": [{"tag": "_UserLevel", "value": 1}],
    "min_user_level": 1,
    "require_permit": true
  }
}
```

- Diagnosis supports up to 64 unambiguous switch operations and eight distinct interventions. Each contrast independently fixes one external numeric input or `_UserLevel` before startup and periodic logic at every tick, overriding frame changes for that key. The selected heartbeat and internal values cannot be overridden. A failed replay rejects diagnosis.
- The first run is the baseline. Subsequent runs compare corresponding ticks with the baseline. Counts are control-ticks, not operator events. Only known changes count as flips. Missing evidence is reported separately. Dependencies come from decoded compiled guards. Writer locations are static references in modeled global actions. A single-input contrast establishes sensitivity in the simulator, not an exclusive physical cause.
- The review policy inhibits the first tick after startup or restart, missing heartbeat quality, repeated samples at or beyond `stale_after`, and an explicitly false permit. An unknown permit is outside the default policy unless `require_permit` is true. Optional `min_user_level` and `authorization` require a minimum level and an internal Boolean equal to one. These are test assumptions. They do not infer production permissions or safe behavior.
- Each shadow replay combines the original gate with the policy. Unknown policy inputs inhibit the shadow gate. A definite failure takes precedence over uncertainty. Reasons can overlap. See `violations`, `uncertain_policy_open`, `shadow_open`, `shadow_unknown`, `residual_violations`, `allowed_openings_lost` and `newly_opened`. A closed result throughout leaves availability unproven. Review command purpose, including reset and emergency actions, before any design change.
- Proposed guards are pseudocode. The shadow changes switch admission only. No script, tag, project or PLC is modified. `permit_conflicts` and `supervisor_review` concern the baseline supervisor and remain separate from gate proposals. To diagnose a witness from exploration, expand its indices into samples and frames on a custom trace. Inference and exploration runs are independent of diagnosis.

#### Differential repair checks

Pass `compare.path` to `vdz_simulate` for a read-only paired replay. The outer path is the baseline. Both files use the same target selection, heartbeat, permission, stale limit, startup IP, input values, watch list, samples and sequence frames. They must support replay and agree on the selected names. The response keeps the baseline cases and adds `comparison` with the candidate inventory, notes, period, scope, per-control deltas and signal counts.

```json
{
  "path": "C:\\Lab\\Before.vdz",
  "samples": [1, 2, null, 3, 4],
  "compare": {
    "path": "C:\\Lab\\After.vdz",
    "expectations": [
      {"control": "P1/Request", "tick": 3, "open": false}
    ]
  }
}
```

- Both archives are checked under the offline file policy. Use up to 128 decoded operations per target. An undecoded switch prevents a successful lockout verdict. Check the baseline inventory and candidate notes. If decoding fails, use plain simulation to inspect `undecoded_switches` before requesting coverage, inference, exploration or diagnosis. Run exploration, inference, command attempts, state machines, feedback and diagnosis separately. Frame changes and equal-period scheduling checks are supported.
- IDs are matched first and checked for the same destination and operation. A changed ID requires a unique unmatched destination/operation pair. Reused IDs with different semantics, missing operations, additions and ambiguous matches require review. The expression change flag compares displayed interlock text. Execution uses the supported compiled expression.
- Gate counts cover all nine transitions between open, blocked and unknown across the built-in suite plus any custom trace. Each category includes its first scenario and tick in replay order. Closures on the first sample, lost quality, stale heartbeat or explicitly false candidate permit are counted separately. Closures outside these conditions still need review for user level, authorization and other interlocks. Permit and watched values distinguish a known change from a resolution, loss of evidence or persistent uncertainty.
- Use up to 128 expectations referring to **baseline** IDs and 1-based custom ticks. They evaluate the paired candidate gate. A missing or ambiguous counterpart cannot satisfy a requirement. Duplicate control/tick pairs are rejected. The optional `expect_locked` flag tests all decoded candidate gates on all ticks. It cannot be combined with an expectation to open.
- A known failed expectation takes precedence. Unresolved inventory, absent operations or unknown candidate gates yield `inconclusive` without a known failure. `locked_observed` applies only to the requested lockout test. Otherwise inspect `review`, `unchanged_on_trace` and each expectation. The status concerns the replay only. Equal tick indices can represent different wall-clock periods. Neither a successful lockout nor an unchanged trace demonstrates operator access or complete project equivalence.

#### Automatic coverage and boundary generation

Pass `"coverage": {}` to `vdz_simulate` to measure the standard suite plus the optional custom case and generate additional offline tests. Example for targeting decoded interlock predicates:

```json
{
  "path": "C:\\Lab\\Example.vdz",
  "coverage": {
    "generators": ["levels", "predicates", "combinations"],
    "budget": 128
  }
}
```

A decision contributes one outcome for false and one for true. The report separates script `branch` decisions, compiled switch `gate` results and `operand` results in logical expression trees. Operand nodes include nested conjunctions and disjunctions. The interpreter tracks actual evaluations, including short circuiting. Missing values and skipped operands cannot cover outcomes. Unconditional switches and unsupported guards are listed outside the denominator. A missing branch category means there are no modeled branches for that target. This is neither source line coverage nor MC/DC.

Script IDs use phase, 1-based program order and preorder numbering of if statements. Switch IDs use inventory order and the original control ID. L and R identify expression children. Use the same project revision for replay. Each point contains its baseline and cumulative outcomes, unknown indicator and first case reaching each outcome. Observed heartbeat quality, permission states and transitions are listed separately with no inferred percentage of possible states. Restarts split transitions.

| Generators | Test design |
|---|---|
| cold, quality, freeze, restart | Initial extremes, missing samples, configured repetition threshold and neighbors, restarts |
| zero, negative, bounds, wrap | Zero crossings, signed minima, storage edges and rollover near 32767 |
| rollback, jump, jitter, recovery | Decreases, discontinuities, variable repetition and acquisition after missing samples |
| levels, predicates, combinations | Simulated levels, integer literals and neighbors on external switch inputs, per-guard assignments and single-input changes |

Omit the list or use an empty list to run all 15 generators. The budget of 1..512 (default 256) limits unique candidate replays. Cases are deterministic, deduplicated in generator order, and selected only when they add a previously unseen known outcome, state or transition. Overlapping family gains are not additive. `truncated` flags an incomplete search. `incomplete` counts failed generated replays, which do not contribute to coverage. A missing outcome is not proof of unreachability. The scope excludes unsupported scripts, actual PLC responses and operator accessibility.

New cases start with the same top-level inputs, IP and stale limit. They use their own samples and external frames instead of the custom trace. To reproduce a selected case, set `samples` to the returned values, put its `inputs` in a frame at tick 1, and add a restart frame at `restart_tick` if present. Remove custom attempts, feedback and state contracts. Use a separate paired comparison for regression testing. The generator does not search for alternate IP identities or override internal tags.

### Java script integrity

Both offline validators compare the two stored strings of native script operation `0x5A` in global actions, panel actions, switch events, function keys and nested decisions. Errors 99043–99045 also block the corresponding checked edits. The `vdz_validate` rule is `java_integrity`. Its comparison runs independently of the optional source linter.

Both validators check Java `write`, `add` and `XW` calls, native Bit, Word and String actions, enabled touch rows and manual input in DataDisplay, NativeList and Value animations. The `vdz_validate` rule is `write_integrity` for 99047–99049. Bit and Word destination errors retain 99004. Script lint also reports the source line and column. Stored Java is checked separately and matching findings are counted once.

The checker accepts 0 and 1 for BOOL. It uses declared types, literal values, simple local declarations and recognized getters. It skips uncertain value types and scripts over 256 KiB. Read-only checks use the Designer 6.3 system variable attributes. Sharing set to Read Only restricts other targets. This check does not infer remote access rights or device-specific permissions from that setting.

The `numeric_integrity` rule covers 99050–99054. Only 99052 is advisory. The checker evaluates bounded constant expressions with unary signs, parentheses, addition, subtraction, multiplication, division and remainder. It distinguishes INT/UINT (16 bits), DINT/Integer/UDINT (32 bits) and REAL (single precision). UDINT uses its unsigned storage range. Negative writes are errors even where the runtime would reinterpret the bits. Reversed input limits use 99029.

Explicit input limits apply to assignments when both endpoints are available in TagDb. Initial values are checked against the storage type. Increments and decrements depend on the previous value. Dynamic results, variable propagation, equipment-specific encodings and full Java floating-point evaluation remain outside these checks.

The `script_flow` rule covers 99055–99060 in both validators, checked edits and script lint. Only known uninitialized reads and known zero local divisors are errors. Other findings are advisory. The analyzer tracks local assignments, branches, early exits and simple zero guards inside one script. It checks source and stored Java separately and suppresses matching duplicates. Read a changing HMI value once into a local and guard that copy before division.

Flow analysis is conservative around loops and conditional expressions. It skips unsupported control structures such as switch and try/catch, scripts over 256 KiB or 32,768 tokens and excessive nesting. It does not simulate communication timing or execution across events.

The `action_conflict` rule (99061–99065) runs during full target validation in both validators. These warnings identify potential conflicts. Runtime execution order can vary. The checker compares global and panel actions, Switch phases, enabled touch animations and function keys. It prefers stored executable Java when recognized, otherwise it uses source. It compares same-event and periodic writers and checks daily or weekly schedule intersections. Different base panels, separate pages of one popup, opposite simple interlocks, identical recognized constants and writes to distinct individual bits are excluded.

The checker follows direct getter dependencies and conditional trigger links for up to eight actions. It reports a representative cycle per starting variable. Dynamic indices, aliases, full branch feasibility, exact runtime scheduling and interactions across targets remain outside this check. A target-wide work or report limit yields 99006. Isolated action preflight lacks the other writers and does not run this rule.

The `communication_integrity` warnings (99066–99073) use offline project metadata. The script checks follow simple `isDataQualityGood()` guards, early returns and local boolean aliases per variable. A quality check on one tag cannot establish another tag's freshness. Quality and delivery still depend on runtime communication.

Full target validation also compares periodic reads with the configured scan interval and checks Modbus address spans within each equipment item across scan groups. It keeps IEC and numeric address spaces separate and skips unrecognized notation. The one-second threshold is a review heuristic for rapid script writes from the Designer 6.3 write method help. It is not a limit on the scan rate.

The `alarm_integrity` audit (99074–99082) uses the storage type to check whether a signal can cross a threshold. HMI input limits do not constrain all PLC values. The audit follows local category membership and looks for alarm displays, summary buttons, native operations and direct script calls. It treats a visible default button bar as a possible ACK path. Review these findings against operator permissions, navigation, communication failure handling and runtime behavior. A quality check anywhere in a script does not guarantee protection on every execution path.

The `navigation_integrity` audit (99083–99088) builds a separate graph for each target. It follows master panel links, global and panel actions, switch events, touch animations, function keys and recognized script calls. A dynamic write to `_CurPanelID` can reach any base panel. Opening a window by name can reach any page in that window. Manual navigation does not trigger automatic cycle warnings. The audit skips reachability when the initial panel is invalid or ambiguous. Check these warnings against runtime navigation, user permissions and implicit popup behavior.

Pixel alignment checks in `visual_integrity` report fractional Line endpoints (99230), possible one- or two-pixel offsets between nearly adjoining horizontal or vertical segments (99231), and bold fixed-width GP labels with no horizontal margin or room for a second line (99232). These are review hints. A visual join does not establish electrical connectivity. The axis check rounds endpoints to the nearest pixel and considers segments at least six pixels long with a longitudinal gap of zero to two pixels.

For a reviewed Line, use `panel_edit` with an operation such as `{"op":"set_line_points","object":"Feeder","start":[79,41],"end":[79,72]}`. Both points are absolute panel pixels. Endpoint order determines arrow direction. The operation preserves the original style and animations and recalculates inclusive bounds. A 320 × 240 display spans X 0–319 and Y 0–239.

The `visual_integrity` warnings (99089–99096) use inclusive pixel bounds and the stored drawing order, including groups and linked master panels. The size, overlap and contrast thresholds are review heuristics. Geometry checks skip moving, rotating and resizing objects. Overlap checks exclude conditional visibility and equivalent navigation buttons in the same position. Text estimates use the font in each language, quarter-turn rotation and explicit line breaks. Verify wrapping, proportional fonts, physical target sizes and touch handling on the actual HMI.

The `performance_integrity` warnings (99097–99104) are offline review thresholds. Use `vijeo-mcp check project.vdz --format json` and inspect `notes` for the top three panels by enabled animation count, then object count and serialized size, plus periodic rates, scan demand and bitmap inventory. Panel estimates include linked masters and global actions. Each popup is evaluated separately. Native decisions use the larger branch for each metric when the condition is unknown. Java writes count recognized call sites once per invocation, without simulating branches or loops. Scan demand assumes all mapped tags with known rates are active. Driver batching, CPU time, actual network throughput and resident graphics memory require runtime measurements. The expanded bitmap estimate excludes vector images and derived copies.

The `restart_integrity` audit (99105–99115) checks global OnStartup and OnShutdown actions and OnOpen actions on the initial panel and its linked masters. It follows native decisions and recognized Java control flow, preferring stored executable Java. Ordering checks use the stored action sequence and may combine conditional paths. Compare the first launch after a download with a restart using saved data. A retained internal variable can legitimately have an initial value. Serialized external defaults alone do not establish an equipment write. JSON notes include retained entries, configured startup delay and file logging buffers. Verify actual save completion, device readiness and restoration on the target.

The `command_integrity` audit (99116–99124) separates touch, hold and release for switches, function keys and enabled touch animations. Stored actions also receive sequence checks. Native MomentaryOn and MomentaryOff already restore the inverse level on release. Monitor controls indication. Interlock controls availability. An explicit delay separates write sequences. Unknown native decisions keep their branches separate. Java checks use recognized literal Boolean writes to simple tag paths, prefer stored executable scripts and skip sequence comparisons across conditional Java paths.

Names such as `Motor1.xCmdFwd` and `Motor1.xCmdRev` suggest opposing commands. The audit compares terminal words and equipment prefixes, including Spanish names such as `Bomba_Marcha` and `Bomba_Parada`. Check the mapping before drawing conclusions. Warnings 99122 and 99124 summarize unconditional external command sites per target with up to five examples. Both levels of a combined `Auto_Manual` selector can request a mode change. Stop requests are excluded from these summaries. A dynamic local interlock suppresses these reminders even when its relationship to data quality is unknown. Separate indicators, physical feedback, PLC permissives and actual communication failures require independent verification. These warnings cannot certify machine safety.

The `access_integrity` warnings (99125–99135) check project user IDs against target assignments or use the target's inline accounts. A missing or unreadable project directory leaves user membership unresolved. The new diagnostics omit account names, keys and password data. Group-name validation (99087) also covers data displays, native lists, bar graphs and meters.

For each switch, function key or touch action, the audit compares declared group permissions. Level mode requires a sufficient level for each restriction. Bitmask mode requires a nonzero intersection with each required mask. The audit skips unknown group references and shared master panels when computing access. Sensitive operations include configuration, runtime exit or restart and controller start or stop. Command comparisons use the external Boolean requests recognized by the command audit, including literal writes in operator scripts. Review 99134 and 99135 as prompts to check local policy. A popup can have additional protections at its entry points. Custom Java authorization, runtime enrollment, inherited entry restrictions and PLC permissions require separate review. These warnings alone cannot establish that an unauthenticated user can perform an operation.

The `recipe_integrity` warnings (99136–99148) compare RecipeGroupManager, group metadata, ingredient bindings and recipe rows with the selected target. A malformed row is reported once and skipped for value checks because the column mapping is uncertain. The string check compares character count with an explicit byte limit and can miss multibyte encoding issues. REAL bounds use single precision. Shared destinations and unconditional transfers warrant review of update order, failure handling and recovery.

The command audit follows native action lists, switch phases, function keys, touch rows and supported Java calls. Operation 0 is idle. Values 1, 2, 4, 8, 16 and 32 represent Send, Snapshot, Load, Save, Delete and Compare. The supported combined operation is Snapshot plus Save (10). Save can create a new row. Static selection checks allow for additional recipes stored at runtime. Sequence comparisons stop at delays and unknown control flow. A delay or an observed status read alone cannot establish successful completion. Verify Busy, errors, timeout handling and the PLC's application of the complete parameter set on the target.

The `history_integrity` warnings (99149–99161) compare TagDatabase group IDs and names with DataLoggingStream, scan rates, active trend channels and recognized actions. JSON notes summarize the number of linked variables, external signals, storage and nominal buffer fill time for each active periodic group. For example, 300 records at two seconds per sample fill a buffer in 600 seconds at full cadence. Deadband and triggers affect the actual rate. Unused groups appear in notes only unless their settings are inconsistent.

The script review distinguishes a trend display reset from `Sys.clearAllDataLoggingInMemory`. Startup, initial panel and shutdown clears remain under 99114. A flush call cannot establish that data reached storage. Verify actual file rotation, communication quality, timestamp continuity and recovery after power loss on the target. A scheduled time alone does not establish that automatic flushing is enabled.

The `plc_sync_integrity` warnings (99162–99172) match external Boolean tags within a target by replacing complete name tokens in the same folder, for example `PumpReq` and `PumpAck`, or `xCmdFwd` and `xStatCmdFwd`. Only explicit request names such as Req, Request, Solicitud or Pedido require a matching reply and reset. A momentary assertion counts as released. A lamp alone does not count as a logic read.

Reads and resets are aggregated across the target. Immediate reads and successive requests are checked within straight-line sequences. Loop checks cover simple Java getter predicates and skip compound bounds and explicit exits. PLC-side resets, alternate naming, dynamic writes, communication timing and actual response freshness require separate verification. A heartbeat read alone cannot prove that stale values are rejected.

The `timing_integrity` review (99173–99179) sums literal native Delay values in milliseconds within each straight-line sequence. It discards timing evidence at unknown delays and control-flow boundaries. External scan comparisons require a resolved, available scan group. Immediate opposite bit operations and immediate acknowledgement reads retain codes 99116 and 99165. A 40 ms pulse with a 100 ms acquisition interval merits review even when the project compiles.

Scan intervals describe acquisition. PLC execution time, write delivery, task phase, actual overlap and end-to-end response latency remain unknown. The periodic dependency check uses direct reads in write expressions and skips ambiguous producers. The specific periodic read-modify-write warning replaces the generic conflict for the same pair.

The `scaling_integrity` warnings (99180–99186) inspect enabled top-level numeric scaling after storage validation (99029). Raw and scaled endpoints use the same defaults as CSV export. Descending scales are valid. Manual limits and enabled alarm levels are compared with the nominal engineering interval. The check skips input comparisons when bounds are unavailable. Extrapolation and overrange alarms can be intentional.

Unit hints come from recognized case-sensitive suffixes such as `_kPa` or `_bar` and final description annotations such as `[°C]`. A conflicting pair of hints is excluded from copy checks. Direct native word assignments and reachable Java writes of a single numeric getter are checked within each target. Arithmetic, dynamic indexes, unrecognized labels and intermediate local variables are outside this check. Confirm actual units with the project owner before changing any conversion.

The `quality_propagation` warnings (99187–99192) follow Java samples from acquisition through local assignments and arithmetic to decisions and recognized tag writes. Codes 99066–99068 still describe individual accesses. For example, `int n = Input.getIntValue(); if (Input.isDataQualityGood()) Output.write(n);` checks the live tag after capturing the value used by the write. Read the sample inside the successful branch and define the fallback explicitly.

The offline analysis tracks one representative origin per local across reachable branches within a script. It recognizes explicit Float and Double nonfinite constants and simple checks such as `Float.isNaN(x)`. Complex expressions, ternaries, dynamic indexes, loop-carried values, custom functions and transfers between scripts have limited or no coverage. Warnings describe possible paths and cannot establish the quality or freshness of live PLC data.

The `multitarget_integrity` warnings (99193–99199) compare selected targets during whole-project validation. A single selected HMI has no peers. Duplicate IP checks require explicit static configuration. A common equipment point requires a resolved Modbus TCP IPv4 address, port, unit ID, scan-group binding and normalized address. IEC and numeric notation remain separate. Local aliases and ambiguous bindings are skipped. Bit zero and the containing register are distinct.

Scale and alarm comparisons require matching variable paths and types. An identity scale is equivalent to unscaled data. Alarm comparisons require both alarms enabled and matching scales. Each group includes counts and up to three examples. Separate networks, alternative deployments and intentional differences in operator responsibilities can explain these findings. The checks use project metadata only.

### Regression checks

Run `cargo test --offline --locked -p vijeo-vdz --lib validator::regression` to compare the feedback and structured reports. The tests always check the bundled seed and also inspect local VDZ files in the reference corpus, laboratory and installed example directories when available. They compare MCP diagnostic multiplicity by target, severity and code, check the rendered message count, and repeat feedback validation to detect unstable output. Native Designer diagnostics have different coverage in the two reports.

The full `cargo test --offline --locked -p vijeo-vdz --lib` suite includes paired cases for blocked controls, unreachable writes, grouped quality guards, feedback polling and compiled scalar writes. Unsupported Java and ternary expressions retain the conservative lexical conflict check. A stable report alone cannot establish the absence of false positives. Inspect project-specific intent before dismissing warnings.

The checker compares tokens without executing scripts. It preserves quoted text and escapes, ignores comments and formatting, and recognizes common ScriptEngine translations such as `Sys` to `CgpSystem`, `TagDB` paths, implicit index zero and the loop watchdog wrapper. Different spellings of equivalent Java may still be flagged. This check cannot establish runtime equivalence. CArchive touch rows store only source text and have no compiled string to compare.

### Variable storage and CSV compatibility

The type reader checks each 4003 record in sequence, including its description, properties and member order. It checks variable type references and stored member IDs. A structure may omit member records. The MCP refuses to rebuild a sparse instance during a schema change because synthesizing the missing records could overwrite inherited settings.

When creating equipment with one scan group, the MCP stores the equipment name for CSV display and keeps the internal group name in DeviceList. Either name selects the same group when unambiguous. Additional groups keep their own names. Integer variables use integral limits and REAL variables use floating-point limits. Enabled scaling requires `raw_max > raw_min`. Existing projects are checked on request and changes require an explicit edit.

The offline editors check names on creation and rename. Both kinds of names start with a letter and allow up to 32 UTF-16 code units. Resource names accept letters and digits. Language names also allow underscores after the first letter. Language descriptions allow up to 255 UTF-16 code units. An incomplete language table raises 99006 because the checks can only cover the decoded blocks.

The checks for variable insertions use the selected target's variable table. Designer still needs to resolve complex expressions, array elements and structured members. The integer trigger check protects against silent changes during native export. For example, `High` and `2147483648` exported as 0 and `1.25` exported as 1 in Designer 6.3.1.32. Values that convert exactly such as `1e2` are allowed, provided their integer values remain unique.

Designer can build a project with missing style entries and still show an empty panel. The offline writer registers native styles when inserting switches, lamps, data displays and lists. It also supports the default meter and bar graph styles. When copying these widgets between projects, it resolves styles in the source and registers the corresponding data in the destination. Existing broken references require review. The validator cannot reconstruct the original design from a missing key.

### Local Designer regression test

Use `python scripts/test-vijeo-types.py --debug --build` to create 153 structures on disposable copies, reopen them, change the definitions of types 255 through 257, then build and inspect the native VXML.

Use `python scripts/test-vijeo-scaling.py --debug --import-csv` with the local McpCarpetas reference fixture to compare six numeric types, scan group names and scaling limits against Designer's Import Variables. Omit `--import-csv` for offline checks. Neither script transfers a project to hardware.

The offline CSV importer checks the 32-character variable name limit and rejects non-increasing raw ranges before skipping existing rows. CSV replacement assigns fresh BOOL alarm message IDs and omits the initial value for an internal BOOL set to Off. Numeric records retain the type-specific defaults written by Designer.

To compare a single-target project with Designer, import a CSV with unique variable names into a copy of the same source and save the result. For an update, choose replacement in Designer. Set the three paths below to your local fixtures. The test imports in memory, checks each complete 4005 record including IDs and property order, and compares referenced alarm messages and fonts. The order of independent tables and the surrounding VDZ archive can vary between saves.

```powershell
$env:VIJEO_CSV_SOURCE = 'C:\lab\source.vdz'
$env:VIJEO_CSV_INPUT = 'C:\lab\variables.csv'
$env:VIJEO_CSV_DESIGNER = 'C:\lab\designer.vdz'
cargo test --locked -p vijeo-vdz --lib csv_matches_designer -- --ignored --nocapture
```

Run `python scripts/test-vijeo-editor.py` to test resource and language edits, translation imports and batch rollback using the offline MCP. The script checks that rejected edits leave the source unchanged and create no output file. Add `--build` to compile the valid fixture with Designer and check its blink modes and integer values in a native VXML export.

On Windows, build the MCP and run `python scripts/test-vijeo-lab.py --build` (add `--debug` for a debug build). The script checks the bundled seed's SHA-256 and writes a new copy under `target/lab-*`. It uses internal variables only. It runs both offline validators, Designer Build All and a native VXML export. It verifies the two panels, seven objects, labels, touch actions and bindings. Use `--gauges` for two additional objects.

With `--designer`, choose Start Device Simulation on Target1. Press TOGGLE once, ADD 1 twice, NEXT and BACK. The lamp should still show ON and the display should read 2. Exit the simulator, then press Enter in the terminal to close only the test copy. The script never downloads to a device. The VXML check cannot confirm how a panel looks in Runtime.

To check captured simulation output separately, use `python scripts/test-vijeo-lab.py --check-generated <Build/Projects/Target1>` on the lab output. This reads Panel1.java and Panel2.java and requires actual widget construction. Variable references alone are insufficient.

The offline writer binds both the ID and name when creating a summary, explicitly assigning its group or copying it between projects. It preserves unrelated existing discrepancies for review. Validation can stop earlier if the shared NameServer has duplicate IDs. These checks do not measure runtime memory use or verify equipment behavior.

## Performance, MCP Protocol, and Safety

- **Caching and low latency**: lazy loading with disk cache (`%LOCALAPPDATA%\vijeo-mcp`) for `TargetInfo` and `Toolchest`; in-memory `SwxCache` keyed by `(path, mtime, size)` for `.vdz`/`.SwxCF`; native `vijeo-script-x86.exe` bridge in `< 1 ms` warm and persistent XSD worker in `~10 ms`.
- **Full MCP protocol (`rmcp` 3.16)**: typed JSON `outputSchema` on all 87 structured tools (opt-out via `--no-output-schemas`), readable `title` on all 93 tools, `notifications/progress` and cooperative cancellation on heavy offline and build operations, structured `{code, message, hint}` errors with *"Did you mean...?"* suggestions, pagination/filters, 6 MCP Resources (with `Annotations` and `resources/subscribe`), 2 Resource Templates, 5 typed MCP Prompts (`#[prompt_router]`), and `completion/complete`.
- **Protection of real projects**: never opens or saves inside `Vijeo-Manager` (except its own temporary folders `MCP_TMP_<pid>_<n>`), the installation directory, or `--protect` paths. There are no HMI download tools.
- **Atomic writes with verification**: all offline mutators (`vdz_project_new`, `vdz_batch`, `target_config_set`, `target_migrate`, `vdz_target_lifecycle`, `vdz_driver_edit`, `vdz_equipment_*`, `vdz_scangroup_edit`, `vdz_plc_dialog_table`, `vdz_variable_edit`, `variables_import`, `vdz_alarm_group_edit`, `panel_*`, `vdz_panel_*`, `vdz_popup_window_edit`, `vdz_language_edit`, `vdz_action_edit`, `vdz_scripts`, `vdz_security_user_edit`, `vdz_recipes_edit`, `vdz_datalogging_edit`, `vdz_resource_edit`, `vdz_data_files`, `vdz_function_keys`, `vdz_peripherals`) write to a unique temp file `<dest>.mcp-tmp-<pid>-<n>`, verify the full roundtrip before atomically renaming, and reject destinations currently open via `project_open`.
- **Clean shutdown**: on `stdin` EOF or `Ctrl+C`, closes all Vijeo instances without saving and terminates child workers with no orphan processes left behind.

---

## Architecture and Building

The workspace is split into 7 Rust crates:

- `crates/vijeo-core` — domain models, capabilities, errors, suggestions, and backend traits.
- `crates/vijeo-dat` — `.dat` catalog reader/writer.
- `crates/vijeo-vdz` — pure offline `.vdz`/`.SwxCF` binary engine (seed project creation, variables, panels, all 25 widget classes, actions, subsystems, resources, peripherals, validation, SVG/PNG rendering, diff, and docs; zero Win32/`vijeo-ui` dependencies). See [VDZ_FORMAT.md](VDZ_FORMAT.md) for the complete `.vdz` / `.SwxCF` binary format specification.
- `crates/vijeo-ui` — Win32/OLE automation, persistent STA clipboard, and process management.
- `crates/vijeo-backend-vd63` — Vijeo-Designer 6.x driver (verified for 6.3, parameterized via `Vd6xProfile`/`UiProfile` and `Vd6xFactory` for future 6.2/6.4 profiles), UI automation, caching/orchestration, and offline fallback.
- `crates/vijeo-script-x86` — native 32-bit COM bridge (`i686-pc-windows-msvc`) that loads `ScriptEngine.dll` directly from the selected installation's `Vijeo-Frame` directory (`DllGetClassObject`, with `CoCreateInstance` fallback).
- `crates/vijeo-mcp` — MCP server (`rmcp` 3.16), CLI (`--profile`, `--no-output-schemas`, `--doctor`, `--bench`, `--version`, `check`), MCP Resources/Templates, Completions, and typed MCP Prompts (decoupled from concrete backends except in `main.rs::registry()`).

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
