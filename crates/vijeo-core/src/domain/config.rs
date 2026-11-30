use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ProjectId;

/// Project configuration read from its `.vdz` (drivers, equipment, and properties of each target).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ProjectConfig {
    /// File it was read from: the `.vdz`, or the `.SwxCF` working copy of an open project
    /// (including changes not yet saved to its `.vdz`).
    pub source: PathBuf,
    /// Whether the open project has unsaved changes not reflected in this result.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unsaved_changes: bool,
    pub targets: Vec<TargetConfig>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct TargetConfig {
    pub name: String,
    /// Internal target storage folder inside the `.SwxCF` (`Target 1`).
    pub storage: String,
    /// Family (`Target_HMIGTO`).
    pub family: Option<String>,
    pub description: Option<String>,
    /// Model stored in the file (`Model_HMIGTO4310`).
    pub model: Option<String>,
    /// `model` with display unit, as in `target_list` (only when the project is open).
    pub hmi_type: Option<String>,
    /// Screen resolution stored in the file (`1024x768`): distinguishes display units within a
    /// model (HMIDT642 / HMIDT651).
    pub resolution: Option<String>,
    pub download: TargetDownload,
    /// Startup splash image (`StartupOptions/SplashFile`).
    pub splash_file: Option<String>,
    /// Remaining unlabeled text values from the target properties, in the order stored.
    pub other_values: Vec<String>,
    pub drivers: Vec<IoDriverConfig>,
}

/// Target download properties (HMI IP address, serial port, etc.).
#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct TargetDownload {
    pub ip_address: Option<String>,
    pub subnet_mask: Option<String>,
    pub default_gateway: Option<String>,
    /// Download path for USB/CF memory (`E:\`).
    pub path: Option<String>,
    pub serial_port: Option<String>,
    pub baud_rate: Option<u32>,
}

/// Communication driver configured in a target's I/O Manager.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct IoDriverConfig {
    /// Driver name in the project (`ModbusTCPIP01`).
    pub name: String,
    pub manufacturer: Option<String>,
    /// Driver identifier (`Schneider_Modbus_PDL_TCP`).
    pub driver_id: Option<String>,
    pub storage: String,
    /// Driver parameters (`BaudRate`, `TimeoutPeriod`…) as stored by Vijeo.
    pub settings: std::collections::BTreeMap<String, String>,
    pub equipment: Vec<IoEquipmentConfig>,
}

/// Scan group of a communication equipment item (`DeviceList` + `<ScanGroup>/DeviceProperties`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ScanGroupInfo {
    /// Scan group name (e.g. `ModbusEquipment01SG01`).
    pub name: String,
    /// OLE storage folder of the scan group (e.g. `ScanGroup1` or `Grupo de escaneo1`).
    pub storage: String,
    /// Scan rate in milliseconds (`DeviceProperties`; 250 = Medium).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan_rate_ms: Option<u32>,
    /// `DataSharing` field (`DeviceProperties`; 0 = Disabled).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_sharing: Option<u32>,
}

/// Equipment (PLC, drive, etc.) under a driver.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct IoEquipmentConfig {
    pub name: String,
    /// Protocol (`Schneider_Modbus_PCL_TCP`).
    pub protocol_id: Option<String>,
    pub storage: String,
    /// Equipment configuration as stored by the driver (`[4]T:0:192.168.1.10:502:255:...`).
    pub address: Option<String>,
    /// First IPv4 address in `address`.
    pub ip_address: Option<String>,
    /// Port number following the IP in `address`.
    pub port: Option<u16>,
    /// Unit ID (Modbus TCP only: the field following the port).
    pub unit_id: Option<u8>,
    pub scan_groups: Vec<String>,
    /// Scan group details (`DeviceList` + `DeviceProperties`: name, storage, `scan_rate_ms`, `data_sharing`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scan_group_details: Vec<ScanGroupInfo>,
}

/// New equipment (PLC, drive, etc.) for `equipment_add`, in a target of an open project.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct EquipmentAddRequest {
    pub project: ProjectId,
    pub target: String,
    /// Driver: either the name of a driver already present on the target (`ModbusTCP`: equipment is added to it) or,
    /// to create a new one, the driver as displayed in Vijeo's New Driver dialog (`Modbus TCP`, `Modbus (RTU)`,
    /// `XWAY TCP/IP`, `SIMATIC S7 Ethernet`…; any unique substring works). A driver already on the target does not
    /// appear in New Driver. If not found, the error lists the drivers Vijeo offers for that manufacturer.
    pub driver: String,
    /// Manufacturer as shown in New Driver (defaults to `Schneider Electric Industries SAS`). Only for a new driver.
    #[serde(default)]
    pub manufacturer: Option<String>,
    /// Equipment type from Vijeo's list (`Modbus Equipment`); defaults to the first entry.
    #[serde(default)]
    pub equipment_type: Option<String>,
    /// Equipment name (defaults to Vijeo's auto-generated name, `ModbusEquipment01`…).
    #[serde(default)]
    pub name: Option<String>,
    /// New driver name (defaults to Vijeo's auto-generated name, `ModbusTCPIP01`…). Only when creating a driver.
    #[serde(default)]
    pub driver_name: Option<String>,
    /// Equipment IPv4 address (network equipment such as Modbus TCP).
    #[serde(default)]
    pub ip_address: Option<String>,
    /// Unit ID (Modbus TCP).
    #[serde(default)]
    pub unit_id: Option<u8>,
}

/// Result of `equipment_add`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct EquipmentAddResult {
    pub target: String,
    /// Whether the driver was newly created (or the equipment was added to an existing one).
    pub created_driver: bool,
    pub equipment: String,
    /// The driver with all its equipment, as it stands in the working copy (matching `target_config`).
    pub driver: IoDriverConfig,
    pub notes: Vec<String>,
}

/// Changes for `target_config_set`. Omitted fields are left unchanged.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct TargetConfigChanges {
    /// HMI address (target download properties).
    #[serde(default)]
    pub download: Option<DownloadChanges>,
    /// Equipment (PLCs, meters, etc.) to modify.
    #[serde(default)]
    pub equipment: Vec<EquipmentChanges>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct DownloadChanges {
    /// HMI IPv4 address (`192.168.1.10`).
    #[serde(default)]
    pub ip_address: Option<String>,
    /// Subnet mask (`255.255.255.0`).
    #[serde(default)]
    pub subnet_mask: Option<String>,
    /// Default gateway (`0.0.0.0` if none).
    #[serde(default)]
    pub default_gateway: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct EquipmentChanges {
    /// Equipment name, as in `target_config` (case-insensitive).
    pub name: String,
    /// Equipment's driver, only needed if two equipment items share the same name.
    #[serde(default)]
    pub driver: Option<String>,
    /// Equipment IPv4 address.
    #[serde(default)]
    pub ip_address: Option<String>,
    /// TCP port (Modbus TCP only).
    #[serde(default)]
    pub port: Option<u16>,
    /// Unit ID (Modbus TCP only, 0–255).
    #[serde(default)]
    pub unit_id: Option<u8>,
}

/// A single value changed by `target_config_set`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ConfigChange {
    /// `download` or `<driver>/<equipment>`.
    pub item: String,
    /// `ip_address`, `subnet_mask`, `default_gateway`, or `address` (the full equipment address string).
    pub field: String,
    pub before: Option<String>,
    pub after: String,
}

/// Result of `target_config_set`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ConfigEditResult {
    /// Written `.vdz` (or the path that would be written with `dry_run`).
    pub path: PathBuf,
    /// Whether the file was written: `false` on `dry_run` or if nothing changed.
    pub written: bool,
    pub changes: Vec<ConfigChange>,
    /// Resulting target configuration (re-read from the written file).
    pub target: TargetConfig,
    /// Offline diagnostic delta (`before` vs `after`) when `validate: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_diff: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- extended target configuration

/// Changes to the second Ethernet port (ETH2) on dual-Ethernet models (HMIG2U, HMIG3U, HMIG3X).
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct Eth2ConfigChanges {
    #[serde(default)]
    pub ip_address: Option<String>,
    #[serde(default)]
    pub subnet_mask: Option<String>,
    #[serde(default)]
    pub default_gateway: Option<String>,
}

/// Changes to target properties (`PrimaryTarget\Document` and renaming in `NameServer`).
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct TargetPropsConfigChanges {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub download_path: Option<String>,
    #[serde(default)]
    pub serial_port: Option<String>,
    #[serde(default)]
    pub baud_rate: Option<u32>,
    #[serde(default)]
    pub new_name: Option<String>,
    /// Target initial panel (`InitialPanelID` in `PrimaryTarget\Document`).
    #[serde(default)]
    pub initial_panel_id: Option<u32>,
}

/// Changes to a driver's `DriverConfig` (`Key=Value`): `Some(v)` sets/adds, `None` removes the key.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct DriverConfigChange {
    pub driver: String,
    pub settings: std::collections::BTreeMap<String, Option<String>>,
}

/// Extended changes to an equipment item's `ProtocolConfig` (extended Modbus TCP, IEC mode, and serial equipment).
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct ExtendedEquipmentConfigChanges {
    pub name: String,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub ip_address: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub unit_id: Option<u8>,
    #[serde(default)]
    pub transport: Option<String>,
    #[serde(default)]
    pub secondary_ip: Option<String>,
    #[serde(default)]
    pub frame_length: Option<u16>,
    #[serde(default)]
    pub uses_iec_syntax: Option<bool>,
    #[serde(default)]
    pub word_order: Option<u8>,
    #[serde(default)]
    pub byte_order: Option<u8>,
    #[serde(default)]
    pub iec_address_mode: Option<i32>,
    #[serde(default)]
    pub slave_address: Option<u8>,
}

/// Extended changes for `target_config_set`: ETH1, ETH2, target properties/rename, `DriverConfig`, and equipment.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct ExtendedTargetConfigChanges {
    #[serde(default)]
    pub download: Option<DownloadChanges>,
    #[serde(default)]
    pub eth2: Option<Eth2ConfigChanges>,
    #[serde(default)]
    pub props: Option<TargetPropsConfigChanges>,
    #[serde(default)]
    pub drivers: Vec<DriverConfigChange>,
    #[serde(default)]
    pub equipment: Vec<ExtendedEquipmentConfigChanges>,
}

// ---------------------------------------------------------------- offline I/O (equipment and scan groups)

/// Request for `vdz_equipment_add`: adds/clones a Modbus TCP equipment item offline under an existing driver in a `.vdz`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzEquipmentAddRequest {
    /// Absolute path of the `.vdz` (offline; must not be open via `project_open`).
    pub path: PathBuf,
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Existing driver name in the target (case-insensitive; `Schneider_Modbus_PDL_TCP` only).
    pub driver: String,
    /// Name of the new equipment (valid and unique in `ProtocolList` and `NameServer`).
    pub name: String,
    /// Existing equipment under the same driver to clone `ProtocolConfig` and `DeviceProperties` from.
    /// Optional when the driver has 0–1 existing equipment or all existing equipment share the exact same Modbus
    /// protocol profile; required when existing equipment under the driver have differing Modbus configurations
    /// (so new equipment never silently inherits the first equipment's settings).
    #[serde(default)]
    pub clone_from: Option<String>,
    /// IPv4 address of the new equipment (Modbus TCP).
    #[serde(default)]
    pub ip_address: Option<String>,
    /// TCP port of the new equipment (Modbus TCP).
    #[serde(default)]
    pub port: Option<u16>,
    /// Unit ID of the new equipment (Modbus TCP, 0–255).
    #[serde(default)]
    pub unit_id: Option<u8>,
    /// Initial scan group name (defaults to `<name>SG01`).
    #[serde(default)]
    pub scan_group_name: Option<String>,
    /// Initial scan rate in ms (`1..=86_400_000`; defaults to the template's rate or 250 ms).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and compute the result only, without writing anything.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_equipment_add`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzEquipmentAddResult {
    /// Written `.vdz` (or the path that would be written with `dry_run`).
    pub path: PathBuf,
    /// `false` on `dry_run`.
    pub written: bool,
    pub target: String,
    pub driver: String,
    pub driver_storage: String,
    pub equipment: IoEquipmentConfig,
    pub scan_group: ScanGroupInfo,
    pub ns_equipment_id: u32,
    pub ns_scan_group_id: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Request for `vdz_equipment_remove`: removes an equipment item offline from a driver in a `.vdz`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzEquipmentRemoveRequest {
    /// Absolute path of the `.vdz` (offline; must not be open via `project_open`).
    pub path: PathBuf,
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Existing driver name in the target (case-insensitive).
    pub driver: String,
    /// Name of the equipment to remove (case-insensitive).
    pub equipment: String,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and compute the result only, without writing anything.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_equipment_remove`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzEquipmentRemoveResult {
    /// Written `.vdz` (or the path that would be written with `dry_run`).
    pub path: PathBuf,
    /// `false` on `dry_run`.
    pub written: bool,
    pub target: String,
    pub driver: String,
    pub equipment: String,
    pub storage: String,
    pub removed_scan_groups: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Request for `vdz_scangroup_edit`: edits `scan_rate_ms` and/or renames a scan group in a `.vdz`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzScanGroupEditRequest {
    /// Absolute path of the `.vdz` (offline; must not be open via `project_open`).
    pub path: PathBuf,
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Driver name (optional if the scan group or equipment is unique in the target).
    #[serde(default)]
    pub driver: Option<String>,
    /// Equipment name (optional if the scan group is unique in the target/driver).
    #[serde(default)]
    pub equipment: Option<String>,
    /// Current scan group name (case-insensitive).
    pub scan_group: String,
    /// New scan group name (updates `DeviceList` and `/Services/NameServer`).
    #[serde(default)]
    pub new_name: Option<String>,
    /// New scan rate in milliseconds (`1..=86_400_000`; updates `DeviceProperties`).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and compute changes only, without writing anything.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_scangroup_edit`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzScanGroupEditResult {
    /// Written `.vdz` (or the path that would be written with `dry_run`).
    pub path: PathBuf,
    /// `false` on `dry_run` or if nothing changed.
    pub written: bool,
    pub target: String,
    pub driver: String,
    pub equipment: String,
    pub scan_group: ScanGroupInfo,
    pub changes: Vec<ConfigChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}
