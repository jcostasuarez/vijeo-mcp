# Changelog

All notable changes to `vijeo-mcp` are documented in this file.

## [1.3.0] - 2026-11-30

### Multi-Version Readiness (Vijeo-Designer 6.2 / 6.3 / 6.4+)
- **Version-agnostic `vijeo-mcp` layer**: decoupled `vijeo-mcp` (MCP server, `--doctor`, `--bench`, and `check`) from `vijeo-backend-vd63` except for backend registration in `main.rs::registry()`. Moved `diff_build_results` (`DiagnosticItem`, `DiagnosticDiff`) into `vijeo-core`, added `Backend::clear_caches()`, `BackendFactory::supports_offline()` / `create_offline()`, `BackendRegistry::create_offline()`, and `--vijeo-version` support in `vijeo-mcp check`.
- **Direct per-installation `ScriptEngine.dll` loading (`vijeo-script-x86`)**: passes `VIJEO_MCP_FRAME_DIR` from `vijeo-vdz::script` and loads `<frame_dir>\ScriptEngine.dll` directly in-process via `LoadLibraryExW` (`LOAD_WITH_ALTERED_SEARCH_PATH`) + `DllGetClassObject` + `IClassFactory::CreateInstance` (with automatic fallback to `CoCreateInstance`), preventing global COM registry collisions when multiple Vijeo versions are installed side by side.
- **Parameterized 6.x backend and UI profiles (`Vd6xProfile`, `UiProfile`, `Vd6xFactory`)**: extracted all `Main.ENU` menu command IDs, dialog/wizard control IDs, Navigator labels, and wizard model overrides into `profile.rs` (`VD63_PROFILE` / `VD63_UI_PROFILE`) so future `6.2` and `6.4` backends can reuse the driver by overriding only version deltas. Recognizes `6.2` and `6.4+` installations as `Support::Compatible` with safe read-only capabilities enabled and unverified UI/write operations gated.
- **`.SwxCF` `/Version` stream decoder and binary schema table (`vijeo_vdz::format`)**: decodes exact `created_version` and `saved_version` from root `/Version` (verified on real `6.2.2.244` and `6.3.0.103` projects), surfaces them in `vdz_overview`, and centralizes expected VD 6.3 class versions in `VD63_SCHEMA`.

### English Localization
- Translated codebase comments, error messages, diagnostics, CLI help, MCP descriptions, prompts, resources, scripts, README, and CHANGELOG to English.

## [1.2.1] - 2026-11-29

### CI and Release Packaging
- **Offline tests tolerant of environments without local corpus (`GitHub Actions`)**: added `if !path.is_file() { return; }` guards in 15 corpus tests (`parity_oracle`, `actions`, `swx`, `vdz_validate`, `validator::audit`, `validator::rules::hmi`) so `CI` and `Release assets` pass without `docs/reference/vd-6.3/corpus/` (ignored in `.gitignore`) and automatically attach `vijeo-mcp-1.2.1.zip` + `.sha256` to the release.

## [1.2.0] - 2026-11-29

### 100% Parity Offline Static Validator and Agent Tools
- **Offline validation engine with `Vijeo-Frame.exe` parity (`project_validate_offline`)**: reproduces the exact Feedback Zone section order and formatting (`Validating Services`, `Target - <T>`, `<T> - HMI`, `<T> - I/O`, summary + F4 hint) in `< 150 ms`, combining static rules (`target`, `tagdb`, `subsystems`, `hmi`, `io`), full `ExprMgr` parser/type-checker (`4310`, `4313`, `4335`, `4340`, `4401`, `8060`–`8080`), model capabilities (`Models_*.dat`), and real script compilation via `vijeo-script-x86.exe`.
- **6 new offline tools for agents** (all available in `--offline-only`):
  - `project_validate_diff`: compares before/after diagnostics between two `.vdz` files (`added`, `resolved`, `unchanged_count`, `regression`).
  - `project_diagnose`: diagnostics with actionable suggestions (Levenshtein, `ExprMgr`, model capabilities, I/O, and security).
  - `project_unused_audit`: fast audit of unused variables, panels, and popups + compact cross-reference map.
  - `target_migrate_check`: simulates migrating a target to another HMI model, reporting capability changes and error/warning delta.
  - `variable_type_impact`: simulates changing a variable's data type, reporting affected expressions and actions.
  - `variable_rename_preview`: previews name validity, collisions, and all references before renaming.
- **Headless CLI subcommand for CI / Git hooks (`vijeo-mcp check`)**: `vijeo-mcp check <path.vdz> [--target <T>] [--format vijeo|json|sarif] [--fail-on-warnings]` with exact Feedback Zone output, `BuildResult` JSON, or valid **SARIF 2.1.0**, and exit codes `0` (OK), `1` (validation failed), and `2` (CLI/IO error).
- **Hardening of existing tools**:
  - `vdz_batch`: `validate_after` / `fail_on_validation_errors` now run the 100% parity validator + `ScriptEngine.dll` with atomic rollback on regressions and return `validation_diff`.
  - `project_build` and `target_build`: opt-in `preflight: true` parameter that validates offline in `< 100 ms` before launching `Vijeo-Frame.exe`.
  - Opt-in `validate: true` with `validation_diff` in `target_config_set`, `vdz_variable_edit`, `panel_edit`, `panel_insert`, and `vdz_action_edit`.
  - Pre-write and pre-clipboard guards: centralized reserved words (`vijeo_core::validate::RESERVED_WORDS`), strict alarm limit ordering (`lolo < lo < hi < hihi`), rejection of IP `0.0.0.0` (`1125`/`1331`) and invalid equipment names, and `ExprMgr` + HMI capability validation (`2061`, `2630`, `2841`, `4340`) in `panel_insert`, `panel_edit`, and `vdz_action_edit`.

### MCP Protocol and Agent Experience
- **Upgraded to `rmcp` 3.12** (from 3.8) and full support for **5 MCP Prompts** (`prompts/list` and `prompts/get`: `audit_project`, `create_hmi_screen`, `clone_equipment_and_variables`, `document_project`, `review_alarms`).
- **Cooperative cancellation**: `blocking_with_progress` listens to `ctx.ct.cancelled()` via `tokio::select!`, returning a `[cancelled]` error and aborting progress forwarding when a call is cancelled.
- **Tool profiles (`--profile full|offline|compact`)**: `--profile compact` exposes the **19 core tools** (including `project_validate_offline` and `project_diagnose`), drastically reducing schema token usage (`--offline-only` remains an alias for `--profile offline`).
- **One-call executive summary (`vdz_overview`)**: returns target/model/resolution/ETH1-ETH2 network, variable/folder/type counts, equipment/scan groups, panel summary, actions, and subsystems (`path` or `project`).
- ***"Did you mean...?"* suggestions**: `vijeo_core::suggest` with Levenshtein distance and substring matching wired into not-found errors for targets, panels, variables, folders, alarm groups, and scan groups, along with `recovery_hint` for `VijeoError::InvalidArgument`.
- **Lower friction for reads and parameters**: `serde` aliases on common parameters (`vdz_path`/`file`, `panel_name`, `edits`), JSON examples in docstrings, `kind`/`text` filters and `limit`/`offset` pagination in `vdz_panel_objects`, `limit`/`offset` in `vdz_action_list`, `summary_only` in `vdz_diff`, and per-step contextualized errors in `vdz_batch`.

### Offline Capabilities and Visual Rendering
- **Visual PNG preview (`vdz_panel_render`)**: pure-Rust SVG → PNG rasterization (`resvg` + system fonts cached with `OnceLock`) with `save_png` and `include_image: true` (returns `ContentBlock::image` `image/png` without duplicating base64 in JSON).
- **Pure offline mode without Vijeo-Designer installed**: if no Vijeo 6.3 installation is detected, `vijeo-mcp` automatically falls back to `Vd63Factory::create_offline`, exposing all offline tools for `.vdz`/`.SwxCF`.
- **Offline binary builders for `TrendGraph`, `AlarmSummary`, and `PanelEditOp::SetMasterPanel`**: `panel_insert` supports `kind: "trend_graph"` (1..=8 channels with OID resolution and `StatusFlags` registration, byte-exact roundtrip) and `kind: "alarm_summary"` (`AlarmSummary` v34 with `alarm_group`, colors, buttons, and titles in `LangManagerData`); `panel_edit` adds `set_master_panel` to link/unlink master panels offline without cloning.
- **Full offline security and recipes from scratch**: `vdz_security_user_edit` adds `add_group`/`remove_group` and automatically initializes security in projects with a short `/Document` (`has_user_db == 0`) or without `SecurityManagerStream`; `vdz_recipes_edit` adds `add_group` to create new recipe groups with `ingredients` even when `/RecipeGroups` does not yet exist.
- **Strongly typed `VdzSubsystemsResult`**: `SecurityReport`, `RecipesReport`, and `DataLoggingReport` moved to `vijeo-core` with full `JsonSchema` instead of `serde_json::Value`.

### Architecture, Repository Hygiene, and Quality
- **Extracted pure offline engine into `crates/vijeo-vdz`**: separated the `.vdz`/`.SwxCF` binary engine (24 modules: variables, panels, widgets, actions, subsystems, validation, SVG/PNG rendering, diff, and docs) into a standalone crate with **zero dependencies on `vijeo-ui` or the `windows` crate**, keeping re-exports in `vijeo-backend-vd63`.
- **Monolith modularization**: clean split preserving 100% of the public API for `panel_ops.rs` (`panel_ops/`), `subsystems.rs` (`subsystems/`), `swx.rs` (`swx/`), and extracted `backend/batch.rs` from `offline_ops.rs`.
- **CLI, CI, and packaging**: new `-V`/`--version` flag, `[profile.release]` (`lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`), `LICENSE` (MIT), `rustfmt.toml`, `tools/README.md`, `.ps1` scripts moved to `crates/vijeo-backend-vd63/scripts/`, `.github/workflows/ci.yml` workflow, and 0 warnings in `cargo clippy --workspace --all-targets -- -D warnings`.

## [1.1.0] - 2026-11-29

### New Offline Capabilities and Workflow Improvements
- **Automatic `vdz_equipment_add` sync with `TagDatabase`**: when adding equipment offline (from either `vdz_equipment_add` or `vdz_batch`), its scan group is automatically registered in block `4010` (`0x4F`) of `TagDatabase`, allowing external variables to be created on that equipment immediately with `vdz_variable_edit`.
- **Advanced panel cloning (`vdz_panel_clone` and `vdz_batch`)**: now supports `group` (`"Base Panels"`, `"Popup Windows"`, `"Master Panels"`), explicit `panel_id` (`PanelID`/`WindowID`), and `master_panel_id` to link cloned base panels to a master panel in `MasterPanelManagerStream`.
- **Offline `PanelID` remapping on buttons (`PanelEditOp::RemapPanelIds`)**: new `remap_panel_ids` operation in `panel_edit` and `vdz_batch` that batch-updates `PanelID` in `ChangePanel`, `PopupOpen`, `PopupOpenCentered`, and `PopupClose` actions across all `Switch` objects on the panel (including those inside groups and `Decision` branches).
- **Offline editable initial panel (`target_config_set`)**: `props.initial_panel_id` updates `InitialPanelID` directly in `PrimaryTarget\Document` (also in `vdz_batch`).
- **Variable cloning (`VariableEdit::Clone`)**: new `clone` operation in `vdz_variable_edit` to clone simple variables while preserving all properties and optionally overriding `scan_group`, `alarm_group`, `description`, and/or `alarm_message`.
- **Offline alarm group creation (`VariableEdit::AddAlarmGroup`)**: new `add_alarm_group` operation in `vdz_variable_edit` and `vdz_batch` that byte-exactly updates `/Services/NameServer`, `/Services/TagDatabase` (`4010`/`0x4D`), `LangManagerData`, `Alarms/AlarmUnitManager`, and `Alarms/AlarmUnits`, allowing variables to be assigned to the newly created group in the same batch.
- **Fixed `vdz_subsystems` for short `/Document` and target-level security**: handles projects without a user database (`0x50`-byte `/Document` with `has_user_db == 0`) and decodes target-level `SecurityManagerStream` groups/users with byte-exact roundtrip.
- **`.gitignore`**: ignores `print/` for local SVG preview galleries.

## [1.0.0] - 2026-11-28

First production-ready stable release of the pure-Rust (0% Java) MCP server for **Vijeo-Designer 6.3**.

### Architecture and Performance
- **Native 32-bit Rust COM compiler (`vijeo-script-x86.exe`)**: replaces the PowerShell/.NET bridge to compile scripts directly against `ScriptEngine.dll` via COM in a persistent worker (~118 ms cold start, `< 1 ms` warm), while keeping automatic fallback to 32-bit PowerShell if the binary is absent.
- **Multi-layer caches (`SwxCache`, `LazyCatalog`, `ToolchestIndex`)**: instant server startup with lazy loading of `TargetInfo` and `Toolchest` backed by `%LOCALAPPDATA%\vijeo-mcp` (automatic invalidation by timestamp/size) and an in-memory LRU cache of `.SwxCF` for consecutive offline reads.
- **Win32 and UI hardening**: performance and reliability improvements in `Vijeo-Frame.exe` automation, safe memory/heap handling, child process binding (`JobObject`) to prevent orphan processes, and atomic writes with full roundtrip verification.

### MCP Protocol and Unified Catalog
- **61 unified tools** (44 in `--offline-only` mode, hiding the 17 that require the `Vijeo-Frame.exe` UI): removed online/offline duplicates, added pagination and filters in `vdz_variable_list` and `vdz_cross_references`, progress reporting (`notifications/progress`), and structured `{code, message, hint}` errors.
- **3 on-demand MCP Resources** (`resources/list` and `resources/read`): `vijeo://guide/offline-tools`, `vijeo://guide/variables-and-scripts`, and `vijeo://guide/panels-and-ui`.

### Offline Editing, Analysis, and Visualization (`.vdz` / `.SwxCF`)
- **`vdz_batch` transactional engine**: opens `.SwxCF` once in memory, chains multiple operations (variables, configuration, panels, objects, actions, I/O, security, recipes, and data logging), optionally validates with `validate_after`, and persists atomically with clean rollback on any failure.
- **Offline SVG rendering (`vdz_panel_render`)**: renders any panel (base, popup, or master) to SVG 1.1 in `< 10 ms` with layout issue detection (`out_of_bounds`, `overlap`).
- **Semantic diff and documentation (`vdz_diff`, `vdz_doc_export`)**: structured diff between two `.vdz`/`.SwxCF` files and complete technical documentation export in Markdown.
- **Numeric/analog alarms**: full support in `vdz_variable_edit` (`lolo`/`lo`/`hi`/`hihi`/`deadband`/`target`/`minor`/`major`, multi-language texts in `LangManagerData`), plus UDTs, structures, and indirect variables.
- **Expanded graphic object catalog**: offline inspection, editing, and insertion of `BarGraph`, `Meter`, `Arc`, `Polyline`, `Polygon`, `Image`, `NativeList`, and `TrendGraph` (alongside buttons, lamps, displays, text, shapes, animations, and smart objects).
- **Offline actions and scripts CRUD (`vdz_action_edit`)**: add, update, and delete global and panel actions directly in `.vdz`, compiling scripts with `vijeo-script-x86.exe`.
- **Offline I/O and scan group management**: `vdz_equipment_add`, `vdz_equipment_remove`, `vdz_scangroup_edit`, and extended network/ETH2/driver editing in `target_config_set`.
- **Offline subsystems CRUD**: read (`vdz_subsystems`) and edit security with 6.3-compatible hashing (`vdz_security_user_edit`), recipes (`vdz_recipes_edit`), and data logging (`vdz_datalogging_edit`).

### CLI and Quality
- **New diagnostic and benchmark modes**: `--doctor` (full check of environment, 32-bit compiler, catalogs, cache, registry, and temp folders) and `--bench <path.vdz>` (reproducible cold vs. warm benchmark of offline operations and `script_lint`), both supporting `--json`.
- **Test coverage**: over 217 automated tests (unit, corpus integration, and MCP server smoke tests) with 0 errors and 0 warnings across the workspace.
