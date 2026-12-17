use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ProjectId;
use crate::{VijeoError, VijeoResult};

/// Vijeo-Designer 6.3 preset scan rate: `Fast` = 50 ms (`TISIOManagers.dll` `g_scanRateMap`).
pub const SCAN_RATE_FAST_MS: u32 = 50;
/// Vijeo-Designer 6.3 preset scan rate: `Medium` = 250 ms (default).
pub const SCAN_RATE_MEDIUM_MS: u32 = 250;
/// Vijeo-Designer 6.3 preset scan rate: `Slow` = 1000 ms.
pub const SCAN_RATE_SLOW_MS: u32 = 1000;
/// Vijeo-Designer 6.3 default `UserDefined` scan rate: `00:05` = 5000 ms (`0x1388`).
pub const SCAN_RATE_USER_DEFAULT_MS: u32 = 5000;
/// Vijeo-Designer 6.3 minimum `UserDefined` scan rate: `00:02` = 2000 ms (`0x7D0`).
pub const SCAN_RATE_USER_MIN_MS: u32 = 2000;
/// Vijeo-Designer 6.3 maximum `UserDefined` scan rate: `60:00` = 3,600,000 ms (3600 s).
pub const SCAN_RATE_USER_MAX_MS: u32 = 3_600_000;

/// Equipment / scan-group scan rate mode in Vijeo-Designer 6.3 (`TISIOManagers.dll`).
///
/// Binary `DeviceProperties` encodes all 4 modes in a single `u32` millisecond value:
/// - `fast`: 50 ms
/// - `medium`: 250 ms (default)
/// - `slow`: 1000 ms
/// - `user_defined`: `00:02`..=`60:00` (2..=3600 whole seconds = `2000`..=`3_600_000` ms; UI default `00:05` = 5000 ms)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScanRateMode {
    #[serde(alias = "Fast", alias = "FAST")]
    Fast,
    #[serde(alias = "Medium", alias = "MEDIUM")]
    Medium,
    #[serde(alias = "Slow", alias = "SLOW")]
    Slow,
    #[serde(
        alias = "UserDefined",
        alias = "userdefined",
        alias = "user-defined",
        alias = "user defined",
        alias = "User Defined",
        alias = "USER_DEFINED",
        alias = "custom"
    )]
    UserDefined,
}

impl ScanRateMode {
    /// Canonical Vijeo display label (`Fast`, `Medium`, `Slow`, `UserDefined`).
    pub const fn as_vijeo_str(self) -> &'static str {
        match self {
            Self::Fast => "Fast",
            Self::Medium => "Medium",
            Self::Slow => "Slow",
            Self::UserDefined => "UserDefined",
        }
    }

    /// Preset millisecond value, or `None` for `UserDefined`.
    pub const fn preset_ms(self) -> Option<u32> {
        match self {
            Self::Fast => Some(SCAN_RATE_FAST_MS),
            Self::Medium => Some(SCAN_RATE_MEDIUM_MS),
            Self::Slow => Some(SCAN_RATE_SLOW_MS),
            Self::UserDefined => None,
        }
    }
}

/// Returns `true` iff `ms` is a valid Vijeo-Designer 6.3 `DeviceProperties` scan rate:
/// either one of the 3 presets (`50`, `250`, `1000` ms) or a `UserDefined` whole-second
/// interval in `2000..=3_600_000` ms (`00:02`..=`60:00`).
pub const fn is_valid_vijeo_scan_rate_ms(ms: u32) -> bool {
    matches!(ms, SCAN_RATE_FAST_MS | SCAN_RATE_MEDIUM_MS | SCAN_RATE_SLOW_MS)
        || (ms >= SCAN_RATE_USER_MIN_MS && ms <= SCAN_RATE_USER_MAX_MS && ms.is_multiple_of(1000))
}

/// Formats `ms` as `MM:SS` using Vijeo-Designer's exact integer-second formula (`ms / 1000`).
pub fn format_mm_ss(ms: u32) -> String {
    let total_sec = ms / 1000;
    format!("{:02}:{:02}", total_sec / 60, total_sec % 60)
}

/// Classifies a raw `DeviceProperties` `scan_rate_ms` into `(mode, user_defined_mm_ss, is_valid_vijeo)`.
pub fn classify_scan_rate(ms: u32) -> (ScanRateMode, Option<String>, bool) {
    match ms {
        SCAN_RATE_FAST_MS => (ScanRateMode::Fast, None, true),
        SCAN_RATE_MEDIUM_MS => (ScanRateMode::Medium, None, true),
        SCAN_RATE_SLOW_MS => (ScanRateMode::Slow, None, true),
        other => (ScanRateMode::UserDefined, Some(format_mm_ss(other)), is_valid_vijeo_scan_rate_ms(other)),
    }
}

/// Human-readable scan rate description matching Vijeo-Designer's 4 modes.
pub fn format_scan_rate(ms: u32) -> String {
    match classify_scan_rate(ms) {
        (ScanRateMode::Fast, _, _) => "Fast (50 ms)".into(),
        (ScanRateMode::Medium, _, _) => "Medium (250 ms)".into(),
        (ScanRateMode::Slow, _, _) => "Slow (1000 ms)".into(),
        (ScanRateMode::UserDefined, Some(mm_ss), true) => format!("UserDefined ({mm_ss})"),
        (ScanRateMode::UserDefined, None, true) => format!("UserDefined ({})", format_mm_ss(ms)),
        (ScanRateMode::UserDefined, _, false) => format!("UserDefined ({ms} ms, non-standard)"),
    }
}

/// Validates a raw millisecond scan rate against Vijeo-Designer 6.3's 4 supported modes.
pub fn validate_scan_rate_ms(field: &str, ms: u32) -> VijeoResult<u32> {
    if is_valid_vijeo_scan_rate_ms(ms) {
        return Ok(ms);
    }
    Err(VijeoError::invalid(
        field,
        format!(
            "scan rate {ms} ms is not valid in Vijeo-Designer 6.3: use preset fast (50 ms), medium (250 ms), slow (1000 ms), or user_defined in whole seconds 00:02..=60:00 (2000..=3600000 ms, multiples of 1000)"
        ),
    ))
}

/// Parses a `UserDefined` scan rate interval (`"MM:SS"`, `"M:SS"`, `"60:00"`, or plain integer seconds `"2"`..`"3600"`)
/// into milliseconds (`2000..=3_600_000`).
pub fn parse_user_defined_interval(field: &str, raw: &str) -> VijeoResult<u32> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(VijeoError::invalid(field, "empty user-defined scan interval (expected MM:SS in 00:02..=60:00 or seconds 2..=3600)"));
    }
    let total_sec: u32 = if let Some((m_str, s_str)) = s.split_once(':') {
        if s_str.contains(':') {
            return Err(VijeoError::invalid(field, format!("invalid MM:SS interval \"{raw}\" (expected MM:SS in 00:02..=60:00)")));
        }
        let mins: u32 = m_str
            .trim()
            .parse()
            .map_err(|_| VijeoError::invalid(field, format!("invalid minutes in \"{raw}\" (expected MM:SS in 00:02..=60:00)")))?;
        let secs: u32 = s_str
            .trim()
            .parse()
            .map_err(|_| VijeoError::invalid(field, format!("invalid seconds in \"{raw}\" (expected MM:SS in 00:02..=60:00)")))?;
        if secs > 59 || mins > 60 || (mins == 60 && secs > 0) {
            return Err(VijeoError::invalid(
                field,
                format!("interval \"{raw}\" out of range (minutes 0..=59 with seconds 0..=59, or 60:00 max)"),
            ));
        }
        mins * 60 + secs
    } else {
        s.parse::<u32>().map_err(|_| {
            VijeoError::invalid(
                field,
                format!("invalid scan interval \"{raw}\" (expected MM:SS in 00:02..=60:00 or whole seconds 2..=3600)"),
            )
        })?
    };

    if !(2..=3600).contains(&total_sec) {
        return Err(VijeoError::invalid(
            field,
            format!("user-defined scan interval \"{raw}\" ({total_sec} s) out of Vijeo 6.3 range 00:02..=60:00 (2..=3600 s)"),
        ));
    }
    Ok(total_sec * 1000)
}

/// Resolves `(scan_mode, scan_interval, scan_rate_ms)` into a validated Vijeo 6.3 millisecond value.
/// Returns `Ok(None)` if all three inputs are omitted.
pub fn resolve_scan_rate_ms(
    scan_mode: Option<ScanRateMode>,
    scan_interval: Option<&str>,
    scan_rate_ms: Option<u32>,
) -> VijeoResult<Option<u32>> {
    let interval = scan_interval.map(str::trim).filter(|s| !s.is_empty());
    match (scan_mode, interval, scan_rate_ms) {
        (None, None, None) => Ok(None),
        (Some(mode @ (ScanRateMode::Fast | ScanRateMode::Medium | ScanRateMode::Slow)), Some(iv), _) => Err(VijeoError::invalid(
            "scan_interval",
            format!("scan_interval \"{iv}\" is only valid with scan_mode=\"user_defined\" (not \"{}\")", mode.as_vijeo_str()),
        )),
        (Some(mode @ (ScanRateMode::Fast | ScanRateMode::Medium | ScanRateMode::Slow)), None, Some(ms)) => {
            let expected = mode.preset_ms().unwrap();
            if ms != expected {
                return Err(VijeoError::invalid(
                    "scan_rate_ms",
                    format!(
                        "scan_rate_ms ({ms}) conflicts with scan_mode=\"{}\" ({expected} ms)",
                        mode.as_vijeo_str()
                    ),
                ));
            }
            Ok(Some(expected))
        }
        (Some(mode @ (ScanRateMode::Fast | ScanRateMode::Medium | ScanRateMode::Slow)), None, None) => Ok(mode.preset_ms()),
        (Some(ScanRateMode::UserDefined), Some(iv), Some(ms)) => {
            let parsed = parse_user_defined_interval("scan_interval", iv)?;
            if parsed != ms {
                return Err(VijeoError::invalid(
                    "scan_rate_ms",
                    format!("scan_rate_ms ({ms}) conflicts with scan_interval \"{iv}\" ({parsed} ms)"),
                ));
            }
            Ok(Some(parsed))
        }
        (Some(ScanRateMode::UserDefined), Some(iv), None) => Ok(Some(parse_user_defined_interval("scan_interval", iv)?)),
        (Some(ScanRateMode::UserDefined), None, Some(ms)) => {
            if !(SCAN_RATE_USER_MIN_MS..=SCAN_RATE_USER_MAX_MS).contains(&ms) || !ms.is_multiple_of(1000) {
                return Err(VijeoError::invalid(
                    "scan_rate_ms",
                    format!(
                        "user_defined scan_rate_ms ({ms}) must be a multiple of 1000 in 2000..=3600000 ms (00:02..=60:00)"
                    ),
                ));
            }
            Ok(Some(ms))
        }
        (Some(ScanRateMode::UserDefined), None, None) => Ok(Some(SCAN_RATE_USER_DEFAULT_MS)),
        (None, Some(iv), Some(ms)) => {
            let parsed = parse_user_defined_interval("scan_interval", iv)?;
            if parsed != ms {
                return Err(VijeoError::invalid(
                    "scan_rate_ms",
                    format!("scan_rate_ms ({ms}) conflicts with scan_interval \"{iv}\" ({parsed} ms)"),
                ));
            }
            Ok(Some(parsed))
        }
        (None, Some(iv), None) => Ok(Some(parse_user_defined_interval("scan_interval", iv)?)),
        (None, None, Some(ms)) => Ok(Some(validate_scan_rate_ms("scan_rate_ms", ms)?)),
    }
}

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
    /// Custom Welcome Screen and Time Management settings (`PrimaryTarget/Document`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup: Option<TargetStartupConfig>,
    /// Extended target settings (`PrimaryTarget/Document`: runtime/startup, download/network, WebServer/WebGate, remote management, DataSharing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extended: Option<TargetExtendedConfig>,
    /// Secondary target settings (`PrimaryTarget/Document`: DHCP/DNS, DataLocations, SRAM flush rate, low-space notification, Windows control, Design'Air port).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary: Option<TargetSecondaryConfig>,
    /// Remaining unlabeled text values from the target properties, in the order stored.
    pub other_values: Vec<String>,
    pub drivers: Vec<IoDriverConfig>,
}

/// Secondary target properties decoded from `PrimaryTarget/Document` (`version >= 0x45`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TargetSecondaryConfig {
    /// `PrimaryTarget/Document` binary stream version (e.g. `0x53` = 83 in Vijeo-Designer 6.3).
    pub version: u32,
    // DHCP / DNS
    pub eth1_dhcp_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eth1_dhcp_host_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eth1_dns_server: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eth2_dhcp_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eth2_dhcp_host_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eth2_dns_server: Option<String>,
    // DataLocations
    /// `"MainDrive"`, `"SecondaryDrive"`, or `"OptionalDrive"`.
    pub user_application_location: String,
    /// `"MainDrive"`, `"SecondaryDrive"`, or `"OptionalDrive"`.
    pub web_server_files_location: String,
    /// `"SecondaryDrive"`, `"OptionalDrive"`, or `"None"`.
    pub runtime_data_location: String,
    /// Secondary drive path (e.g. `"D:\\"`).
    pub secondary_drive: String,
    /// Optional drive path (e.g. `""` or `"E:\\"`).
    pub optional_drive: String,
    // SRAM / Runtime / WindowsControl / Remote
    pub sram_data_flush_rate_ms: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_space_notification_size: Option<u16>,
    pub discard_queued_writes: bool,
    pub disable_key_control: bool,
    pub hide_mouse_cursor: bool,
    pub runtime_always_on_top: bool,
    /// Vijeo Design'Air port (`version > 0x50`, default `6002`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vjda_port: Option<u16>,
    /// Remote management `SavePassword` flag (`version > 0x46`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_save_password: Option<bool>,
}

/// Extended target properties decoded from `PrimaryTarget/Document` (`version >= 0x45`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TargetExtendedConfig {
    /// `PrimaryTarget/Document` binary stream version (e.g. `0x53` = 83 in Vijeo-Designer 6.3).
    pub version: u32,
    // Runtime / Startup
    pub buzzer_enabled: bool,
    pub startup_delay_seconds: u16,
    pub code_project_integrity_enabled: bool,
    /// Corner/key sequence to enter runtime configuration: `"None"`, `"TopLeftCorner"`, `"2Corner"`, `"TopLeft2Corner"`, `"3Corner"`, `"TopLeft3Corner"`, or `"CtrlAltZ"`.
    pub to_configuration: String,
    /// Control / HMI time slice mode: `"Control Mode"`, `"Balanced Mode"`, or `"HMI Mode"`.
    pub control_time_slice: String,
    // Download / Network
    /// Download method: `"Ethernet"`, `"FileSystem"`, `"Local"`, `"Serial"`, `"USB"`, or `"SelfDownload"`.
    pub download_method: String,
    pub include_editor_project: bool,
    pub preserve_generated_data: bool,
    pub set_ip_at_runtime: bool,
    /// Allow FTP at runtime (present on Document `version >= 0x53`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_ftp_at_runtime: Option<bool>,
    /// Target host name (`None` when disabled or empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_host_name: Option<String>,
    // WebServer / WebGate
    pub web_server_enabled: bool,
    pub web_server_port: u16,
    pub file_browser_enabled: bool,
    pub webgate_enabled: bool,
    pub webgate_initial_panel_id: u32,
    /// WebGate inactivity timeout in minutes (`None` when disabled; `1..=1440` when enabled).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webgate_inactivity_timeout_min: Option<u16>,
    // Remote Management / DataSharing
    pub data_sharing_enabled: bool,
    pub data_sharing_port: u16,
    /// Vijeo Design'Air / Remote Display enabled (present on Document `version > 0x46`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_display_enabled: Option<bool>,
    /// Remote Display view-only mode (present on Document `version > 0x46`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_view_only: Option<bool>,
    /// Target discovery enabled (present on Document `version > 0x46`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_discovery_enabled: Option<bool>,
}

/// Target Custom Welcome Screen and Time Management configuration (`PrimaryTarget/Document`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TargetStartupConfig {
    /// Whether the Custom Welcome Screen is enabled (requires a non-empty `welcome_screen_file`).
    pub welcome_screen_enabled: bool,
    /// Custom Welcome Screen image file name (stored in `DataFilesBackup/T_<N>/<file>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub welcome_screen_file: Option<String>,
    /// Whether Target Time Management is enabled.
    pub time_management_enabled: bool,
    /// Time Management mode: `"PLCDialogTable"`, `"ManualConfiguration"`, or `"SNTP"`.
    pub time_management_type: String,
    /// Whether Auto Start Time delay is enabled.
    pub auto_start_time_enabled: bool,
    /// Auto Start Time delay in seconds (`0..=3600`).
    pub auto_start_time_seconds: i16,
    /// SNTP server host/IP (available on Vijeo >= 6.2 SP5 / Document ver >= `0x4F`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sntp_server: Option<String>,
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
    /// Scan rate mode (`fast` = 50 ms, `medium` = 250 ms, `slow` = 1000 ms, `user_defined` = `00:02`..=`60:00`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_mode: Option<ScanRateMode>,
    /// `MM:SS` interval when `scan_mode == "user_defined"` (e.g. `"00:05"`, `"01:30"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_interval: Option<String>,
    /// Human-readable scan rate summary (e.g. `"Medium (250 ms)"`, `"UserDefined (00:05)"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_rate_display: Option<String>,
    /// Raw scan rate in milliseconds (`DeviceProperties` u32 @ +4; 50=Fast, 250=Medium, 1000=Slow, 2000..=3600000=UserDefined).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan_rate_ms: Option<u32>,
    /// `DataSharing` / extra length field (`DeviceProperties` u32 @ +8; 0 = Disabled).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_sharing: Option<u32>,
}

impl ScanGroupInfo {
    /// Constructs a `ScanGroupInfo` with derived `scan_mode`, `scan_interval`, and `scan_rate_display`.
    pub fn from_raw(name: String, storage: String, scan_rate_ms: Option<u32>, data_sharing: Option<u32>) -> Self {
        let (scan_mode, scan_interval, scan_rate_display) = match scan_rate_ms {
            Some(ms) => {
                let (mode, iv, _) = classify_scan_rate(ms);
                (Some(mode), iv, Some(format_scan_rate(ms)))
            }
            None => (None, None, None),
        };
        Self { name, storage, scan_mode, scan_interval, scan_rate_display, scan_rate_ms, data_sharing }
    }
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
    /// Enable or disable Custom Welcome Screen (`PrimaryTarget\Document`).
    #[serde(default)]
    pub welcome_screen_enabled: Option<bool>,
    /// Custom Welcome Screen image file name (e.g. `"Splash.jpg"` or `""` to clear).
    #[serde(default)]
    pub welcome_screen_file: Option<String>,
    /// Local image file on disk to embed into `DataFilesBackup/T_<N>/<file>` in the `.vdz` archive.
    /// If `welcome_screen_file` is omitted, its file name is used and `welcome_screen_enabled` defaults to `true`.
    #[serde(default)]
    pub welcome_screen_source_path: Option<PathBuf>,
    /// Enable or disable Target Time Management (`PrimaryTarget\Document`).
    #[serde(default)]
    pub time_management_enabled: Option<bool>,
    /// Time Management type: `"PLCDialogTable"`, `"ManualConfiguration"`, or `"SNTP"`.
    #[serde(default)]
    pub time_management_type: Option<String>,
    /// Enable or disable Auto Start Time delay.
    #[serde(default)]
    pub auto_start_time_enabled: Option<bool>,
    /// Auto Start Time delay in seconds (`0..=3600`).
    #[serde(default)]
    pub auto_start_time_seconds: Option<i16>,
    /// SNTP server address (e.g. `"pool.ntp.org"` or IP; requires Document version >= `0x4F`).
    #[serde(default)]
    pub sntp_server: Option<String>,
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
    /// Equipment scan rate mode: `"fast"` (50 ms), `"medium"` (250 ms), `"slow"` (1000 ms), or `"user_defined"` (00:02..=60:00, default `00:05`).
    #[serde(default)]
    pub scan_mode: Option<ScanRateMode>,
    /// User-defined scan interval in `MM:SS` (`00:02`..=`60:00`) or whole seconds (`2`..=`3600`); implies `scan_mode="user_defined"`.
    #[serde(default, alias = "user_defined_interval", alias = "interval")]
    pub scan_interval: Option<String>,
    /// Raw scan rate in ms (`50`, `250`, `1000`, or whole seconds `2000..=3600000`).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
    /// New equipment name (updates `ProtocolList`, `/Services/NameServer`, and `/Services/TagDatabase` block `4010` so bound variables stay linked).
    #[serde(default)]
    pub new_name: Option<String>,
}

/// Requested edits to extended target properties in `PrimaryTarget/Document`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct TargetExtendedConfigChanges {
    // Runtime / Startup
    #[serde(default)]
    pub buzzer_enabled: Option<bool>,
    #[serde(default)]
    pub startup_delay_seconds: Option<u16>,
    #[serde(default)]
    pub code_project_integrity_enabled: Option<bool>,
    /// `"None"`, `"TopLeftCorner"`, `"2Corner"`, `"TopLeft2Corner"`, `"3Corner"`, `"TopLeft3Corner"`, or `"CtrlAltZ"`.
    #[serde(default)]
    pub to_configuration: Option<String>,
    /// `"Control Mode"`, `"Balanced Mode"`, or `"HMI Mode"`.
    #[serde(default)]
    pub control_time_slice: Option<String>,
    // Download / Network
    /// `"Ethernet"`, `"FileSystem"`, `"Local"`, `"Serial"`, `"USB"`, or `"SelfDownload"`.
    #[serde(default)]
    pub download_method: Option<String>,
    #[serde(default)]
    pub include_editor_project: Option<bool>,
    #[serde(default)]
    pub preserve_generated_data: Option<bool>,
    #[serde(default)]
    pub set_ip_at_runtime: Option<bool>,
    /// Requires Document `version >= 0x53`.
    #[serde(default)]
    pub allow_ftp_at_runtime: Option<bool>,
    /// Non-empty enables and sets target host name; empty `""` disables and clears it.
    #[serde(default)]
    pub target_host_name: Option<String>,
    // WebServer / WebGate
    #[serde(default)]
    pub web_server_enabled: Option<bool>,
    /// `1..=65535`.
    #[serde(default)]
    pub web_server_port: Option<u16>,
    #[serde(default)]
    pub file_browser_enabled: Option<bool>,
    #[serde(default)]
    pub webgate_enabled: Option<bool>,
    #[serde(default)]
    pub webgate_initial_panel_id: Option<u32>,
    /// `0` disables WebGate inactivity timeout; `1..=1440` enables it with that many minutes.
    #[serde(default)]
    pub webgate_inactivity_timeout_min: Option<u16>,
    // Remote Management / DataSharing
    #[serde(default)]
    pub data_sharing_enabled: Option<bool>,
    /// `1025..=65535`.
    #[serde(default)]
    pub data_sharing_port: Option<u16>,
    /// Requires Document `version > 0x46`.
    #[serde(default)]
    pub remote_display_enabled: Option<bool>,
    /// Requires Document `version > 0x46`.
    #[serde(default)]
    pub remote_view_only: Option<bool>,
    /// Requires Document `version > 0x46`.
    #[serde(default)]
    pub target_discovery_enabled: Option<bool>,
}

/// Requested edits to secondary target properties in `PrimaryTarget/Document`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct TargetSecondaryConfigChanges {
    // DHCP / DNS
    #[serde(default)]
    pub eth1_dhcp_enabled: Option<bool>,
    #[serde(default)]
    pub eth1_dhcp_host_name: Option<String>,
    /// Non-empty IPv4 enables ETH1 DNS and sets the server; empty `""` disables ETH1 DNS.
    #[serde(default)]
    pub eth1_dns_server: Option<String>,
    /// Requires Document `version > 0x4A`.
    #[serde(default)]
    pub eth2_dhcp_enabled: Option<bool>,
    /// Requires Document `version > 0x4A`.
    #[serde(default)]
    pub eth2_dhcp_host_name: Option<String>,
    /// Requires Document `version > 0x4A`. Non-empty IPv4 enables ETH2 DNS; empty `""` disables it.
    #[serde(default)]
    pub eth2_dns_server: Option<String>,
    // DataLocations
    /// `"MainDrive"` (`0`), `"SecondaryDrive"` (`1`), or `"OptionalDrive"` (`2`).
    #[serde(default)]
    pub user_application_location: Option<String>,
    /// `"MainDrive"` (`0`), `"SecondaryDrive"` (`1`), or `"OptionalDrive"` (`2`).
    #[serde(default)]
    pub web_server_files_location: Option<String>,
    /// `"SecondaryDrive"` (`1`), `"OptionalDrive"` (`2`), or `"None"` (`3`).
    #[serde(default)]
    pub runtime_data_location: Option<String>,
    #[serde(default)]
    pub secondary_drive: Option<String>,
    #[serde(default)]
    pub optional_drive: Option<String>,
    // SRAM / Runtime / WindowsControl / Remote
    #[serde(default)]
    pub sram_data_flush_rate_ms: Option<u16>,
    /// `0` disables low-space notification; `1..=1024` enables it with that size (MB).
    #[serde(default)]
    pub low_space_notification_size: Option<u16>,
    #[serde(default)]
    pub discard_queued_writes: Option<bool>,
    #[serde(default)]
    pub disable_key_control: Option<bool>,
    #[serde(default)]
    pub hide_mouse_cursor: Option<bool>,
    #[serde(default)]
    pub runtime_always_on_top: Option<bool>,
    /// Requires Document `version > 0x50` (`1..=65535`).
    #[serde(default, alias = "design_air_port")]
    pub vjda_port: Option<u16>,
    /// Requires Document `version > 0x46`.
    #[serde(default)]
    pub remote_save_password: Option<bool>,
}

/// Extended changes for `target_config_set`: ETH1, ETH2, target properties/rename, extended runtime/WebGate/remote settings, secondary settings, `DriverConfig`, and equipment.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct ExtendedTargetConfigChanges {
    #[serde(default)]
    pub download: Option<DownloadChanges>,
    #[serde(default)]
    pub eth2: Option<Eth2ConfigChanges>,
    #[serde(default)]
    pub props: Option<TargetPropsConfigChanges>,
    /// Extended target settings (`PrimaryTarget/Document`: buzzer, startup delay, download method, WebServer, WebGate, DataSharing, Remote Display, etc.).
    #[serde(default)]
    pub extended: Option<TargetExtendedConfigChanges>,
    /// Secondary target settings (`PrimaryTarget/Document`: DHCP/DNS, DataLocations, SRAM flush rate, low-space notification, Windows control, Design'Air port).
    #[serde(default)]
    pub secondary: Option<TargetSecondaryConfigChanges>,
    #[serde(default)]
    pub drivers: Vec<DriverConfigChange>,
    #[serde(default)]
    pub equipment: Vec<ExtendedEquipmentConfigChanges>,
}

// ---------------------------------------------------------------- offline I/O (equipment, scan groups, drivers, PLC dialog table)

/// Request for `vdz_equipment_add`: adds/clones an equipment item offline under an existing driver (Modbus TCP, Modbus RTU, SoMachine OMS, or any driver with an existing template equipment) in a `.vdz`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzEquipmentAddRequest {
    /// Absolute path of the `.vdz` (offline; must not be open via `project_open`).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Existing driver name in the target (case-insensitive).
    pub driver: String,
    /// Name of the new equipment (valid and unique in `ProtocolList` and `NameServer`).
    pub name: String,
    /// Existing equipment under the same driver to clone `ProtocolConfig` and `DeviceProperties` from.
    /// Optional when the driver has 0–1 existing equipment or all existing equipment share the exact same
    /// protocol profile; required when existing equipment under the driver have differing configurations.
    #[serde(default)]
    pub clone_from: Option<String>,
    /// Optional explicit protocol ID override (e.g. `Schneider_Modbus_PCL_TCP`, `Schneider_ModBus_PCL_ModBus_SIO`, `Schneider_PCL_OMS_Gateway3`).
    #[serde(default)]
    pub protocol_id: Option<String>,
    /// Protocol-specific configuration overrides (e.g. `ip`/`ip_address`, `port`, `unit_id`, `station`/`slave_address`, `frame`, `iec`, `word_order`, `byte_order`, `plc_name`, `rack`, `slot`, `IECAddressMode`, `RawAddress`, or generic `Key=Value` keys).
    #[serde(default)]
    pub config_overrides: std::collections::BTreeMap<String, String>,
    /// IPv4 address of the new equipment (Modbus TCP / network drivers).
    #[serde(default)]
    pub ip_address: Option<String>,
    /// TCP port of the new equipment (Modbus TCP / network drivers).
    #[serde(default)]
    pub port: Option<u16>,
    /// Unit ID of the new equipment (Modbus TCP, 0–255).
    #[serde(default)]
    pub unit_id: Option<u8>,
    /// Initial scan group name (defaults to `<name>SG01`).
    #[serde(default)]
    pub scan_group_name: Option<String>,
    /// Initial scan rate mode: `"fast"` (50 ms), `"medium"` (250 ms), `"slow"` (1000 ms), or `"user_defined"` (`00:02`..=`60:00`, default `00:05`).
    #[serde(default)]
    pub scan_mode: Option<ScanRateMode>,
    /// User-defined scan interval in `MM:SS` (`00:02`..=`60:00`) or whole seconds (`2`..=`3600`); implies `scan_mode="user_defined"`.
    #[serde(default, alias = "user_defined_interval", alias = "interval")]
    pub scan_interval: Option<String>,
    /// Initial scan rate in ms (`50`, `250`, `1000`, or whole seconds `2000..=3600000`; defaults to the template's rate or 250 ms).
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

/// Operation for `vdz_scangroup_edit` and `VdzBatchStep::ScanGroupEdit`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScanGroupOp {
    /// Edit scan rate and/or rename an existing scan group (default).
    #[default]
    Edit,
    /// Add a new scan group to an equipment item (optionally cloning from `clone_from`).
    Add,
    /// Delete an existing scan group from an equipment item (refuses if last scan group or referenced by variables).
    Delete,
}

/// Request for `vdz_scangroup_edit`: edits scan rate (4 Vijeo modes: `fast`, `medium`, `slow`, `user_defined` `MM:SS`),
/// renames, adds (`op: "add"`), or deletes (`op: "delete"`) a scan group in a `.vdz`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzScanGroupEditRequest {
    /// Absolute path of the `.vdz` (offline; must not be open via `project_open`).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Operation: `"edit"` (default), `"add"`, or `"delete"`.
    #[serde(default)]
    pub op: ScanGroupOp,
    /// Driver name (optional if the scan group or equipment is unique in the target).
    #[serde(default)]
    pub driver: Option<String>,
    /// Equipment name (case-insensitive). Required for `op: "add"`; if `scan_group` is omitted for `op: "edit"`, targets this equipment's single/default scan group.
    #[serde(default)]
    pub equipment: Option<String>,
    /// Current scan group name (case-insensitive; optional if `equipment` is specified and has a single scan group).
    #[serde(default)]
    pub scan_group: Option<String>,
    /// Scan group name for `op: "add"` (or target scan group name for `op: "delete"`).
    #[serde(default)]
    pub name: Option<String>,
    /// Existing scan group on the same equipment to clone `DeviceProperties` from (`op: "add"`).
    #[serde(default)]
    pub clone_from: Option<String>,
    /// New scan group name (for `op: "edit"`, updates `DeviceList`, `/Services/NameServer`, and `/Services/TagDatabase` block 4010; for `op: "add"`, fallback if `name` is omitted).
    #[serde(default)]
    pub new_name: Option<String>,
    /// Scan rate mode: `"fast"` (50 ms), `"medium"` (250 ms), `"slow"` (1000 ms), or `"user_defined"` (`00:02`..=`60:00`, default `00:05`).
    #[serde(default)]
    pub scan_mode: Option<ScanRateMode>,
    /// User-defined scan interval in `MM:SS` (`00:02`..=`60:00`) or whole seconds (`2`..=`3600`); implies `scan_mode="user_defined"`.
    #[serde(default, alias = "user_defined_interval", alias = "interval")]
    pub scan_interval: Option<String>,
    /// New scan rate in milliseconds (`50`, `250`, `1000`, or whole seconds `2000..=3600000`; updates `DeviceProperties`).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
    /// Optional force flag for `op: "delete"` (Vijeo still prevents deleting the last scan group on an equipment or one referenced by variables).
    #[serde(default)]
    pub force: bool,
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

/// Operation for `vdz_driver_edit` and `VdzBatchStep::DriverEdit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DriverEditOp {
    /// Add a built-in driver family (`modbus_tcp`, `modbus_rtu`, `somachine`).
    Add,
    /// Delete a driver (and optionally its equipments with `force: true`; always refuses if referenced by variables).
    Delete,
    /// Import a driver (and optionally its equipments/scan groups) from another `.vdz`/`.SwxCF`.
    Import,
}

/// Request for `vdz_driver_edit`: adds, deletes, or imports an I/O Manager driver offline in a `.vdz`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzDriverEditRequest {
    /// Absolute path of the destination `.vdz` (offline).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target name (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Operation: `"add"`, `"delete"`, or `"import"`.
    pub op: DriverEditOp,
    /// Driver name to delete (required for `delete`), or custom driver name for `add`.
    #[serde(default)]
    pub driver: Option<String>,
    /// Built-in driver family for `op: "add"` (`modbus_tcp`, `modbus_rtu`, `somachine`, or driver ID).
    #[serde(default)]
    pub family: Option<String>,
    /// Required with `op: "delete"` when the driver still has equipments (always refuses if any variable references its scan groups).
    #[serde(default)]
    pub force: bool,
    /// Source `.vdz` or `.SwxCF` path for `op: "import"`.
    #[serde(default)]
    pub from_vdz: Option<PathBuf>,
    /// Source target name or storage in `from_vdz` (optional if source has one target).
    #[serde(default)]
    pub source_target: Option<String>,
    /// Source driver name in `from_vdz` (optional if source target has one driver).
    #[serde(default)]
    pub source_driver: Option<String>,
    /// New driver name for `op: "import"` (or `op: "add"`).
    #[serde(default)]
    pub new_name: Option<String>,
    /// Whether to also import equipments and scan groups during `op: "import"` (defaults to `true`).
    #[serde(default = "super::default_true")]
    pub include_equipments: bool,
    /// Optional prefix prepended to imported equipment names to avoid collisions.
    #[serde(default)]
    pub equipment_name_prefix: Option<String>,
    /// Optional `DriverConfig` overrides (`Key=Value`; `null` removes key) for `add`/`import`.
    #[serde(default)]
    pub driver_config_overrides: std::collections::BTreeMap<String, Option<String>>,
    /// Save to another `.vdz` (absolute path). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and preview changes only, without writing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_driver_edit`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzDriverEditResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub op: DriverEditOp,
    pub driver: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_id: Option<String>,
    pub storage: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipments: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scan_groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Operation for `vdz_plc_dialog_table` and `VdzBatchStep::PlcDialogTable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlcDialogTableOp {
    /// List PLC Dialog Table configuration for every equipment in the target.
    List,
    /// Read PLC Dialog Table configuration for one equipment.
    Read,
    /// Edit PLC Dialog Table settings for one equipment.
    Edit,
}

/// Decoded PLC Dialog Table configuration for a single equipment (`DeviceList`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlcDialogTableInfo {
    pub driver: String,
    pub driver_storage: String,
    pub equipment: String,
    pub equipment_storage: String,
    pub enabled: bool,
    pub start_address: String,
    pub read_address: String,
    pub cycle_time_ms: u32,
    pub alarm_group_id: u32,
    pub alarm_group_name: String,
    /// `"Hex"` or `"BCD"`.
    pub plc_time_format: String,
    /// `"Hex"` or `"BCD"`.
    pub hmi_time_format: String,
    pub function_ids: Vec<u32>,
    pub functions: Vec<String>,
    pub alarm_table_size: i16,
    pub free_format_print_table_size: i16,
}

/// Request for `vdz_plc_dialog_table`: lists, reads, or edits an equipment's PLC Dialog Table offline in a `.vdz`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPlcDialogTableRequest {
    /// Absolute path of the `.vdz` (or `.SwxCF` for read/list).
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target name (optional if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Operation: `"list"`, `"read"`, or `"edit"`. Defaults to `"list"` when `equipment` is omitted, `"read"` when `equipment` is set without edit fields, or `"edit"` when edit fields are provided.
    #[serde(default)]
    pub op: Option<PlcDialogTableOp>,
    /// Driver name (optional if `equipment` is unique in the target).
    #[serde(default)]
    pub driver: Option<String>,
    /// Equipment name (required for `"read"` and `"edit"`).
    #[serde(default)]
    pub equipment: Option<String>,
    /// Enable or disable the PLC Dialog Table.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Base/write address (e.g. `"%MW100"`, `"400001"`).
    #[serde(default)]
    pub start_address: Option<String>,
    /// Explicit read address override (auto-computed for numeric-suffix addresses when omitted).
    #[serde(default)]
    pub read_address: Option<String>,
    /// Polling cycle time in milliseconds.
    #[serde(default)]
    pub cycle_time_ms: Option<u32>,
    /// Alarm group name for alarm dialog table functions.
    #[serde(default)]
    pub alarm_group_name: Option<String>,
    /// Explicit alarm group ID override.
    #[serde(default)]
    pub alarm_group_id: Option<u32>,
    /// PLC time format: `"hex"` or `"bcd"`.
    #[serde(default)]
    pub plc_time_format: Option<String>,
    /// HMI time format: `"hex"` or `"bcd"`.
    #[serde(default)]
    pub hmi_time_format: Option<String>,
    /// Replaces the entire enabled dialog table function list (IDs `1..=35`, canonical names, or aliases like `PanelChange`, `SetTerminalClock`, `DisplayedPanelNumber`, `CommunicationControl`).
    #[serde(default)]
    pub functions: Option<Vec<String>>,
    /// Functions to add to the enabled list.
    #[serde(default)]
    pub add_functions: Vec<String>,
    /// Functions to remove from the enabled list.
    #[serde(default)]
    pub remove_functions: Vec<String>,
    /// Alarm table size.
    #[serde(default)]
    pub alarm_table_size: Option<i16>,
    /// Free-format print table size.
    #[serde(default)]
    pub free_format_print_table_size: Option<i16>,
    /// Save to another `.vdz` (absolute path, `op: "edit"`). If omitted, overwrites `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and preview changes only, without writing (`op: "edit"`).
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `vdz_plc_dialog_table`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzPlcDialogTableResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub op: PlcDialogTableOp,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<PlcDialogTableInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<PlcDialogTableInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<ConfigChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[cfg(test)]
mod scan_rate_tests {
    use super::*;

    #[test]
    fn classifies_and_formats_all_four_modes() {
        assert_eq!(classify_scan_rate(50), (ScanRateMode::Fast, None, true));
        assert_eq!(format_scan_rate(50), "Fast (50 ms)");
        assert_eq!(classify_scan_rate(250), (ScanRateMode::Medium, None, true));
        assert_eq!(format_scan_rate(250), "Medium (250 ms)");
        assert_eq!(classify_scan_rate(1000), (ScanRateMode::Slow, None, true));
        assert_eq!(format_scan_rate(1000), "Slow (1000 ms)");
        assert_eq!(classify_scan_rate(5000), (ScanRateMode::UserDefined, Some("00:05".into()), true));
        assert_eq!(format_scan_rate(5000), "UserDefined (00:05)");
        assert_eq!(classify_scan_rate(90_000), (ScanRateMode::UserDefined, Some("01:30".into()), true));
        assert_eq!(format_scan_rate(3_600_000), "UserDefined (60:00)");
        // Non-standard values classified as UserDefined with valid=false
        assert_eq!(classify_scan_rate(500), (ScanRateMode::UserDefined, Some("00:00".into()), false));
        assert_eq!(classify_scan_rate(1500), (ScanRateMode::UserDefined, Some("00:01".into()), false));
        assert_eq!(classify_scan_rate(2500), (ScanRateMode::UserDefined, Some("00:02".into()), false));
        assert_eq!(classify_scan_rate(3_601_000), (ScanRateMode::UserDefined, Some("60:01".into()), false));
    }

    #[test]
    fn parses_mm_ss_and_seconds_within_vijeo_bounds() {
        assert_eq!(parse_user_defined_interval("iv", "00:02").unwrap(), 2000);
        assert_eq!(parse_user_defined_interval("iv", "0:05").unwrap(), 5000);
        assert_eq!(parse_user_defined_interval("iv", "01:30").unwrap(), 90_000);
        assert_eq!(parse_user_defined_interval("iv", "59:59").unwrap(), 3_599_000);
        assert_eq!(parse_user_defined_interval("iv", "60:00").unwrap(), 3_600_000);
        assert_eq!(parse_user_defined_interval("iv", "2").unwrap(), 2000);
        assert_eq!(parse_user_defined_interval("iv", "3600").unwrap(), 3_600_000);

        for bad in ["", "00:00", "00:01", "1", "00:60", "60:01", "61:00", "3601", "1:2:3", "abc", "-5"] {
            assert!(parse_user_defined_interval("iv", bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn resolves_modes_intervals_ms_and_rejects_conflicts() {
        assert_eq!(resolve_scan_rate_ms(None, None, None).unwrap(), None);
        assert_eq!(resolve_scan_rate_ms(Some(ScanRateMode::Fast), None, None).unwrap(), Some(50));
        assert_eq!(resolve_scan_rate_ms(Some(ScanRateMode::Medium), None, None).unwrap(), Some(250));
        assert_eq!(resolve_scan_rate_ms(Some(ScanRateMode::Slow), None, None).unwrap(), Some(1000));
        assert_eq!(resolve_scan_rate_ms(Some(ScanRateMode::UserDefined), None, None).unwrap(), Some(5000));
        assert_eq!(resolve_scan_rate_ms(Some(ScanRateMode::UserDefined), Some("00:10"), None).unwrap(), Some(10_000));
        assert_eq!(resolve_scan_rate_ms(None, Some("02:15"), None).unwrap(), Some(135_000));
        assert_eq!(resolve_scan_rate_ms(None, None, Some(250)).unwrap(), Some(250));
        assert_eq!(resolve_scan_rate_ms(None, None, Some(5000)).unwrap(), Some(5000));
        assert_eq!(resolve_scan_rate_ms(Some(ScanRateMode::Fast), None, Some(50)).unwrap(), Some(50));
        assert_eq!(resolve_scan_rate_ms(Some(ScanRateMode::UserDefined), Some("00:05"), Some(5000)).unwrap(), Some(5000));

        // Conflicts & invalid raw ms rejected
        assert!(resolve_scan_rate_ms(Some(ScanRateMode::Fast), Some("00:05"), None).is_err());
        assert!(resolve_scan_rate_ms(Some(ScanRateMode::Fast), None, Some(250)).is_err());
        assert!(resolve_scan_rate_ms(Some(ScanRateMode::UserDefined), Some("00:05"), Some(6000)).is_err());
        assert!(resolve_scan_rate_ms(Some(ScanRateMode::UserDefined), None, Some(1000)).is_err());
        assert!(resolve_scan_rate_ms(Some(ScanRateMode::UserDefined), None, Some(2500)).is_err());
        for bad_ms in [0, 1, 100, 500, 1500, 2500, 3_601_000, 86_400_000] {
            assert!(resolve_scan_rate_ms(None, None, Some(bad_ms)).is_err(), "expected error for {bad_ms} ms");
        }
    }

    #[test]
    fn deserializes_scan_mode_aliases() {
        for (raw, want) in [
            ("\"fast\"", ScanRateMode::Fast),
            ("\"Fast\"", ScanRateMode::Fast),
            ("\"medium\"", ScanRateMode::Medium),
            ("\"slow\"", ScanRateMode::Slow),
            ("\"user_defined\"", ScanRateMode::UserDefined),
            ("\"UserDefined\"", ScanRateMode::UserDefined),
            ("\"user defined\"", ScanRateMode::UserDefined),
            ("\"user-defined\"", ScanRateMode::UserDefined),
        ] {
            let parsed: ScanRateMode = serde_json::from_str(raw).unwrap();
            assert_eq!(parsed, want, "raw={raw}");
        }
    }
}
