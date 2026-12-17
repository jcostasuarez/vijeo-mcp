use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ModelRef {
    pub internal_name: String,
    /// Commercial name.
    pub name: String,
    pub display: Option<String>,
}

/// HMI family (`Targets.xml`).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct FamilyInfo {
    pub internal_name: String,
    pub name: String,
    pub default_model: Option<String>,
    pub model_count: usize,
}

/// HMI model from the catalog (`Models_*.xml`).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ModelInfo {
    /// Internal code used by COM (`Model_HMIS5T`).
    pub internal_name: String,
    /// Commercial name (`HMIS5T(HMIS65/S85)`).
    pub name: String,
    /// Canonical value to create the target with the default display unit.
    pub hmi_type: String,
    pub family: String,
    pub family_name: Option<String>,
    /// Available display units for modular models (HMIGTU…).
    pub display_units: Vec<String>,
    pub default_display: Option<String>,
    pub screen_width: Option<u32>,
    pub screen_height: Option<u32>,
    pub target_os: Option<String>,
    pub download_types: Vec<String>,
    /// Has a `<SoMachine>` block (usable in Machine Expert projects).
    pub somachine: bool,
    /// Has a second Ethernet port (ETH2) in addition to the download port (`DualEthernetSupported`: HMIG2U, HMIG3U, HMIG3X).
    pub dual_ethernet: bool,
    /// License mask required by the model.
    pub required_key: u64,
    /// Whether it can be created via the Vijeo wizard: result from `--probe-models` (`probe`) or, if not probed,
    /// the heuristic (active family and standard license).
    pub creatable: bool,
    /// Result of `--probe-models` for this model, if probed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe: Option<ProbeOutcome>,
}

/// Result of live-creating a target for a model (`vijeo-mcp --probe-models`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProbeOutcome {
    /// Vijeo created the target with that model and display unit.
    Created,
    /// The wizard does not offer it, Vijeo creates a different model, or rejects it with a warning.
    Rejected,
    /// The probe failed for another reason (timeout, Vijeo crash): inconclusive about the model.
    Failed,
}

/// Live probe of a model.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ModelProbe {
    pub internal_name: String,
    /// Value requested from the wizard (default display unit for modular models).
    pub hmi_type: String,
    pub outcome: ProbeOutcome,
    /// Reason for rejection or failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ModelProbeReport {
    /// Cache file where the result was stored (loaded by the MCP on startup).
    pub cache: PathBuf,
    pub probed: Vec<ModelProbe>,
    /// Models that were skipped, with reason (disabled family: not offered by the wizard).
    pub skipped: Vec<String>,
    pub duration_ms: u64,
}

/// How the user specifies an HMI model.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ModelSelector {
    /// Internal code (`Model_HMIS5T`), commercial name (`HMIGTO5310`), or full `hmi_type`
    /// (`Model_HMIG3U:HMIDT351 (800x480)`). Case-insensitive.
    pub model: String,
    /// Display unit for modular models (HMIGTU/GTUX): exact name or prefix (`HMIDT351`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
}

/// Result of resolving a [`ModelSelector`] against the catalog.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ResolvedModel {
    pub model: ModelInfo,
    /// Exact value to pass to `NewTarget`.
    pub hmi_type: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ModelFilter {
    /// Family (internal or commercial name, case-insensitive).
    #[serde(default)]
    pub family: Option<String>,
    /// Only creatable models.
    #[serde(default)]
    pub creatable: Option<bool>,
    /// Text to search across internal code, commercial name, or display units.
    #[serde(default)]
    pub text: Option<String>,
}

/// Installed communication driver (`HMI IO\<id>_PDL.dll`).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct DriverInfo {
    /// Filename without `_PDL.dll` (`Schneider_Modbus_TCP`).
    pub id: String,
    pub file: String,
    /// Manufacturer inferred from the filename prefix.
    pub manufacturer: String,
    /// Protocol inferred from the remainder of the filename (`Modbus TCP`).
    pub protocol: String,
    /// `ethernet` / `serial` / `usb` / `fieldbus`, if indicated by the name.
    pub transport: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DriverFilter {
    /// Manufacturer (case-insensitive substring).
    #[serde(default)]
    pub manufacturer: Option<String>,
    /// ethernet / serial / usb / fieldbus.
    #[serde(default)]
    pub transport: Option<String>,
    /// Text to search across id, manufacturer, or protocol.
    #[serde(default)]
    pub text: Option<String>,
}
