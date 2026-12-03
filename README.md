# vijeo-mcp

[![Release](https://img.shields.io/github/v/release/jcostasuarez/vijeo-mcp?label=release)](https://github.com/jcostasuarez/vijeo-mcp/releases/latest)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-0078D6)](#requirements)
[![Language](https://img.shields.io/badge/Rust-100%25%20native-DEA584)](#architecture-and-building)
[![MCP](https://img.shields.io/badge/MCP-83%20tools%20%7C%2066%20offline%20%7C%2019%20compact-2ea44f)](#tool-catalog)

A **Model Context Protocol (MCP)** server over `stdio`, written in pure Rust (`rmcp` 3.12), to inspect, validate, render, edit, and build **Vijeo-Designer 6.3** projects from any AI agent.

### What It Offers

- **Offline-first in milliseconds (even without Vijeo installed)**: reads, validates, and edits `.vdz` / `.SwxCF` files directly in memory (variables, BOOL and numeric alarms, UDTs, indirects, base/popup/master panels, widgets including `TrendGraph`, actions, scripts, communications, security, recipes, and data logging) **without opening `Vijeo-Frame.exe` or touching the clipboard**; if Vijeo-Designer is not installed, it automatically starts in pure offline mode.
- **Script compilation in `< 1 ms`**: includes the native 32-bit COM bridge `vijeo-script-x86.exe` against `ScriptEngine.dll` (no PowerShell or C#/.NET).
- **Atomic transactions (`vdz_batch`)**: chains multiple edits on the same `.SwxCF` in memory, validates with `vdz_validate`, and writes the `.vdz` once (clean rollback on any error).
- **Visual SVG/PNG preview, Executive Overview, Diff, and Documentation**: inspects a project in 1 call (`vdz_overview`), renders panels to SVG in `< 10 ms` and to **PNG** with multimodal preview (`include_image: true` / `save_png`) detecting overlaps (`vdz_panel_render`), compares two `.vdz` files (`vdz_diff`), and exports technical documentation in Markdown (`vdz_doc_export`).
- **Online automation when needed**: drives `Vijeo-Frame.exe` (without a COM API) for `Build All`, new projects/targets, Toolchest parts, and `.vxml` export.

---

## Quick Start

### 1. Download the Release

Download **`vijeo-mcp-1.8.0.zip`** from [Releases](https://github.com/jcostasuarez/vijeo-mcp/releases/latest) and extract it to a fixed directory (for example `C:\tools\vijeo-mcp\`).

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
# Full mode (83 tools: offline + Vijeo-Frame automation)
claude mcp add vijeo -- C:\tools\vijeo-mcp\vijeo-mcp.exe

# Offline-only mode (66 tools, lower schema token consumption)
claude mcp add vijeo -- C:\tools\vijeo-mcp\vijeo-mcp.exe --profile offline

# Compact mode (19 essential tools: vdz_overview, vdz_batch, project_validate_offline, vdz_panel_render, reads...)
claude mcp add vijeo -- C:\tools\vijeo-mcp\vijeo-mcp.exe --profile compact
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

> Add `"--profile", "offline"` (or `"--offline-only"`) if you only work on `.vdz` files without opening Vijeo-Frame, or `"--profile", "compact"` to expose only the 19 core tools.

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
        { "kind": "bar_graph", "name": "BG_Level", "x": 40, "y": 40, "width": 60, "height": 220, "variable": "TankLevel", "min": 0, "max": 100 }
      ]
    }
  ]
}
```

---

## Command-Line Options

| Option | Description |
|---|---|
| `--profile <full\|offline\|compact>` | Exposed tool profile: `full` (**83**), `offline` (**66**), or `compact` (**19** essential tools) |
| `--offline-only` | Compatibility alias for `--profile offline` (hides the 17 online UI tools) |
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

- **Windows** (x64). For offline tools on `.vdz`/`.SwxCF` (`vdz_*`, `target_config*`, `panel_*` with `path`, etc.), **Vijeo-Designer does not need to be installed**: if no installation is detected, the server automatically starts in pure offline mode.
- **Vijeo-Designer 6.3** (`6.3.0.103` verified, with `TargetInfo`, `HMI IO`, and `ScriptEngine.dll`) and an interactive desktop session only for script compilation with `ScriptEngine.dll`, installation catalogs, and online tools that launch `Vijeo-Frame.exe`.
- Only for `project_export_xml`: registry key `HKLM\SOFTWARE\WOW6432Node\Schneider Electric\Vijeo-Designer63\Vijeo-Frame\Options\SupportsXMLImportExport = 1` (DWORD). No offline tool (`vdz_*`, `script_lint`, `variable_lookup`) requires this key or `Export Project`.

---

## Tool Catalog

> **83 tools** in full mode (`--profile full`) · **66 tools** with `--profile offline` / `--offline-only` · **19 tools** with `--profile compact` · **3 MCP Resources** (`vijeo://guide/offline-tools`, `vijeo://guide/variables-and-scripts`, `vijeo://guide/panels-and-ui`) · **5 MCP Prompts** (`audit_project`, `create_hmi_screen`, `clone_equipment_and_variables`, `document_project`, `review_alarms`).
>
> Unified tools accept **`path`** (offline on `.vdz`, preferred) or **`project`** (open project in Vijeo-Frame; on reads pass `sync_from_ui: true` only if you edited manually in the Vijeo window).

### Executive Overview, Batching, Validation, Diff, and Documentation

| Tool | Mode | What It Does |
|---|---|---|
| `vdz_overview` | `path` / `project` | One-call project executive summary: target/model/resolution/ETH1-ETH2 network, variable, equipment, panel, action, and subsystem counts |
| `vdz_batch` | Offline | Atomic multi-step in-memory transaction (17 operation types) with `validate_after` and automatic rollback |
| `vdz_validate` | `path` / `project` | Pre-build static validator in `< 1 s`: broken links (`4310`), empty smart objects (`4336`), dangling `PanelID`s (`2010`), network/ETH2 (`1125`/`1126`/`1331`), variable rules (`1110`/`2003`), and scripts |
| `vdz_diff` | Offline | Semantic comparison between two `.vdz`/`.SwxCF` files (targets, I/O, variables, alarms, panels, objects, actions, and scripts; `summary_only: true` for a quick summary) |
| `vdz_doc_export` | `path` / `project` | Generates complete technical documentation in Markdown (communications, variables, alarms, panels, actions, and cross-references), with optional `save_to` |

### Variables, Alarms, and Cross-References

| Tool | Mode | What It Does |
|---|---|---|
| `vdz_variable_list` | `path` / `project` | Lists variables with filters (`folder`, `data_type`, `has_alarm`, `include_system`, `include_elements`) and pagination (`limit`/`offset`) |
| `variable_lookup` | `path` / `project` | Checks existence, type, and address of a variable without exporting `.vxml` |
| `vdz_variable_edit` | Offline | Batch CRUD: variables (`add`, `set`, `clone`, `delete`, `rename`, `move`), folders, UDTs (`add_data_type`), structures (`add_structure_variable`), indirects (`add_indirect`, `set_indirect_template`), alarm groups (`add_alarm_group`, `rename_alarm_group`), BOOL and **numeric** alarms (`lolo`/`lo`/`hi`/`hihi`/`deadband`/`target`/`minor`/`major`), `retentive`, `sharing`, `input_range`, and `data_scaling` |
| `variables_import` | `path` / `project` | Bulk import from CSV (`csv`, `csv_text`) or a `variables` list (offline directly into `.vdz` or online via Vijeo) |
| `variables_generate_csv` | Offline / `project` | Generates a Vijeo Export/Import format CSV while validating reserved words |
| `vdz_cross_references` | `path` / `project` | Usage map per variable, unused variables (`only_unused`), and broken links (`only_broken`), with pagination |

### Panels, Widgets, and SVG/PNG Rendering

| Tool | Mode | What It Does |
|---|---|---|
| `vdz_panel_list` | `path` / `project` | Lists base panels (with `BP:\Folder\Panel` folders), master panels, and popups with `PanelID`/`WindowID` and object count |
| `vdz_panel_objects` | `path` / `project` | Inspects objects on **base, popup, or master** panels directly from `.SwxCF` (including `BarGraph`, `Meter`, `Arc`, `Polyline`, `Polygon`, `Image`, `NativeList`, `TrendGraph`, and `SmartObject`), with `kind`/`text` filters and `limit`/`offset` pagination |
| `vdz_panel_render` | `path` / `project` | Renders any panel to **SVG 1.1** in `< 10 ms` and to **PNG** (`save_png` or `include_image: true` as `ContentBlock::image` for multimodal visual inspection), detecting out-of-bounds or overlapping objects (`layout_issues`), with optional `save_svg` |
| `panel_create`, `panel_rename`, `panel_delete` | `path` / `project` | Creates (base or popup via `kind`), renames, or deletes panels (offline on `.vdz` or via Navigator in Vijeo-Frame) |
| `vdz_panel_clone`, `vdz_panel_folder_create`, `vdz_panel_folder_rename` | Offline | Clones base, master, or popup panels (`group`, `panel_id`, `master_panel_id`, isolated `LangManagerData`, `empty: true` for base), creates nested panel folders, or renames/repairs folders across Base, Master, and Popup groups |
| `panel_edit`, `panel_insert` | `path` / `project` | Edits (`remap_panel_ids` on `Switch` and `TouchAnimation`, `set_master_panel`, texts across languages, colors, actions, animations, interlocks/visibility, `AlarmSummary`/`SmartObject` alarm groups) and inserts objects on **base, master, or popup** panels (offline directly on `.SwxCF` with `path`, or online via OLE clipboard with `project`). Supports `group`, `return_objects`, and `defer_save` |

### Actions and Scripts

| Tool | Mode | What It Does |
|---|---|---|
| `vdz_action_list`, `vdz_panel_report` | `path` / `project` | Reads global and panel actions directly from `ActionsManagerStream` (`vdz_action_list` supports `limit`/`offset` pagination) |
| `vdz_action_edit` | Offline | Creates, updates, or deletes global and panel actions (`OnOpen`, `OnClose`, `WhileOpen`, periodic, conditional, etc.), resolving OIDs and compiling scripts via `vijeo-script-x86.exe` |
| `script_lint` | `path` / `project` / text | Rust linter + real compilation against `ScriptEngine.dll` (supports `Sys`, `Sound`, `LPopupWindow`, `LAlarmGroup`, `LAlarm`, `LRecipe`, `TextFile`, `LPanel`, etc.) |

### Communications, I/O, and Subsystems

| Tool | Mode | What It Does |
|---|---|---|
| `target_config` | `path` / `project` | Download settings (ETH1/ETH2), drivers, equipment, and `scan_group_details` (`scan_rate_ms`, `data_sharing`) |
| `target_config_set` | Offline | Edits ETH1/ETH2, `DriverConfig`, Modbus TCP/serial equipment (`ProtocolConfig`), and target properties/renaming/`initial_panel_id` |
| `vdz_equipment_add`, `vdz_equipment_remove`, `vdz_scangroup_edit` | Offline | Adds/clones (`clone_from`) or removes Modbus TCP equipment under existing drivers (with automatic scan group registration in `TagDatabase` and heterogeneous Modbus profile guard) and edits/renames scan groups |
| `vdz_subsystems` | `path` / `project` | Reads security (groups, users, policy), recipes, and data logging (`section`: `all`/`security`/`recipes`/`data_logging`) |
| `vdz_security_user_edit` | Offline | Adds, edits, and deletes users and groups (`add_group`, `remove_group`, automatic initialization in projects without a user DB) with Vijeo 6.3-compatible hashes |
| `vdz_recipes_edit` | Offline | Adds, edits, and deletes recipes, renames groups, and creates new recipe groups with ingredients (`add_group`, even from scratch) |
| `vdz_datalogging_edit` | Offline | Adds, edits, and deletes data logging groups and schedules |

### Status, Catalogs, and Utilities

| Tool | What It Does |
|---|---|
| `vijeo_installations`, `vijeo_status` | Detected installations, capabilities, open instances, and orphaned temporary folders |
| `catalog_list_models`, `catalog_list_families`, `catalog_list_drivers` | Installed HMI and driver catalogs (lazy-loaded with disk cache) |
| `toolchest_list` | Libraries and cached indexed search of Toolchest parts |
| `vdz_copy`, `vdz_rename`, `vdz_delete` | Copies, renames, or sends `.vdz` files to the Recycle Bin without opening Vijeo |
| `xml_validate`, `data_convert` | Validates `.vxml` against `public.xsd` (persistent worker) and converts `.rcp`/`.dat` ↔ CSV with `DataConverter.exe` |

<details>
<summary><strong>Online Vijeo-Frame tools (17 tools — hidden with <code>--offline-only</code>)</strong></summary>

| Tool | What It Does |
|---|---|
| `project_new`, `project_open`, `project_info`, `project_save`, `project_close`, `project_rename`, `project_show_in_vijeo` | Full lifecycle for open projects in visible `Vijeo-Frame.exe` instances (on temporary copies) |
| `target_list`, `target_add`, `target_rename`, `target_delete` | Target management in an open project |
| `project_build`, `target_build`, `project_messages` | `Build All` with structured Feedback Zone diagnostics (`include_output: true` for raw log). Accepts `project` or `path` |
| `project_export_xml` | Exports `<project>.vxml` and images (requires `SupportsXMLImportExport=1`) |
| `project_goto` | Opens a base, master/model, or popup panel (`group`) in the Vijeo-Frame window |
| `equipment_add` | Adds equipment/drivers (Modbus TCP/RTU, XWAY, Siemens, Rockwell…) via the New Driver wizard |

</details>

---

## Performance, MCP Protocol, and Safety

- **Caching and low latency**: lazy loading with disk cache (`%LOCALAPPDATA%\vijeo-mcp`) for `TargetInfo` and `Toolchest`; in-memory `SwxCache` keyed by `(path, mtime, size)` for `.vdz`/`.SwxCF`; native `vijeo-script-x86.exe` bridge in `< 1 ms` warm and persistent XSD worker in `~10 ms`.
- **Full MCP protocol**: `notifications/progress` on long operations when the client sends `progressToken`, cooperative cancellation, structured `{code, message, hint}` errors with *"Did you mean...?"* suggestions, pagination/filters, 3 MCP Resources, and 5 MCP Prompts.
- **Protection of real projects**: never opens or saves inside `Vijeo-Manager` (except its own temporary folders `MCP_TMP_<pid>_<n>`), the installation directory, or `--protect` paths. There are no HMI download tools.
- **Atomic writes with verification**: all offline mutations (`vdz_batch`, `target_config_set`, `vdz_equipment_*`, `vdz_scangroup_edit`, `vdz_variable_edit`, `variables_import`, `panel_*`, `vdz_action_edit`, `vdz_security_user_edit`, `vdz_recipes_edit`, `vdz_datalogging_edit`) write to a unique temp file `<dest>.mcp-tmp-<pid>-<n>`, verify the full roundtrip before atomically renaming, and reject destinations currently open via `project_open`.
- **Clean shutdown**: on `stdin` EOF or `Ctrl+C`, closes all Vijeo instances without saving and terminates child workers with no orphan processes left behind.

---

## Architecture and Building

The workspace is split into 7 Rust crates:

- `crates/vijeo-core` — domain models, capabilities, errors, suggestions, and backend traits.
- `crates/vijeo-dat` — `.dat` catalog reader/writer.
- `crates/vijeo-vdz` — pure offline `.vdz`/`.SwxCF` binary engine (variables, panels, widgets, actions, subsystems, validation, SVG/PNG rendering, diff, and docs; zero Win32/`vijeo-ui` dependencies).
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
