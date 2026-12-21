# Changelog

## 1.2.0

MCP protocol upgrade (`rmcp` 3.16.0) and `TagDatabase` binary parser fix for Vijeo 6.2 SP9 & 6.3.

- **TagDatabase `ty = 0x12` fix**: correctly parses and round-trips variable-length alarm action blobs (properties `0x0E`/`0x0F`, `u32 count | count × (u32 key, u32 len, [u8; len])`) in `Services/TagDatabase`, fixing parsing of Vijeo 6.2 and 6.3 projects containing alarms with attached actions (e.g. `F1` → popup help panels).
- **Upgraded `rmcp` to `3.16.0`** (including stdio large-response buffer reclamation).
- **Tool `outputSchema` & titles**: fixed `outputSchema` generation on all 87 typed structured tools (plus `vdz_panel_render`), added human-readable `title` to all 93 tools, and added `--no-output-schemas` for token-constrained clients.
- **Cooperative cancellation & progress**: extended `notifications/progress` and `ctx.ct.cancelled()` handling across heavy offline tools (`vdz_overview`, `vdz_diff`, `vdz_doc_export`, `vdz_panel_render`, `vdz_panel_import`, `panel_edit`, `panel_insert`, `vdz_variable_edit`, `vdz_cross_references`, `vdz_scripts`, `script_lint`, `vdz_action_edit`, `vdz_subsystems`, `target_config_set`, `target_migrate`, and offline analyzers).
- **Live MCP Resources, Templates, Subscriptions & Completions**: added `Annotations` (`audience`, `priority`), live JSON resources (`vijeo://status`, `vijeo://installations`, `vijeo://catalog/families`), URI templates (`vijeo://catalog/models/{family}`, `vijeo://catalog/drivers/{query}`), `resources/subscribe` with `notifications/resources/updated` on runtime version switch, `completion/complete` support, cursor validation via `reject_cursor`, and typed `#[prompt_router]` prompts.

## 1.1.0

Multi-version Vijeo-Designer 6.2 SP9 & 6.3 support and modular architecture.

- Added full Vijeo-Designer 6.2 SP9 (`6.2.9.36`) support alongside 6.3, including 32-bit `vijeo-script-x86.exe` COM bridge and runtime version switching via `vijeo_select_version` (`notifications/tools/list_changed`).
- Split `ConfigOps` into 6 domain traits and modularized `vijeo-backend-vd63` offline operations and `vijeo-mcp` tool routers into domain modules.

## 1.0.0

Initial release for Vijeo-Designer 6.3 on Windows (precompiled Windows x64/x86 release zip + SHA-256 and source archive).

- Create and edit projects offline with the embedded starter project.
- Inspect targets, variables, alarms, panels, actions and device configuration.
- Validate projects, preview panels and simulate scripts offline.
- Use the optional native script compiler and Designer integration for final checks.

See [README.md](README.md) for build instructions and the first project walkthrough.
