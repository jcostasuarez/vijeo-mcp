# Changelog

All notable changes to `vijeo-mcp` are documented in this file.

## [2.1.0] - 2026-12-04

### Offline-First Default Profile, Instant Project Creation & Complete Agent Guides
- **Offline `.vdz` project creation (`vdz_project_new`)**: creates clean Vijeo-Designer 6.3 `.vdz` projects from scratch in milliseconds from an embedded 6.1 KB seed archive (`crates/vijeo-vdz/assets/seed_project.vdz`), supporting custom `project_name`, `target_name`, hardware `model` (resolved via `TargetInfo` or explicit `family`/`width`/`height` without Vijeo installed), `ip_address`/`subnet_mask`, `description`, protected-directory guards, and `overwrite` checks.
- **New default `--profile offline-build` (75 tools)**: exposes all **73 offline tools** plus **`project_build`** and **`project_show_in_vijeo`**, hiding the 15 legacy UI-editing tools by default so AI agents stay offline-first and reserve `Vijeo-Frame.exe` for final compilation and display. Keeps `--profile offline` / `--offline-only` (73 tools), `--profile compact` (20 essential offline tools, now including `vdz_project_new`), and `--profile full` (all 90 tools).
- **Updated MCP Resources & `README.md` catalog**: refreshed all 3 embedded guides (`vijeo://guide/offline-tools`, `vijeo://guide/variables-and-scripts`, `vijeo://guide/panels-and-ui`), server `INSTRUCTIONS`, and the full `README.md` Tool Catalog across all 90 tools.

## [2.0.0] - 2026-12-03

### Complete Offline Vijeo-Designer 6.3 Suite — P2 Wave (89 tools full / 72 offline / 19 compact)
- **Advanced Recipes CRUD (`vdz_recipes_edit`, `vdz_subsystems`, `vdz_batch`)**: adds `delete_group`, ingredient CRUD on existing groups (`add_ingredient`, `remove_ingredient`, `edit_ingredient` keeping recipe rows synchronized), `edit_group` (`send_mode`, `access_rights`, `group_type`, `recipe_control_id`, `id`, `label`), and `edit_manager` (`project_identifier`, `download_to`), enriching `vdz_subsystems(recipes)` with full metadata.
- **Native Actions & Target-Wide Script Tools (`vdz_action_edit`, `vdz_scripts`, `vdz_batch`)**: decodes and edits structured non-script `CNativeAction` operations (`Bit*`, `Word*`, `String*`, `ChangePanel`, `OpenPopup`/`ClosePopup`, `PlaySound`/`StopSound`, `SetLanguage`, `SetSystemLanguage`, `Login`/`Logout`, `Delay`, `Beep`, `Decision`, `AlarmSummary*`, etc.) with automatic panel `StatusFlags` synchronization, fixes 6 stale opcode checks in `validator/rules/hmi.rs`, and adds `vdz_scripts` (`list`, `validate`, `recompile`) across all target scripts.
- **Offline `ResourceLibrary` CRUD (`vdz_resource_edit`, `vdz_subsystems`, `vdz_batch`)**: full lossless codec and CRUD for `TextResource`, `ColorResource`, and `ImageResource` (including PNG/JPG/BMP disk import into `BitmapManager`), interoperable with `NativeList` (`message_display` / `image_display`).
- **Offline Toolchest Browser, Inspector & Insertion (`vdz_toolchest`, `panel_insert` `toolchest_part`, `vdz_batch`)**: browses and inspects all 4,481 installed Vijeo-Designer 6.3 `TCParts.tcp` Toolchest parts offline and inserts 4,470 / 4,481 parts (99.75%) directly into `.SwxCF` — including `SOManagerData` SmartObjects with variable `bindings`, automatic v2 → v15 `Image Library` upgrades, `Switches`, and `Lamps`.
- **Offline `DataFiles`, Physical `FunctionKeys`/`IlluminatedSwitch` & Target Peripherals (`vdz_data_files`, `vdz_function_keys`, `vdz_peripherals`, `vdz_batch`)**: manages `DataFiles` (Sound/Text/Video synced to `DataFilesBackup/T_<N>/` with automatic UTF-16LE+BOM normalization for `.txt`), edits `TargetFunctionKeys` and `IlluminatedSwitch` lamps/actions, reads and edits `MainDocumentData` (Backlight saver/timeout/alarm backlight, TimeZone/DST, USB Keyboard/Mouse), `EmailManager`, `Printer`, and lists `FormsAndGroups`.

## [1.8.0] - 2026-12-03

### P1 Offline Capabilities Suite (83 tools full / 66 offline / 19 compact)
- **Advanced graphics & layout editing (`panel_edit`, `panel_insert`, `vdz_batch`)**: adds Z-order operations (`bring_to_front`, `send_to_back`, `move_forward`, `move_backward`), on-disk `group` / `ungroup` (`GUID_GROUP` v9), extended `set_properties` (`text_align`/`h_align`/`v_align`, `line_width`, `line_style`, `TouchAnimation` actions & scripts on shapes and images), and offline `NativeList` creation (`message_display` / `image_display`).
- **Complete AlarmGroup inspection, edit & delete (`vdz_alarm_group_edit`, `vdz_subsystems`, `vdz_batch`)**: decodes and edits `CAlarmGroup` v5 (`new_name`, `description`/label, `history_records`, `log_records`, `alarm_behavior`, `save_to_file`, `data_location`, `save_to_subfolder`, `auto_increment`, `alarm_data_sharing`, `alarm_dynamic_enabled`, `alarm_update_dynamic_text`), adds safe `delete` with `force` variable unbinding, and exposes the `alarms` section in `vdz_subsystems`.
- **Multi-driver I/O, Driver/ScanGroup CRUD & PLC Dialog Table (`vdz_equipment_add`, `vdz_scangroup_edit`, `vdz_driver_edit`, `vdz_plc_dialog_table`, `vdz_batch`)**: extends equipment cloning/creation beyond Modbus TCP (Modbus RTU/SIO, SoMachine/OMS, and generic driver cloning with `config_overrides`), adds `ScanGroup` `add`/`delete`, adds `Driver` `delete` and cross-VDZ `import`, and implements full binary read/edit of `PLCDialogTable` across all 35 Vijeo 6.3 dialog functions.
- **UDT edit/delete, in-place variable retype & CSV export (`vdz_variable_edit`, `vdz_variable_export_csv`, `vdz_batch`)**: adds `edit_data_type` (rename UDT, add/remove/rename/retype members while syncing instances, `NameServer`, and block `4008`), `delete_data_type`, in-place `retype` (`BOOL`/`INT`/`DINT`/`UINT`/`UDINT`/`REAL`/`STRING` preserving OID and references), and direct `.vdz` → CSV export compatible with `variables_import` round-trip.
- **Offline Target Lifecycle & secondary `PrimaryTarget/Document` settings (`vdz_target_lifecycle`, `target_config`, `target_config_set`, `vdz_batch`)**: implements multi-target `list`, deep `clone` (with optional model migration, remapped IDs/GUIDs/`NameServer`/`TagDatabase`, and `DataFilesBackup/T_<N>` copy), and `delete`, plus `secondary` target settings (`eth1`/`eth2` DHCP/DNS, DataLocations, SRAM flush rate, window control flags, `vjda_port`, `remote_save_password`).

## [1.7.0] - 2026-12-03

### P0 Offline Capabilities Suite (78 tools full / 61 offline / 19 compact)
- **Panel properties, Master Panel creation, and folder management (`vdz_panel_props_edit`, `vdz_panel_move`, `vdz_panel_folder_delete`, `panel_create` `kind: "master"`)**: edits `WindowObject` properties (`back_color`, `description`, `security_group`, `publish_to_webgate`, `panel_id`), creates offline Master Panels, moves panels between folders while preserving `PanelID`, and deletes empty folders across Base/Master/Popup trees.
- **Complete Security privileges, target flags, and PasswordPolicy (`vdz_security_user_edit`, `vdz_subsystems`, `VD2105` validator fix)**: reads and edits `SecurityGroup` privileges (`level`, `download_security`, `data_manager_security`, `webgate_security`, `new_name`), target-level security flags (`secured_object_display`, `webgate_security`, `data_manager_security`, `download_security`), and full `PasswordPolicy` (`tail[0..38]`), resolving the `VD2105` validator mismatch.
- **Extended Target Properties (`target_config` & `target_config_set` `extended`)**: decodes and edits 22 verified `PrimaryTarget/Document` settings covering WebServer/WebGate (`web_server_enabled`, `web_server_port`, `file_browser_enabled`, `webgate_enabled`, `webgate_initial_panel_id`, `webgate_inactivity_timeout_min`), Remote Display / Vijeo Design'Air (`remote_display_enabled`, `remote_view_only`, `target_discovery_enabled`), DataSharing (`data_sharing_enabled`, `data_sharing_port`), Download/Network (`download_method`, `include_editor_project`, `preserve_generated_data`, `set_ip_at_runtime`, `allow_ftp_at_runtime`, `target_host_name`), and Runtime/Startup (`buzzer_enabled`, `startup_delay_seconds`, `code_project_integrity_enabled`, `to_configuration`, `control_time_slice`).
- **Offline image import from disk & cross-VDZ copy (`panel_insert` `image_path`/`from_vdz`, `vdz_panel_import`)**: imports PNG/JPG/BMP images from disk into `BitmapManager` as managed `Image` widgets (`GUID_IMAGE` v15), copies widgets across `.vdz` projects with automatic `LangManagerData`/font/bitmap/variable remapping, and imports complete base/popup panels from another `.vdz`.
- **Offline Language Management & batch translations (`vdz_language_list`, `vdz_language_edit`)**: lists languages and string tables, adds/removes/renames languages, sets initial/active language and per-language default fonts, and exports/imports translations in batch.
- **Full `vdz_batch` parity**: all new and extended operations (`panel_props_edit`, `panel_move`, `panel_folder_delete`, `panel_import`, `languages`, plus extended `security_users`, `config`, `panel_create`, `panel_insert`) are available inside atomic `vdz_batch` transactions.

## [1.6.0] - 2026-12-02

### Full Offline HMI Migration & Resolution Adaptation (72 tools full / 55 offline / 19 compact)
- **Offline target hardware model migration (`target_migrate` & `vdz_batch` → `target_migrate`)**: migrates a target's hardware family, model, screen resolution (`WxH`), modular `CDisplayUnitIndex` (e.g. `Model_HMIG3U:HMIDT642` ↔ non-modular `Model_HMIGTO2310`), and `CTargetColorMode` (24-bit ↔ 64K colors) directly in `PrimaryTarget/Document` with exact structural EOF round-trip verification and preflight capability/diagnostic diffing (`capability_changes`, `new_diagnostics`, `resolved_diagnostics`).
- **Offline popup window geometry & style editing (`vdz_popup_window_edit` & `vdz_batch` → `popup_window_edit`)**: decodes and edits `PageListProperties` (`width`, `height`, `top`, `left`, `mode` `Persistent`/`PanelOnly`, `always_on_top`, `window_style` `None`/`FrameOnly`/`FrameWithTitleBar`, `lock_out_base_panel`, `description`). `vdz_panel_list` now exposes `window_width`/`window_height`, and `vdz_panel_render` automatically renders popup panels at their true window dimensions.
- **Offline security logout & target security configuration (`vdz_security_user_edit` `op: "set_config"` & `vdz_batch` → `security_users`)**: decodes and edits `SecurityManagerStream` (`target_security_enabled`, `mode` `group`/`level`, `inactivity_timeout_enabled`/`minutes`, `secured_panel_action`/`secured_panel_id`, `unsecured_panel_action`/`unsecured_panel_id`, `secured_object_action`/`secured_object_panel_id`), surfaces `security.config` in `vdz_subsystems`, and checks dangling security logout panel references in `panel_delete`.
- **Custom Welcome Screen & Time Management (`target_config`, `target_config_set`, `vdz_batch` → `config`)**: reads and edits `welcome_screen_enabled`, `welcome_screen_file`, `welcome_screen_source_path` (enforces JPEG `.jpg`/`.jpeg` to prevent Vijeo Error 2591 and automatically bundles the image into `DataFilesBackup/T_<N>/Splash.jpg` inside the `.vdz` archive), `time_management_enabled`, `time_management_type` (`PLCDialogTable`/`ManualConfiguration`/`SNTP`), `auto_start_time_enabled`/`seconds`, and `sntp_server` (`Document` version `>= 0x4F`).
- **Font inspection, editing, and rendering (`vdz_panel_objects`, `panel_edit` `set_properties`, `vdz_panel_render`)**: surfaces `font=...` summaries and edits `font`, `font_type`, `font_face`, `font_size`/`font_height`, `font_width`, `font_style`, and `font_bold` on `Text`, `Switch`, `Lamp`, `DataDisplay`, `BarGraph`, `Meter`, and `AlarmSummary` (both `LangManagerData` offline and inline clipboard), and renders on-disk `Text` widgets with their resolved fonts.
- **Proportional panel & group scaling (`panel_edit` `op: "scale"` & `vdz_batch`)**: scales an object or an entire panel by `(scale_x, scale_y)` relative to `(origin_x, origin_y)`, recursively scaling children inside groups and refitting group bounds, with optional proportional font scaling (`scale_fonts: true`).

## [1.5.0] - 2026-11-30

### Offline I/O Equipment Renaming, Scan Rate Modes, and TagDB Sync
- **Offline I/O equipment renaming (`target_config_set` & `vdz_batch`)**: added `equipment[].new_name` on `target_config_set` and `VdzBatchStep::EquipmentRename` (`step: "equipment_rename"`) on `vdz_batch`, atomically updating `ProtocolList`, `/Services/NameServer` (`ns_equipment_group`), and `/Services/TagDatabase` block `4010` scan-group display names (`<old>` → `<new>` and `<old>.<sg>` → `<new>.<sg>`). Validates identifiers, target-wide uniqueness, multi-equipment swaps/chains, and warns if any script references the old equipment name (`LProtocol`).
- **All 4 Vijeo-Designer 6.3 scan rate modes (`ScanRateMode`)**: added `fast` (50 ms), `medium` (250 ms), `slow` (1000 ms), and `user_defined` (`MM:SS` in `00:02..=60:00`, default `00:05`) across `target_config` (`scan_mode`, `scan_interval`, `scan_rate_display`), `target_config_set`, `vdz_scangroup_edit` (now targetable directly by `equipment`), `vdz_equipment_add`, `vdz_batch`, and offline I/O validation.
- **Safer `vdz_equipment_remove`**: refuses removing equipment still referenced by variables (preventing Error 1110) and cleans up `/Services/TagDatabase` block `4010` entries alongside `ProtocolList` and `/Services/NameServer`.

### Numeric Display Formatting & In-Place Widget Variable Rebinding
- **Numeric display format inspection & editing (`vdz_panel_objects`, `panel_edit`)**:
  - `vdz_panel_objects` / `panel_objects` now surface `numeric=<Type>/<Format> whole=<W> decimals=<D>` (plus non-default flags `zero_suppress=false`, `display_zero=false`, `digit_grouping=true`) and `length=<N>` in priority `strings` for `DataDisplay` (`NumericDisplay`/`StringDisplay`) and `ValueAnimation` (`Text`).
  - `panel_edit` (`set_properties`, offline and online) now edits `data_type` (`integer`/`float`, recompiling `variable` expressions between `getIntValue`/`getFloatValue` on type changes), `format` (`dec`/`hex`/`oct`/`bin` for Integer; `fixed`/`auto`/`scientific` for Float), `whole_digits` (`1..=32`), `decimal_digits` (`0..=15`), `zero_suppress`, `display_zero`, `digit_grouping`, `round_off`, and `display_length` (`1..=300`) on `DataDisplay` and `ValueAnimation`.
- **Direct in-place variable rebinding (`panel_edit` `set_properties`)**: added structured in-place `variable` rebinding (plus `bit0..bit4`, `channel_1..channel_8`, `min`/`max`, `input_enable`, `buzzer`, `input_status`) across `NativeList`, `DataDisplay`, `Lamp`/`NStateLamp`, `BarGraph`, `Meter`, `TrendGraph`, and `ValueAnimation`, preserving layout, styles, and resource lists while syncing OIDs and `StatusFlags`.

### Popup Window Renaming
- **Multi-panel, 0-panel, and unnamed/corrupt popup window renaming (`panel_rename`)**: `panel_rename` with `kind: "popup"` now resolves and renames popup windows by decoded name, `W<id>`, `UniqueNameK`, or `""` both offline and online while preserving window/panel IDs.

## [1.4.0] - 2026-11-30

### Offline Panel Cloning, Multi-Language Integrity, and Folder/Popup Lifecycle
- **Isolated `LangManagerData` string IDs on panel clones (`vdz_panel_clone`)**: `screens::clone_panel_into_dir` now clones all on-disk `string_id` entries across `Text` (v10 and v11), `Switch`, `Lamp`, `DataDisplay`, `BarGraph`, `Meter`, `AlarmSummary`, and `SmartObject` widgets into independent `LangManagerData` entries in a single batch and verifies a strict round-trip before writing, preventing edits or deletions on cloned panels from mutating or emptying texts on source panels.
- **Multi-language `LangTable` and offline text editing fixes**: preserved null-BSTR (`0x00000000`) vs. empty-BSTR encoding, per-language `CLanguageFont`s, and sparse multi-language entries across `LangTable::{clone_entry, has, set, remove}`; updated `set_text_offline` and `replace_offline` to match and update each language independently instead of overwriting secondary languages with language 0; fixed `LangManagerData` dirty tracking so non-text replacements do not rewrite unchanged language tables.
- **Fixed popup folder corruption & exposed `vdz_panel_folder_rename`**: fixed `clone_popup_panel` hardcoding `is_folder = false` (which overwrote bytes `+0x42..0x46` inside folder UTF-16 names in `WindowEditorProperties`), added defensive `Folder*` guards, and exposed **`vdz_panel_folder_rename`** (plus `VdzBatchStep::PanelFolderRename`) to rename or repair Base, Master, and Popup folders offline (matching by decoded name or CFB storage name such as `Folder0`) while keeping `/Services/NameServer` in sync.
- **Offline `panel_create` for `kind: "popup"`**: implemented binary-verified offline Popup Window creation (`PopupWindowsProperties`, `PopupWindows`, `PageListProperties` v6, `WindowEditorProperties`, `NsTree::add_panel_group`, and initial `Panel0` with `PanelID >= 10001`), wired across `VdzPanelCreateRequest`, `VdzBatchStep::PanelCreate`, and `panel_create` (now **70 tools** full / **53** offline / **19** compact).

### Offline Alarm Banners, Alarm Summaries, Interlocks, Message Displays, and Image Touch Actions
- **Offline `SmartObject` Alarm Banners & `AlarmSummary` editing**:
  - Resolved and edited `PropValue::AlarmGroup` (`ptype=0x15`, storing `NameServer` `name_id`) across `vdz_panel_objects`, `SetProperties`, and `Replace` (both on-disk and clipboard).
  - Fixed `AlarmSummary` binary parser for real-world widgets with custom `AlarmButton` footers (`footer_head[10] + u32 button_count + AlarmButton* + footer_tail[12]`) and added `set_alarm_group` / `replace_alarm_group`.
- **Structured interlock, visibility, and condition expressions**:
  - Added recursive-descent condition compiler and structured `SetProperties` / `Replace` support across `Switch`, `DataDisplay`, `NativeList`, and `ValueAnimation` (`interlock`, `visibility`, `lamp`, `monitor`, `buzzer`), atomically keeping `raw`, `compiled`, `compiled2`, and variable OIDs in sync (with overlap protection when `new.contains(old)`).
  - Surfaced `interlock=`, `visibility=`, `alarm_group=`, `touch=`, and `action=` summaries in `vdz_panel_objects` (protected from `MAX_STRINGS` truncation) so `text` filtering matches panel/popup IDs like `P10031` and expressions like `HMI_Local_SET == 3`.
- **Message Display (`NativeList`) & Image/Shape `TouchAnimation`**:
  - Rewrote `NativeList` parser/writer per `NativeList.dll` for both on-disk (`save_flags == 0`) and clipboard (`save_flags & 1 != 0`, `Image`/`Color`/`Text` library order), supporting `MessageDisplay` and `ImageDisplay` plus all 4 `CExpression`s (`variable`, `visibility`, `blink`, `interlock`), and wired `NativeList` OID resolution into `resolve_node_links` so replacing variables clears stale source OIDs from `usage::scan`.
  - Added full `TouchAnimation` (`Touch.ocx`, v4–v12) parser/writer and wired it into `PanelEditOp::RemapPanelIds` (both offline and online clipboard), `resolve_node_links`, and `actions::collect_panel_refs` so `Image` and shape popup/panel navigation (`PopupPanel`, `ChangePanel`) is inspected, validated, and remapped alongside `Switch` actions.
  - Fixed `Node::edit_strings` to update animation extension `u32 byte_len` headers on length-changing string edits and added MFC `CString >= 255`-char decoding/encoding.

### Online Popup and Master Panel Support
- **Online `project_goto`, `panel_edit`, and `panel_insert` for Base, Master/Model, and Popup panels**: removed the Base-Panels-only restriction in `panel_ui.rs` and `navigator.rs`; added `PanelGroup` (`Base`, `Master`, `Popup`) with localized Vijeo 6.3 Navigator labels, multi-level `Window › [Folder...] › Panel` traversal, corrupt-folder `PanelID` subtree fallback, all 3 Navigator clipboard formats, MDI window title matching with active-panel tracking, and `group` parameter wiring on online `project_goto`, `panel_edit`, and `panel_insert`.

### Script Compiler, Equipment Creation, and Release Packaging
- **`write(boolean)` support in Vijeo script compiler (`vijeo-script-x86` & `script_compile.ps1`)**: added the missing `"write=(Z)V"` overload from `CgpTag.class` to `TAG_METHODS` / `TagMethods`, fixing spurious Error `8017` rejections on valid Vijeo Designer scripts calling `var.write(boolExpr)`.
- **Safe Modbus TCP equipment cloning (`vdz_equipment_add` & `vdz_batch`)**:
  - Added canonical `ProtocolProfile` comparison (`protocol_config_profile`) masking per-device `(ip, port, unit_id)` while preserving transport, secondary IP, frame length, IEC syntax, word/byte order, extra Modbus flags, version, and binary `iec_address_mode` tail.
  - `add_equipment_offline` now refuses ambiguous omission of `clone_from` when existing equipment under the driver have differing Modbus protocol profiles (listing each distinct profile and template equipment), surfaces `cloned_from` and scan-rate mismatch warnings in notes, and exposes `clone_from` on `VdzBatchStep::EquipmentAdd`.
- **Release script (`scripts/release.ps1`)**: now also syncs the freshly built `i686` `vijeo-script-x86.exe` into `target\release\vijeo-script-x86.exe` (with rename-if-in-use lock guard) so MCP clients pointed at `target\release\vijeo-mcp.exe` never load a stale bridge binary.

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
