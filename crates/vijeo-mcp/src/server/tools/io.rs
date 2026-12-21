//! I/O Manager tools: drivers, equipment, scan groups, and PLC Dialog Table (offline & online).

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{tool, tool_router, Json};
use vijeo_core::*;

use super::{ops, VijeoServer};
#[tool_router(router = tools_io, vis = "pub(super)")]
impl VijeoServer {
    /// Adds/clones an equipment offline under an existing driver (Modbus TCP, Modbus RTU, SoMachine OMS, or any driver with a template equipment) directly in a `.vdz`, without opening Vijeo. Pass `clone_from` to choose the template equipment, optional `protocol_id`, and `config_overrides` (`{key: value}`) for protocol-specific settings (e.g. `slave_address`, `ip_address`, `port`, `unit_id`). Configure initial scan time via `scan_mode` (`"fast"` 50 ms, `"medium"` 250 ms, `"slow"` 1000 ms, `"user_defined"` with `scan_interval` `MM:SS` in `00:02..=60:00`) or validated `scan_rate_ms`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Add Equipment (Offline)", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_equipment_add(&self, Parameters(p): Parameters<VdzEquipmentAddRequest>) -> Result<Json<VdzEquipmentAddResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_io(), Capability::OfflineIo, b)?.vdz_equipment_add(&p)).await
    }

    /// Removes an equipment from a driver directly in a `.vdz`, without opening Vijeo (refuses if variables still reference its scan groups to avoid Error 1110, and cleans up `TagDatabase`). Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Remove Equipment (Offline)", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_equipment_remove(&self, Parameters(p): Parameters<VdzEquipmentRemoveRequest>) -> Result<Json<VdzEquipmentRemoveResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_io(), Capability::OfflineIo, b)?.vdz_equipment_remove(&p)).await
    }

    /// Edits (`op: "edit"`, default), adds (`op: "add"` with `name` and optional `clone_from`), or deletes (`op: "delete"`) equipment scan groups directly in a `.vdz`. Supports all 4 Vijeo-Designer 6.3 scan-rate modes (`scan_mode`: `"fast"`=50 ms, `"medium"`=250 ms, `"slow"`=1000 ms, `"user_defined"` with `scan_interval` `MM:SS` in `00:02..=60:00` / `2..=3600` s, default `00:05`, or validated `scan_rate_ms`) and renaming via `new_name`. Target by `equipment` directly (omitting `scan_group` when the equipment has a single scan group) or by `scan_group`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Edit Scan Group (Offline)", annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_scangroup_edit(&self, Parameters(p): Parameters<VdzScanGroupEditRequest>) -> Result<Json<VdzScanGroupEditResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_io(), Capability::OfflineIo, b)?.vdz_scangroup_edit(&p)).await
    }

    /// Adds (`op: "add"`, built-in families `modbus_tcp`, `modbus_rtu`, `somachine`), deletes (`op: "delete"`, with optional `force: true` to cascade-remove equipments), or imports (`op: "import"` from another `.vdz`/`.SwxCF` via `from_vdz`, optional `source_target`, `source_driver`, `new_name`, `include_equipments`, `equipment_name_prefix`) an I/O Manager driver directly in a `.vdz`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Edit I/O Driver (Offline)", annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn vdz_driver_edit(&self, Parameters(p): Parameters<VdzDriverEditRequest>) -> Result<Json<VdzDriverEditResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_io(), Capability::OfflineIo, b)?.vdz_driver_edit(&p)).await
    }

    /// Lists (`op: "list"`, default when `equipment` omitted), reads (`op: "read"`, default when `equipment` set without edits), or edits (`op: "edit"`) an equipment's PLC Dialog Table (`enabled`, `start_address`, `read_address`, `cycle_time_ms`, `alarm_group_name`/`alarm_group_id`, `plc_time_format`/`hmi_time_format`, `functions`/`add_functions`/`remove_functions`, `alarm_table_size`, `free_format_print_table_size`) directly in a `.vdz`. Supports `save_as`, `overwrite`, and `dry_run`.
    #[tool(title = "Manage PLC Dialog Table", annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn vdz_plc_dialog_table(&self, Parameters(p): Parameters<VdzPlcDialogTableRequest>) -> Result<Json<VdzPlcDialogTableResult>, CallToolResult> {
        self.blocking(move |b| ops(b.offline_io(), Capability::OfflineIo, b)?.vdz_plc_dialog_table(&p)).await
    }

    /// Adds a communication equipment (PLC, drive, etc.) to a target in an open project: under an existing driver
    /// (by its project name, as shown in target_config) or a new driver (Vijeo's New Driver dialog name), with its
    /// name and, for network equipment such as Modbus TCP, IP and Unit ID. Returns the resulting driver state
    /// (equipment, addresses). Run project_save afterwards.
    #[tool(title = "Add Equipment (Live IDE)", annotations(destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn equipment_add(&self, Parameters(p): Parameters<EquipmentAddRequest>) -> Result<Json<EquipmentAddResult>, CallToolResult> {
        self.blocking(move |b| ops(b.targets(), Capability::EquipmentAdd, b)?.add_equipment(&p)).await
    }
}