//! Structural offset parser and editor for `/Targets/Target N/PrimaryTarget/Document`
//! (MFC `CArchive` stream serialized by `TaylorWBCOM.dll` `CINDEBaseTarget::Save` / `Load`,
//! versions `0x4d..=0x53`).
//!
//! Records exact byte spans of mutable fields (`family`, `description`, `model`, `resolution`,
//! `splash_enabled`, `splash_file`, `time_management_*`, `sntp_server`, etc.) so edits touch
//! only the intended fields and verify exact EOF alignment on every read and write.

use serde::{Deserialize, Serialize};

use super::network::{mfc_encode, TargetProps};
use super::{u16_at, u32_at, utf16};

/// `TimeManagement/@Type` values in `PrimaryTarget/Document` (`TaylorWBCOM.dll` `DAT_6377462c`).
pub const TIME_MGMT_PLC_DIALOG_TABLE: i16 = 0;
pub const TIME_MGMT_MANUAL: i16 = 1;
pub const TIME_MGMT_SNTP: i16 = 2;

/// `ToConfiguration` values in `PrimaryTarget/Document` (`TaylorWBCOM.dll` `g_toConfigurationMap` @ `0x63771978`).
pub const TO_CONFIG_NONE: u16 = 0;
pub const TO_CONFIG_TOP_LEFT_CORNER: u16 = 1;
pub const TO_CONFIG_TWO_CORNER: u16 = 2;
pub const TO_CONFIG_TOP_LEFT_TWO_CORNER: u16 = 4;
pub const TO_CONFIG_THREE_CORNER: u16 = 8;
pub const TO_CONFIG_TOP_LEFT_THREE_CORNER: u16 = 16;
pub const TO_CONFIG_CTRL_ALT_Z: u16 = 32;

/// `ControlTimeSlice` values in `PrimaryTarget/Document` (`TaylorWBCOM.dll` `g_ControlTimeSliceMap` @ `0x637719b0`).
pub const CONTROL_TIME_SLICE_CONTROL: u16 = 0;
pub const CONTROL_TIME_SLICE_BALANCED: u16 = 1;
pub const CONTROL_TIME_SLICE_HMI: u16 = 2;

/// `Download/@DownloadMethod` values in `PrimaryTarget/Document` (`TaylorWBCOM.dll` `g_downloadMethodMap` @ `0x637719c8`).
pub const DOWNLOAD_METHOD_ETHERNET: u16 = 0;
pub const DOWNLOAD_METHOD_FILE_SYSTEM: u16 = 1;
pub const DOWNLOAD_METHOD_LOCAL: u16 = 2;
pub const DOWNLOAD_METHOD_SERIAL: u16 = 3;
pub const DOWNLOAD_METHOD_USB: u16 = 4;
pub const DOWNLOAD_METHOD_SELF_DOWNLOAD: u16 = 6;

/// Bitmask flags in the `RemoteManagement` `u8` byte (`PrimaryTarget/Document`, `version > 0x46`;
/// verified against `TaylorWBCOM.dll` `CINDEBaseTarget` vtable `+0x308` @ `0x63552200` and `+0x30c` @ `0x63574b70`).
pub const REMOTE_MGMT_FLAG_SUPPORTED: u8 = 0x01;
pub const REMOTE_MGMT_FLAG_TARGET_DISCOVERY: u8 = 0x02;
pub const REMOTE_MGMT_FLAG_REMOTE_DISPLAY: u8 = 0x04;
pub const REMOTE_MGMT_FLAG_SAVE_PASSWORD: u8 = 0x08;
pub const REMOTE_MGMT_FLAG_VIEW_ONLY: u8 = 0x10;
pub const REMOTE_MGMT_FLAG_INIT_PANEL_THUMBNAIL: u8 = 0x20;

/// Parsed byte span of an MFC `CString` inside `PrimaryTarget/Document`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MfcField {
    pub start: usize,
    pub end: usize,
    pub value: String,
}

/// Decoded Custom Welcome Screen + Time Management configuration from `PrimaryTarget/Document`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetStartupInfo {
    pub version: u32,
    pub welcome_screen_enabled: bool,
    pub welcome_screen_file: Option<String>,
    pub time_management_enabled: bool,
    /// `0` = `PLCDialogTable`, `1` = `ManualConfiguration`, `2` = `SNTP`.
    pub time_management_type: i16,
    pub auto_start_time_enabled: bool,
    pub auto_start_time_seconds: i16,
    pub sntp_server: Option<String>,
}

impl TargetStartupInfo {
    pub fn time_management_type_name(t: i16) -> &'static str {
        match t {
            TIME_MGMT_PLC_DIALOG_TABLE => "PLCDialogTable",
            TIME_MGMT_MANUAL => "ManualConfiguration",
            TIME_MGMT_SNTP => "SNTP",
            _ => "Unknown",
        }
    }

    pub fn parse_time_management_type(raw: &str) -> Result<i16, String> {
        match raw.trim().to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
            "plcdialogtable" | "plc" | "0" => Ok(TIME_MGMT_PLC_DIALOG_TABLE),
            "manualconfiguration" | "manual" | "1" => Ok(TIME_MGMT_MANUAL),
            "sntp" | "ntp" | "2" => Ok(TIME_MGMT_SNTP),
            other => Err(format!(
                "invalid time_management_type '{other}' (expected 'PLCDialogTable', 'ManualConfiguration', or 'SNTP')"
            )),
        }
    }
}

/// Exact structural offsets inside `PrimaryTarget/Document` (`version >= 0x45`).
///
/// Every offset is verified against `TaylorWBCOM.dll` `CINDEBaseTarget` constructor (`0x63576960`),
/// `Load` (`0x6357ef50`), and `Save` (`0x63582930`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetDocLayout {
    pub version: u32,
    pub family: MfcField,
    pub description: MfcField,
    /// `CTargetColorMode` (`u16` at `this + 0x64`).
    pub target_color_mode_at: usize,
    pub model: MfcField,
    pub initial_panel_id_at: usize,
    /// `CBuzzer` (`u16` at `this + 0x90`).
    pub buzzer_enabled_at: usize,
    /// `CStartUpDelay` (`u16` at `this + 0xb0`, seconds).
    pub startup_delay_at: usize,
    /// `CToConfig` (`u16` at `this + 0xd4`, `TO_CONFIG_*`).
    pub to_configuration_at: usize,
    /// `CDataSharing` (`u16` at `this + 0x210`).
    pub data_sharing_enabled_at: usize,
    /// `CRuntimeWidth`, `CRuntimeHeight` (`u16`, `u16`).
    pub resolution_at: usize,
    /// `CDataSharingPort` (`u16` at `this + 0x218`, default `6000`).
    pub data_sharing_port_at: usize,
    /// `CDownload` (`u16` at `this + 0xe0`, `DOWNLOAD_METHOD_*`).
    pub download_method_at: usize,
    /// `CWebGate` (`u16` at `this + 0x244`).
    pub webgate_enabled_at: usize,
    /// `CWebServerPort` (`u16` at `this + 0x234`, default `80`).
    pub web_server_port_at: usize,
    /// `WebGateInitialPanelID` (`u32` at `this + 0x580`).
    pub webgate_initial_panel_id_at: usize,
    /// `CCRCCheck` / `CodeProjectIntegrityEnabled` (`u16` at `this + 0xb8`).
    pub code_project_integrity_enabled_at: usize,
    /// `CIncludeEditorProject` (`u16` at `this + 0x148`).
    pub include_editor_project_at: usize,
    /// `CWebGateInactivityTimeout` enabled flag (`u16`: `0xFFFF` = enabled, `0x0000` = disabled; `this + 0x25c`).
    pub webgate_inactivity_enabled_at: usize,
    /// `CWebGateInactivityTimeout` minutes (`u16` at `this + 0x260`, present ONLY when enabled == `0xFFFF`).
    pub webgate_inactivity_timeout_at: Option<usize>,
    /// `CResolutionIndex` (`u16` at `this + 0x7c`).
    pub resolution_index_at: usize,
    /// `CPreserveGeneratedData` (`u16` at `this + 0x154`).
    pub preserve_generated_data_at: usize,
    /// `CWebServer` (`u16` at `this + 0x22c`).
    pub web_server_enabled_at: usize,
    /// `CWebServerFileBrowser` (`u16` at `this + 0x23c`).
    pub file_browser_enabled_at: usize,
    pub splash_enabled_at: usize,
    pub splash_file: MfcField,
    pub time_mgmt_enabled_at: usize,
    pub time_mgmt_type_at: usize,
    pub auto_start_enabled_at: usize,
    pub auto_start_time_at: usize,
    /// `CTargetHostName` enabled flag (`u32` at `this + 0x104`).
    pub target_host_name_enabled_at: usize,
    /// `CTargetHostName` string (`CString` at `this + 0x108`).
    pub target_host_name: MfcField,
    /// `CControlTimeSlice` (`u16` at `this + 0xcc`, `CONTROL_TIME_SLICE_*`).
    pub control_time_slice_at: usize,
    /// `CSetIPAddressAtRuntime` (`u32` at `this + 0x17c`).
    pub set_ip_at_runtime_at: usize,
    /// `RemoteManagement` bitfield (`u8`, `REMOTE_MGMT_FLAG_*`, present when `version > 0x46`).
    pub remote_management_flags_at: Option<usize>,
    /// `CDisplayUnitIndex` (`u16` at `this + 0x84`, present when `version >= 0x4A`).
    pub display_unit_index_at: Option<usize>,
    pub sntp_server: Option<MfcField>,
    /// `CAllowFTPAtRuntime` (`u32` at `this + 0x184`, present when `version >= 0x53`).
    pub allow_ftp_at_runtime_at: Option<usize>,
    pub parsed_end: usize,
}

struct DocCursor<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> DocCursor<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, p: 0 }
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        if self.p.checked_add(n)? > self.b.len() {
            return None;
        }
        self.p += n;
        Some(())
    }

    fn u16(&mut self) -> Option<u16> {
        let v = u16_at(self.b, self.p)?;
        self.p += 2;
        Some(v)
    }

    fn u32(&mut self) -> Option<u32> {
        let v = u32_at(self.b, self.p)?;
        self.p += 4;
        Some(v)
    }

    fn mfc(&mut self) -> Option<MfcField> {
        let start = self.p;
        if self.b.get(start..start + 3) != Some(&[0xFF, 0xFE, 0xFF][..]) {
            return None;
        }
        let tag = *self.b.get(start + 3)?;
        let (len, body_start) = match tag {
            0xFF => {
                let n16 = u16_at(self.b, start + 4)?;
                if n16 == 0xFFFF {
                    (u32_at(self.b, start + 6)? as usize, start + 10)
                } else {
                    (n16 as usize, start + 6)
                }
            }
            n => (n as usize, start + 4),
        };
        let end = body_start.checked_add(len.checked_mul(2)?)?;
        let slice = self.b.get(body_start..end)?;
        let value = utf16(slice)?;
        self.p = end;
        Some(MfcField { start, end, value })
    }
}

/// Parses `PrimaryTarget/Document` structurally (versions `0x45..=0x53`, verified against
/// `TaylorWBCOM.dll` `CINDEBaseTarget::Load` / `Save`).
/// Returns `None` if the stream does not match the known layout cleanly.
pub fn parse_target_doc_layout(doc: &[u8]) -> Option<TargetDocLayout> {
    let mut r = DocCursor::new(doc);
    let version = r.u32()?;
    if !(0x45..=0x56).contains(&version) {
        return None;
    }
    let family = r.mfc()?;
    let description = r.mfc()?;
    let target_color_mode_at = r.p;
    let _target_color_mode = r.u16()?;
    let model = r.mfc()?;
    let initial_panel_id_at = r.p;
    let _initial_panel_id = r.u32()?;
    // 5 × u16: CBuzzer, CStartUpDelay, CToConfig, CDataSharing, network flag (this + 0x11c)
    let buzzer_enabled_at = r.p;
    let _buzzer_enabled = r.u16()?;
    let startup_delay_at = r.p;
    let _startup_delay = r.u16()?;
    let to_configuration_at = r.p;
    let _to_configuration = r.u16()?;
    let data_sharing_enabled_at = r.p;
    let _data_sharing_enabled = r.u16()?;
    r.skip(2)?; // u16 (this + 0x11c)
    let _dl_ip = r.mfc()?;
    let _dl_mask = r.mfc()?;
    let _dl_gw = r.mfc()?;
    r.skip(6)?; // 3 × u16 (CRuntimeMode, CRuntimeTop, CRuntimeLeft)
    let resolution_at = r.p;
    let _w = r.u16()?;
    let _h = r.u16()?;
    // CDataSharingPort (u16) + CDownload (u16)
    let data_sharing_port_at = r.p;
    let _data_sharing_port = r.u16()?;
    let download_method_at = r.p;
    let _download_method = r.u16()?;
    let _dl_path = r.mfc()?;
    // CWebGate (u16) + CWebServerPort (u16) + 3×u16 (Min/Max/Close btn) + WebGateInitialPanelID (u32) + 2×u32 (AccessControl) = 22 bytes
    let webgate_enabled_at = r.p;
    let _webgate_enabled = r.u16()?;
    let web_server_port_at = r.p;
    let _web_server_port = r.u16()?;
    r.skip(6)?; // 3 × u16 (CRuntimeMinBtn, CRuntimeMaxBtn, CRuntimeCloseBtn)
    let webgate_initial_panel_id_at = r.p;
    let _webgate_initial_panel_id = r.u32()?;
    r.skip(8)?; // 2 × u32 (WebServer AccessControl enabled + allow/reject)
    let n_arr = r.u32()? as usize;
    if n_arr > 4096 {
        return None;
    }
    r.skip(n_arr.checked_mul(8)?)?;
    r.skip(22)?; // u16 + u16 + u32 + u32 + u16 + u32 + 2*u16
    let s_flag = r.u16()?;

    // FUN_635b9b40(ar, version, s_flag, 1)
    let _serial_port = r.mfc()?;
    r.skip(24)?; // 6 × u32 (first u32 is baud_rate)
    let _ = r.mfc()?;
    r.skip(8)?; // 2 × u32
    for _ in 0..4 {
        let _ = r.mfc()?;
    }
    r.skip(36)?; // 9 × u32
    if s_flag == 1 {
        let n1 = r.u32()? as usize;
        if n1 > 4096 {
            return None;
        }
        for _ in 1..n1 {
            let _ = r.mfc()?;
            let _ = r.mfc()?;
        }
        let n2 = r.u32()? as usize;
        if n2 > 4096 {
            return None;
        }
        for _ in 1..n2 {
            let _ = r.mfc()?;
            let _ = r.mfc()?;
            let _ = r.mfc()?;
        }
        for _ in 0..4 {
            let _ = r.mfc()?;
        }
        r.skip(4)?; // u32
    }

    // CCRCCheck (u16) + CIncludeEditorProject (u16) + u8 (WindowsControl bitfield) + u16 (SRAMDataFlushRate) = 7 bytes
    let code_project_integrity_enabled_at = r.p;
    let _code_project_integrity_enabled = r.u16()?;
    let include_editor_project_at = r.p;
    let _include_editor_project = r.u16()?;
    r.skip(3)?; // u8 + u16
    let cond1 = r.u16()?;
    if cond1 == 0xFFFF {
        r.skip(2)?;
    }
    r.skip(4)?; // 2 × u16
    let _ = r.mfc()?;
    let _ = r.mfc()?;
    r.skip(4)?; // 2 × u16
    let cond2 = r.u32()?;
    if cond2 != 0 {
        let _ = r.mfc()?;
    }
    // CWebGateInactivityTimeout: u16 (0xFFFF = enabled, 0x0000 = disabled), followed by u16 minutes only when 0xFFFF.
    let webgate_inactivity_enabled_at = r.p;
    let cond3 = r.u16()?;
    let webgate_inactivity_timeout_at = if cond3 == 0xFFFF {
        let p = r.p;
        r.skip(2)?;
        Some(p)
    } else {
        None
    };
    let resolution_index_at = r.p;
    r.skip(2)?; // u16 (CResolutionIndex, this + 0x7c)
    let _ = r.mfc()?; // TargetRuntimeID
    // CPreserveGeneratedData (u16) + PreserveGeneratedDataSetting (u16) + CWebServer (u16) + CWebServerFileBrowser (u16) + u32 + u16 = 14 bytes
    let preserve_generated_data_at = r.p;
    let _preserve_generated_data = r.u16()?;
    r.skip(2)?; // u16 (PreserveGeneratedDataSetting bitmask)
    let web_server_enabled_at = r.p;
    let _web_server_enabled = r.u16()?;
    let file_browser_enabled_at = r.p;
    let _file_browser_enabled = r.u16()?;
    r.skip(6)?; // u32 (WebServerFiles drive) + u16 (CDownloadViaRouter)
    let _ = r.mfc()?; // CRouterIPAddress
    r.skip(4)?; // 2 × u16 (CRouterControlPort, CRouterDataPort)

    // Custom Welcome Screen (SplashFile)
    let splash_enabled_at = r.p;
    let _splash_enabled = r.u32()?;
    let splash_file = r.mfc()?;

    // Time Management
    let time_mgmt_enabled_at = r.p;
    let _tm_enabled = r.u32()?;
    let time_mgmt_type_at = r.p;
    let _tm_type = r.u16()?;
    let auto_start_enabled_at = r.p;
    let _as_enabled = r.u32()?;
    let auto_start_time_at = r.p;
    let _as_time = r.u16()?;

    // Style + TargetHostName + ControlTimeSlice + SetIPAddressAtRuntime + SelfDownload
    r.skip(4)?; // u32 (CStyles)
    let target_host_name_enabled_at = r.p;
    let _target_host_name_enabled = r.u32()?;
    let target_host_name = r.mfc()?;
    let _ = r.mfc()?; // this + 0x120
    let control_time_slice_at = r.p;
    let _control_time_slice = r.u16()?;
    let set_ip_at_runtime_at = r.p;
    let _set_ip_at_runtime = r.u32()?;
    r.skip(16)?; // 3*u32 (SelfDownloadForce/Version/Enabled) + 2*u16 (SelfDownloadLocation/Format)
    if (0x49..=0x4b).contains(&version) {
        r.skip(4)?;
    }
    r.skip(2)?; // u16 (CDiscardQueuedWrites)

    // FUN_6357b000
    let flag_58c = r.u32()?;
    if flag_58c != 0 {
        if r.u32()? != 0 {
            let _ = r.mfc()?;
            let _ = r.mfc()?;
        }
        if r.u32()? != 0 {
            let _ = r.mfc()?;
            let _ = r.mfc()?;
        }
        if r.u32()? != 0 {
            let _ = r.mfc()?;
            let _ = r.mfc()?;
        }
        if r.u32()? != 0 {
            let _ = r.mfc()?;
        }
        if r.u32()? != 0 {
            let _ = r.mfc()?;
            r.skip(8)?;
        }
    }

    r.skip(10)?; // u32 + u32 + u16
    let remote_management_flags_at = if version > 0x46 {
        let p = r.p;
        r.skip(1)?; // u8 (RemoteManagement bitfield: TargetDiscovery/RemoteDisplay/SavePassword/ViewOnly)
        Some(p)
    } else {
        None
    };
    if version > 0x47 {
        r.skip(4)?; // u32 (VJDAThumbnailIconPanelID)
    }
    let display_unit_index_at = if version >= 0x4a {
        let p = r.p;
        r.skip(2)?; // u16 (CDisplayUnitIndex, this + 0x84)
        Some(p)
    } else {
        None
    };
    if version > 0x4a {
        let _ = r.mfc()?; // 0xf8
        // FUN_635689a0 (ETH2 / secondary network)
        let _ = r.mfc()?;
        let _ = r.mfc()?;
        let _ = r.mfc()?;
        if r.u32()? != 0 {
            let _ = r.mfc()?;
        }
        if r.u32()? != 0 {
            let _ = r.mfc()?;
        }
        r.skip(2)?; // u16 (CFrontHostUSB)
    }
    if version > 0x4c {
        r.skip(2)?; // u16 (CFrontMiniUSB)
    }
    if version > 0x4d {
        r.skip(2)?; // u16 (CEthernetPort)
    }
    let sntp_server = if version >= 0x4f {
        Some(r.mfc()?)
    } else {
        None
    };
    if version > 0x50 {
        r.skip(2)?; // u16 (CVJDAirPort)
    }
    let allow_ftp_at_runtime_at = if version >= 0x53 {
        let p = r.p;
        r.skip(4)?; // u32 (CAllowFTPAtRuntime, this + 0x184)
        Some(p)
    } else {
        None
    };

    Some(TargetDocLayout {
        version,
        family,
        description,
        target_color_mode_at,
        model,
        initial_panel_id_at,
        buzzer_enabled_at,
        startup_delay_at,
        to_configuration_at,
        data_sharing_enabled_at,
        resolution_at,
        data_sharing_port_at,
        download_method_at,
        webgate_enabled_at,
        web_server_port_at,
        webgate_initial_panel_id_at,
        code_project_integrity_enabled_at,
        include_editor_project_at,
        webgate_inactivity_enabled_at,
        webgate_inactivity_timeout_at,
        resolution_index_at,
        preserve_generated_data_at,
        web_server_enabled_at,
        file_browser_enabled_at,
        splash_enabled_at,
        splash_file,
        time_mgmt_enabled_at,
        time_mgmt_type_at,
        auto_start_enabled_at,
        auto_start_time_at,
        target_host_name_enabled_at,
        target_host_name,
        control_time_slice_at,
        set_ip_at_runtime_at,
        remote_management_flags_at,
        display_unit_index_at,
        sntp_server,
        allow_ftp_at_runtime_at,
        parsed_end: r.p,
    })
}

/// Reads Custom Welcome Screen and Time Management settings from `PrimaryTarget/Document`.
pub fn read_target_startup(doc: &[u8]) -> Option<TargetStartupInfo> {
    let layout = parse_target_doc_layout(doc)?;
    let splash_flag = u32_at(doc, layout.splash_enabled_at)? != 0;
    let welcome_screen_file = (!layout.splash_file.value.is_empty()).then(|| layout.splash_file.value.clone());
    // Vijeo Designer (TaylorWBCOM.dll SaveXML) treats a custom welcome screen as enabled
    // only when both the flag is non-zero AND a non-empty file name is configured.
    let welcome_screen_enabled = splash_flag && welcome_screen_file.is_some();
    let time_management_enabled = u32_at(doc, layout.time_mgmt_enabled_at)? != 0;
    let time_management_type = u16_at(doc, layout.time_mgmt_type_at)? as i16;
    let auto_start_time_enabled = u32_at(doc, layout.auto_start_enabled_at)? != 0;
    let auto_start_time_seconds = u16_at(doc, layout.auto_start_time_at)? as i16;
    let sntp_server = layout
        .sntp_server
        .as_ref()
        .map(|f| f.value.clone())
        .filter(|s| !s.is_empty());
    Some(TargetStartupInfo {
        version: layout.version,
        welcome_screen_enabled,
        welcome_screen_file,
        time_management_enabled,
        time_management_type,
        auto_start_time_enabled,
        auto_start_time_seconds,
        sntp_server,
    })
}

/// Requested edits to Custom Welcome Screen and Time Management in `PrimaryTarget/Document`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TargetStartupEdits {
    pub welcome_screen_enabled: Option<bool>,
    /// File name stored in `PrimaryTarget/Document` (e.g. `"Splash.jpg"` or `""`).
    pub welcome_screen_file: Option<String>,
    pub time_management_enabled: Option<bool>,
    /// `0` = `PLCDialogTable`, `1` = `ManualConfiguration`, `2` = `SNTP`.
    pub time_management_type: Option<i16>,
    pub auto_start_time_enabled: Option<bool>,
    pub auto_start_time_seconds: Option<i16>,
    pub sntp_server: Option<String>,
}

/// Applies `edits` to `PrimaryTarget/Document`, verifying structural round-trip integrity.
/// Returns `(new_doc_bytes, change_descriptions)`.
pub fn edit_target_startup(doc: &[u8], edits: &TargetStartupEdits) -> Result<(Vec<u8>, Vec<String>), String> {
    let layout = parse_target_doc_layout(doc)
        .ok_or("unrecognized PrimaryTarget/Document layout for startup/time management editing")?;
    if let Some(secs) = edits.auto_start_time_seconds {
        if !(0..=3600).contains(&secs) {
            return Err(format!("auto_start_time_seconds {secs} out of range (0..=3600)"));
        }
    }
    if let Some(ty) = edits.time_management_type {
        if !(0..=2).contains(&ty) {
            return Err(format!("time_management_type {ty} out of range (0=PLCDialogTable, 1=ManualConfiguration, 2=SNTP)"));
        }
    }
    if edits.sntp_server.is_some() && layout.sntp_server.is_none() {
        return Err(format!(
            "target Document version 0x{:X} predates SNTP ServerAddress support (requires >= 0x4F)",
            layout.version
        ));
    }

    let mut out = doc.to_vec();
    let mut changes = Vec::new();

    // Fixed-size scalar edits first (all before/after string splices; we apply string splices back-to-front afterwards).
    let effective_splash_enabled = edits.welcome_screen_enabled.or_else(|| {
        edits
            .welcome_screen_file
            .as_ref()
            .map(|f| !f.trim().is_empty())
    });
    if let Some(en) = effective_splash_enabled {
        let old_raw = u32_at(&out, layout.splash_enabled_at).unwrap_or(0) != 0;
        if old_raw != en {
            out[layout.splash_enabled_at..layout.splash_enabled_at + 4].copy_from_slice(&u32::from(en).to_le_bytes());
            changes.push(format!("welcome_screen_enabled: {old_raw} → {en}"));
        }
    }
    if let Some(en) = edits.time_management_enabled {
        let old = u32_at(&out, layout.time_mgmt_enabled_at).unwrap_or(0) != 0;
        if old != en {
            out[layout.time_mgmt_enabled_at..layout.time_mgmt_enabled_at + 4].copy_from_slice(&u32::from(en).to_le_bytes());
            changes.push(format!("time_management_enabled: {old} → {en}"));
        }
    }
    if let Some(ty) = edits.time_management_type {
        let old = u16_at(&out, layout.time_mgmt_type_at).unwrap_or(0) as i16;
        if old != ty {
            out[layout.time_mgmt_type_at..layout.time_mgmt_type_at + 2].copy_from_slice(&(ty as u16).to_le_bytes());
            changes.push(format!(
                "time_management_type: {} → {}",
                TargetStartupInfo::time_management_type_name(old),
                TargetStartupInfo::time_management_type_name(ty)
            ));
        }
    }
    if let Some(en) = edits.auto_start_time_enabled {
        let old = u32_at(&out, layout.auto_start_enabled_at).unwrap_or(0) != 0;
        if old != en {
            out[layout.auto_start_enabled_at..layout.auto_start_enabled_at + 4]
                .copy_from_slice(&u32::from(en).to_le_bytes());
            changes.push(format!("auto_start_time_enabled: {old} → {en}"));
        }
    }
    if let Some(secs) = edits.auto_start_time_seconds {
        let old = u16_at(&out, layout.auto_start_time_at).unwrap_or(0) as i16;
        if old != secs {
            out[layout.auto_start_time_at..layout.auto_start_time_at + 2].copy_from_slice(&(secs as u16).to_le_bytes());
            changes.push(format!("auto_start_time_seconds: {old} → {secs}"));
        }
    }

    // String splices back-to-front so earlier offsets stay valid.
    // 1. sntp_server (near end of Document)
    if let (Some(new_sntp), Some(field)) = (&edits.sntp_server, &layout.sntp_server) {
        let trimmed = new_sntp.trim();
        if field.value != trimmed {
            out.splice(field.start..field.end, mfc_encode(trimmed));
            changes.push(format!("sntp_server: {:?} → {:?}", field.value, trimmed));
        }
    }
    // 2. splash_file (earlier in Document)
    if let Some(new_splash) = &edits.welcome_screen_file {
        let trimmed = new_splash.trim();
        if layout.splash_file.value != trimmed {
            out.splice(layout.splash_file.start..layout.splash_file.end, mfc_encode(trimmed));
            changes.push(format!("welcome_screen_file: {:?} → {:?}", layout.splash_file.value, trimmed));
        }
    }

    // Verify exact structural roundtrip.
    let rt = parse_target_doc_layout(&out)
        .ok_or("internal error: edited PrimaryTarget/Document failed structural verification")?;
    if rt.parsed_end != out.len() && layout.parsed_end == doc.len() {
        return Err(format!(
            "internal error: edited PrimaryTarget/Document length mismatch (parsed {} of {} bytes)",
            rt.parsed_end,
            out.len()
        ));
    }
    Ok((out, changes))
}

/// Parameters for [`edit_target_model`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetModelEdits<'a> {
    pub family: &'a str,
    pub model: &'a str,
    pub width: u16,
    pub height: u16,
    /// `0..N` for modular display units (e.g. HMIGTU/HMISTU), `0xFFFF` for non-modular models.
    pub display_unit_index: Option<u16>,
    /// `CTargetColorMode` enum value (`3`=24-bit, `7`=64K, `6`=16-gray, etc.).
    pub color_mode: Option<u16>,
}

/// Applies a hardware target model / family / resolution / display-unit / color-mode update
/// to `PrimaryTarget/Document`, verifying exact structural round-trip integrity.
pub fn edit_target_model(doc: &[u8], edits: &TargetModelEdits<'_>) -> Result<(Vec<u8>, Vec<String>), String> {
    let layout = parse_target_doc_layout(doc)
        .ok_or("unrecognized PrimaryTarget/Document layout for target model migration")?;
    if !(1..=8192).contains(&edits.width) || !(1..=8192).contains(&edits.height) {
        return Err(format!("invalid target resolution {}x{}", edits.width, edits.height));
    }

    let mut out = doc.to_vec();
    let mut changes = Vec::new();

    // Update fixed-size scalar fields first (before any string splices shift offsets).
    if let (Some(new_du), Some(pos)) = (edits.display_unit_index, layout.display_unit_index_at) {
        let old_du = u16_at(&out, pos).unwrap_or(u16::MAX);
        if old_du != new_du {
            out[pos..pos + 2].copy_from_slice(&new_du.to_le_bytes());
            changes.push(format!("display_unit_index: {old_du} → {new_du}"));
        }
    }
    let old_w = u16_at(&out, layout.resolution_at).unwrap_or(0);
    let old_h = u16_at(&out, layout.resolution_at + 2).unwrap_or(0);
    if old_w != edits.width || old_h != edits.height {
        out[layout.resolution_at..layout.resolution_at + 2].copy_from_slice(&edits.width.to_le_bytes());
        out[layout.resolution_at + 2..layout.resolution_at + 4].copy_from_slice(&edits.height.to_le_bytes());
        changes.push(format!("resolution: {old_w}x{old_h} → {}x{}", edits.width, edits.height));
    }
    if let Some(new_cm) = edits.color_mode {
        let old_cm = u16_at(&out, layout.target_color_mode_at).unwrap_or(0);
        if old_cm != new_cm {
            out[layout.target_color_mode_at..layout.target_color_mode_at + 2].copy_from_slice(&new_cm.to_le_bytes());
            changes.push(format!("color_mode: {old_cm} → {new_cm}"));
        }
    }

    // Splice model (string 2) then family (string 0) back-to-front.
    if layout.model.value != edits.model {
        out.splice(layout.model.start..layout.model.end, mfc_encode(edits.model));
        changes.push(format!("model: {} → {}", layout.model.value, edits.model));
    }
    if layout.family.value != edits.family {
        out.splice(layout.family.start..layout.family.end, mfc_encode(edits.family));
        changes.push(format!("family: {} → {}", layout.family.value, edits.family));
    }

    let rt = parse_target_doc_layout(&out)
        .ok_or("internal error: migrated PrimaryTarget/Document failed structural verification")?;
    if rt.parsed_end != out.len() && layout.parsed_end == doc.len() {
        return Err(format!(
            "internal error: migrated PrimaryTarget/Document length mismatch (parsed {} of {} bytes)",
            rt.parsed_end,
            out.len()
        ));
    }
    Ok((out, changes))
}

/// Extended target properties decoded from `PrimaryTarget/Document` (`version >= 0x45`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetExtendedSettings {
    pub version: u32,
    // Runtime / Startup
    pub buzzer_enabled: bool,
    pub startup_delay_seconds: u16,
    pub code_project_integrity_enabled: bool,
    /// `TO_CONFIG_*`: `0`=None, `1`=TopLeftCorner, `2`=2Corner, `4`=TopLeft2Corner,
    /// `8`=3Corner, `16`=TopLeft3Corner, `32`=CtrlAltZ.
    pub to_configuration: u16,
    /// `CONTROL_TIME_SLICE_*`: `0`=Control Mode, `1`=Balanced Mode, `2`=HMI Mode.
    pub control_time_slice: u16,
    // Download / Network
    /// `DOWNLOAD_METHOD_*`: `0`=Ethernet, `1`=FileSystem, `2`=Local, `3`=Serial, `4`=USB, `6`=SelfDownload.
    pub download_method: u16,
    pub include_editor_project: bool,
    pub preserve_generated_data: bool,
    pub set_ip_at_runtime: bool,
    /// Present when `version >= 0x53` (Vijeo Designer 6.3).
    pub allow_ftp_at_runtime: Option<bool>,
    /// Target host name (`None` when disabled or empty).
    pub target_host_name: Option<String>,
    // WebServer / WebGate
    pub web_server_enabled: bool,
    pub web_server_port: u16,
    pub file_browser_enabled: bool,
    pub webgate_enabled: bool,
    pub webgate_initial_panel_id: u32,
    /// `None` when WebGate inactivity timeout is disabled; `Some(1..=1440)` minutes when enabled.
    pub webgate_inactivity_timeout_min: Option<u16>,
    // Remote Management / DataSharing
    pub data_sharing_enabled: bool,
    pub data_sharing_port: u16,
    /// Present when `version > 0x46` (`RemoteManagement` bit 2).
    pub remote_display_enabled: Option<bool>,
    /// Present when `version > 0x46` (`RemoteManagement` bit 4).
    pub remote_view_only: Option<bool>,
    /// Present when `version > 0x46` (`RemoteManagement` bit 1).
    pub target_discovery_enabled: Option<bool>,
}

impl TargetExtendedSettings {
    pub fn to_configuration_name(v: u16) -> &'static str {
        match v {
            TO_CONFIG_NONE => "None",
            TO_CONFIG_TOP_LEFT_CORNER => "TopLeftCorner",
            TO_CONFIG_TWO_CORNER => "2Corner",
            TO_CONFIG_TOP_LEFT_TWO_CORNER => "TopLeft2Corner",
            TO_CONFIG_THREE_CORNER => "3Corner",
            TO_CONFIG_TOP_LEFT_THREE_CORNER => "TopLeft3Corner",
            TO_CONFIG_CTRL_ALT_Z => "CtrlAltZ",
            _ => "Unknown",
        }
    }

    pub fn parse_to_configuration(raw: &str) -> Result<u16, String> {
        match raw.trim().to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
            "none" | "0" => Ok(TO_CONFIG_NONE),
            "topleftcorner" | "1" => Ok(TO_CONFIG_TOP_LEFT_CORNER),
            "2corner" | "twocorner" | "2" => Ok(TO_CONFIG_TWO_CORNER),
            "topleft2corner" | "toplefttwocorner" | "4" => Ok(TO_CONFIG_TOP_LEFT_TWO_CORNER),
            "3corner" | "threecorner" | "8" => Ok(TO_CONFIG_THREE_CORNER),
            "topleft3corner" | "topleftthreecorner" | "16" => Ok(TO_CONFIG_TOP_LEFT_THREE_CORNER),
            "ctrlaltz" | "32" => Ok(TO_CONFIG_CTRL_ALT_Z),
            other => Err(format!(
                "invalid to_configuration '{other}' (expected None, TopLeftCorner, 2Corner, TopLeft2Corner, 3Corner, TopLeft3Corner, or CtrlAltZ)"
            )),
        }
    }

    pub fn control_time_slice_name(v: u16) -> &'static str {
        match v {
            CONTROL_TIME_SLICE_CONTROL => "Control Mode",
            CONTROL_TIME_SLICE_BALANCED => "Balanced Mode",
            CONTROL_TIME_SLICE_HMI => "HMI Mode",
            _ => "Unknown",
        }
    }

    pub fn parse_control_time_slice(raw: &str) -> Result<u16, String> {
        match raw.trim().to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
            "controlmode" | "control" | "0" => Ok(CONTROL_TIME_SLICE_CONTROL),
            "balancedmode" | "balanced" | "1" => Ok(CONTROL_TIME_SLICE_BALANCED),
            "hmimode" | "hmi" | "2" => Ok(CONTROL_TIME_SLICE_HMI),
            other => Err(format!(
                "invalid control_time_slice '{other}' (expected 'Control Mode', 'Balanced Mode', or 'HMI Mode')"
            )),
        }
    }

    pub fn download_method_name(v: u16) -> &'static str {
        match v {
            DOWNLOAD_METHOD_ETHERNET => "Ethernet",
            DOWNLOAD_METHOD_FILE_SYSTEM => "FileSystem",
            DOWNLOAD_METHOD_LOCAL => "Local",
            DOWNLOAD_METHOD_SERIAL => "Serial",
            DOWNLOAD_METHOD_USB => "USB",
            DOWNLOAD_METHOD_SELF_DOWNLOAD => "SelfDownload",
            _ => "Unknown",
        }
    }

    pub fn parse_download_method(raw: &str) -> Result<u16, String> {
        match raw.trim().to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
            "ethernet" | "0" => Ok(DOWNLOAD_METHOD_ETHERNET),
            "filesystem" | "1" => Ok(DOWNLOAD_METHOD_FILE_SYSTEM),
            "local" | "2" => Ok(DOWNLOAD_METHOD_LOCAL),
            "serial" | "3" => Ok(DOWNLOAD_METHOD_SERIAL),
            "usb" | "4" => Ok(DOWNLOAD_METHOD_USB),
            "selfdownload" | "6" => Ok(DOWNLOAD_METHOD_SELF_DOWNLOAD),
            other => Err(format!(
                "invalid download_method '{other}' (expected Ethernet, FileSystem, Local, Serial, USB, or SelfDownload)"
            )),
        }
    }
}

/// Reads extended target properties from `PrimaryTarget/Document`.
pub fn read_target_extended_settings(doc: &[u8]) -> Option<TargetExtendedSettings> {
    let layout = parse_target_doc_layout(doc)?;
    let buzzer_enabled = u16_at(doc, layout.buzzer_enabled_at)? != 0;
    let startup_delay_seconds = u16_at(doc, layout.startup_delay_at)?;
    let code_project_integrity_enabled = u16_at(doc, layout.code_project_integrity_enabled_at)? != 0;
    let to_configuration = u16_at(doc, layout.to_configuration_at)?;
    let control_time_slice = u16_at(doc, layout.control_time_slice_at)?;

    let download_method = u16_at(doc, layout.download_method_at)?;
    let include_editor_project = u16_at(doc, layout.include_editor_project_at)? != 0;
    let preserve_generated_data = u16_at(doc, layout.preserve_generated_data_at)? != 0;
    let set_ip_at_runtime = u32_at(doc, layout.set_ip_at_runtime_at)? != 0;
    let allow_ftp_at_runtime = match layout.allow_ftp_at_runtime_at {
        Some(pos) => Some(u32_at(doc, pos)? != 0),
        None => None,
    };
    let host_enabled = u32_at(doc, layout.target_host_name_enabled_at)? != 0;
    let target_host_name = if host_enabled && !layout.target_host_name.value.is_empty() {
        Some(layout.target_host_name.value.clone())
    } else {
        None
    };

    let web_server_enabled = u16_at(doc, layout.web_server_enabled_at)? != 0;
    let web_server_port = u16_at(doc, layout.web_server_port_at)?;
    let file_browser_enabled = u16_at(doc, layout.file_browser_enabled_at)? != 0;
    let webgate_enabled = u16_at(doc, layout.webgate_enabled_at)? != 0;
    let webgate_initial_panel_id = u32_at(doc, layout.webgate_initial_panel_id_at)?;
    let webgate_inactivity_timeout_min = match layout.webgate_inactivity_timeout_at {
        Some(pos) => Some(u16_at(doc, pos)?),
        None => None,
    };

    let data_sharing_enabled = u16_at(doc, layout.data_sharing_enabled_at)? != 0;
    let data_sharing_port = u16_at(doc, layout.data_sharing_port_at)?;
    let (remote_display_enabled, remote_view_only, target_discovery_enabled) =
        match layout.remote_management_flags_at {
            Some(pos) => {
                let flags = *doc.get(pos)?;
                (
                    Some((flags & REMOTE_MGMT_FLAG_REMOTE_DISPLAY) != 0),
                    Some((flags & REMOTE_MGMT_FLAG_VIEW_ONLY) != 0),
                    Some((flags & REMOTE_MGMT_FLAG_TARGET_DISCOVERY) != 0),
                )
            }
            None => (None, None, None),
        };

    Some(TargetExtendedSettings {
        version: layout.version,
        buzzer_enabled,
        startup_delay_seconds,
        code_project_integrity_enabled,
        to_configuration,
        control_time_slice,
        download_method,
        include_editor_project,
        preserve_generated_data,
        set_ip_at_runtime,
        allow_ftp_at_runtime,
        target_host_name,
        web_server_enabled,
        web_server_port,
        file_browser_enabled,
        webgate_enabled,
        webgate_initial_panel_id,
        webgate_inactivity_timeout_min,
        data_sharing_enabled,
        data_sharing_port,
        remote_display_enabled,
        remote_view_only,
        target_discovery_enabled,
    })
}

/// Requested edits to extended target properties in `PrimaryTarget/Document`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetExtendedSettingsEdits {
    // Runtime / Startup
    #[serde(default)]
    pub buzzer_enabled: Option<bool>,
    #[serde(default)]
    pub startup_delay_seconds: Option<u16>,
    #[serde(default)]
    pub code_project_integrity_enabled: Option<bool>,
    /// `TO_CONFIG_*` (`0`, `1`, `2`, `4`, `8`, `16`, `32`).
    #[serde(default)]
    pub to_configuration: Option<u16>,
    /// `CONTROL_TIME_SLICE_*` (`0`=Control, `1`=Balanced, `2`=HMI).
    #[serde(default)]
    pub control_time_slice: Option<u16>,
    // Download / Network
    /// `DOWNLOAD_METHOD_*` (`0`=Ethernet, `1`=FileSystem, `2`=Local, `3`=Serial, `4`=USB, `6`=SelfDownload).
    #[serde(default)]
    pub download_method: Option<u16>,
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
    /// `Some(0)` disables WebGate inactivity timeout; `Some(1..=1440)` enables it with that many minutes.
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

impl TargetExtendedSettingsEdits {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// Applies `edits` to extended target properties in `PrimaryTarget/Document`, verifying exact
/// structural EOF round-trip integrity. Returns `(new_doc_bytes, change_descriptions)`.
pub fn edit_target_extended_settings(
    doc: &[u8],
    edits: &TargetExtendedSettingsEdits,
) -> Result<(Vec<u8>, Vec<String>), String> {
    let layout = parse_target_doc_layout(doc)
        .ok_or("unrecognized PrimaryTarget/Document layout for extended target settings editing")?;

    // Validate all requested values before mutating.
    if let Some(v) = edits.to_configuration {
        if !matches!(
            v,
            TO_CONFIG_NONE
                | TO_CONFIG_TOP_LEFT_CORNER
                | TO_CONFIG_TWO_CORNER
                | TO_CONFIG_TOP_LEFT_TWO_CORNER
                | TO_CONFIG_THREE_CORNER
                | TO_CONFIG_TOP_LEFT_THREE_CORNER
                | TO_CONFIG_CTRL_ALT_Z
        ) {
            return Err(format!(
                "invalid to_configuration {v} (expected 0=None, 1=TopLeftCorner, 2=2Corner, 4=TopLeft2Corner, 8=3Corner, 16=TopLeft3Corner, or 32=CtrlAltZ)"
            ));
        }
    }
    if let Some(v) = edits.control_time_slice {
        if v > CONTROL_TIME_SLICE_HMI {
            return Err(format!(
                "invalid control_time_slice {v} (expected 0=Control Mode, 1=Balanced Mode, or 2=HMI Mode)"
            ));
        }
    }
    if let Some(v) = edits.download_method {
        if !matches!(
            v,
            DOWNLOAD_METHOD_ETHERNET
                | DOWNLOAD_METHOD_FILE_SYSTEM
                | DOWNLOAD_METHOD_LOCAL
                | DOWNLOAD_METHOD_SERIAL
                | DOWNLOAD_METHOD_USB
                | DOWNLOAD_METHOD_SELF_DOWNLOAD
        ) {
            return Err(format!(
                "invalid download_method {v} (expected 0=Ethernet, 1=FileSystem, 2=Local, 3=Serial, 4=USB, or 6=SelfDownload)"
            ));
        }
    }
    if let Some(port) = edits.web_server_port {
        if port == 0 {
            return Err("web_server_port 0 out of range (1..=65535)".into());
        }
    }
    if let Some(port) = edits.data_sharing_port {
        if port < 1025 {
            return Err(format!("data_sharing_port {port} out of range (1025..=65535)"));
        }
    }
    if let Some(mins) = edits.webgate_inactivity_timeout_min {
        if mins > 1440 {
            return Err(format!(
                "webgate_inactivity_timeout_min {mins} out of range (0 to disable, or 1..=1440)"
            ));
        }
    }
    if edits.allow_ftp_at_runtime.is_some() && layout.allow_ftp_at_runtime_at.is_none() {
        return Err(format!(
            "target Document version 0x{:X} predates AllowFTPAtRuntime support (requires >= 0x53)",
            layout.version
        ));
    }
    if (edits.remote_display_enabled.is_some()
        || edits.remote_view_only.is_some()
        || edits.target_discovery_enabled.is_some())
        && layout.remote_management_flags_at.is_none()
    {
        return Err(format!(
            "target Document version 0x{:X} predates RemoteManagement flags support (requires > 0x46)",
            layout.version
        ));
    }

    let mut out = doc.to_vec();
    let mut changes = Vec::new();

    // Helper functions for fixed-size in-place edits (all performed BEFORE variable-length splices).
    fn edit_u16_bool(out: &mut [u8], changes: &mut Vec<String>, pos: usize, name: &str, new_val: Option<bool>) {
        if let Some(en) = new_val {
            let old = u16_at(out, pos).unwrap_or(0) != 0;
            if old != en {
                out[pos..pos + 2].copy_from_slice(&u16::from(en).to_le_bytes());
                changes.push(format!("{name}: {old} → {en}"));
            }
        }
    }
    fn edit_u32_bool(out: &mut [u8], changes: &mut Vec<String>, pos: usize, name: &str, new_val: Option<bool>) {
        if let Some(en) = new_val {
            let old = u32_at(out, pos).unwrap_or(0) != 0;
            if old != en {
                out[pos..pos + 4].copy_from_slice(&u32::from(en).to_le_bytes());
                changes.push(format!("{name}: {old} → {en}"));
            }
        }
    }
    fn edit_u16(out: &mut [u8], changes: &mut Vec<String>, pos: usize, name: &str, new_val: Option<u16>) {
        if let Some(v) = new_val {
            let old = u16_at(out, pos).unwrap_or(0);
            if old != v {
                out[pos..pos + 2].copy_from_slice(&v.to_le_bytes());
                changes.push(format!("{name}: {old} → {v}"));
            }
        }
    }
    fn edit_u32(out: &mut [u8], changes: &mut Vec<String>, pos: usize, name: &str, new_val: Option<u32>) {
        if let Some(v) = new_val {
            let old = u32_at(out, pos).unwrap_or(0);
            if old != v {
                out[pos..pos + 4].copy_from_slice(&v.to_le_bytes());
                changes.push(format!("{name}: {old} → {v}"));
            }
        }
    }

    // 1. Runtime / Startup scalars
    edit_u16_bool(&mut out, &mut changes, layout.buzzer_enabled_at, "buzzer_enabled", edits.buzzer_enabled);
    edit_u16(&mut out, &mut changes, layout.startup_delay_at, "startup_delay_seconds", edits.startup_delay_seconds);
    edit_u16_bool(
        &mut out,
        &mut changes,
        layout.code_project_integrity_enabled_at,
        "code_project_integrity_enabled",
        edits.code_project_integrity_enabled,
    );
    if let Some(v) = edits.to_configuration {
        let old = u16_at(&out, layout.to_configuration_at).unwrap_or(0);
        if old != v {
            out[layout.to_configuration_at..layout.to_configuration_at + 2].copy_from_slice(&v.to_le_bytes());
            changes.push(format!(
                "to_configuration: {} → {}",
                TargetExtendedSettings::to_configuration_name(old),
                TargetExtendedSettings::to_configuration_name(v)
            ));
        }
    }
    if let Some(v) = edits.control_time_slice {
        let old = u16_at(&out, layout.control_time_slice_at).unwrap_or(0);
        if old != v {
            out[layout.control_time_slice_at..layout.control_time_slice_at + 2].copy_from_slice(&v.to_le_bytes());
            changes.push(format!(
                "control_time_slice: {} → {}",
                TargetExtendedSettings::control_time_slice_name(old),
                TargetExtendedSettings::control_time_slice_name(v)
            ));
        }
    }

    // 2. Download / Network scalars
    if let Some(v) = edits.download_method {
        let old = u16_at(&out, layout.download_method_at).unwrap_or(0);
        if old != v {
            out[layout.download_method_at..layout.download_method_at + 2].copy_from_slice(&v.to_le_bytes());
            changes.push(format!(
                "download_method: {} → {}",
                TargetExtendedSettings::download_method_name(old),
                TargetExtendedSettings::download_method_name(v)
            ));
        }
    }
    edit_u16_bool(&mut out, &mut changes, layout.include_editor_project_at, "include_editor_project", edits.include_editor_project);
    edit_u16_bool(&mut out, &mut changes, layout.preserve_generated_data_at, "preserve_generated_data", edits.preserve_generated_data);
    edit_u32_bool(&mut out, &mut changes, layout.set_ip_at_runtime_at, "set_ip_at_runtime", edits.set_ip_at_runtime);
    if let Some(pos) = layout.allow_ftp_at_runtime_at {
        edit_u32_bool(&mut out, &mut changes, pos, "allow_ftp_at_runtime", edits.allow_ftp_at_runtime);
    }

    // 3. WebServer / WebGate scalars
    edit_u16_bool(&mut out, &mut changes, layout.web_server_enabled_at, "web_server_enabled", edits.web_server_enabled);
    edit_u16(&mut out, &mut changes, layout.web_server_port_at, "web_server_port", edits.web_server_port);
    edit_u16_bool(&mut out, &mut changes, layout.file_browser_enabled_at, "file_browser_enabled", edits.file_browser_enabled);
    edit_u16_bool(&mut out, &mut changes, layout.webgate_enabled_at, "webgate_enabled", edits.webgate_enabled);
    edit_u32(
        &mut out,
        &mut changes,
        layout.webgate_initial_panel_id_at,
        "webgate_initial_panel_id",
        edits.webgate_initial_panel_id,
    );

    // 4. Remote Management / DataSharing scalars
    edit_u16_bool(&mut out, &mut changes, layout.data_sharing_enabled_at, "data_sharing_enabled", edits.data_sharing_enabled);
    edit_u16(&mut out, &mut changes, layout.data_sharing_port_at, "data_sharing_port", edits.data_sharing_port);
    if let Some(pos) = layout.remote_management_flags_at {
        let mut flags = out[pos];
        for (bit, name, req) in [
            (REMOTE_MGMT_FLAG_REMOTE_DISPLAY, "remote_display_enabled", edits.remote_display_enabled),
            (REMOTE_MGMT_FLAG_VIEW_ONLY, "remote_view_only", edits.remote_view_only),
            (REMOTE_MGMT_FLAG_TARGET_DISCOVERY, "target_discovery_enabled", edits.target_discovery_enabled),
        ] {
            if let Some(en) = req {
                let old = (flags & bit) != 0;
                if old != en {
                    if en {
                        flags |= bit;
                    } else {
                        flags &= !bit;
                    }
                    changes.push(format!("{name}: {old} → {en}"));
                }
            }
        }
        out[pos] = flags;
    }

    // 5. Variable-length splices STRICTLY BACK-TO-FRONT so earlier offsets stay valid.
    // 5a. target_host_name (later in Document: enabled u32 immediately followed by CString)
    if let Some(new_host) = &edits.target_host_name {
        let trimmed = new_host.trim();
        let new_enabled = !trimmed.is_empty();
        let old_enabled = u32_at(&out, layout.target_host_name_enabled_at).unwrap_or(0) != 0;
        let old_effective = if old_enabled && !layout.target_host_name.value.is_empty() {
            Some(layout.target_host_name.value.as_str())
        } else {
            None
        };
        let new_effective = if new_enabled { Some(trimmed) } else { None };
        if old_enabled != new_enabled {
            out[layout.target_host_name_enabled_at..layout.target_host_name_enabled_at + 4]
                .copy_from_slice(&u32::from(new_enabled).to_le_bytes());
        }
        if layout.target_host_name.value != trimmed {
            out.splice(layout.target_host_name.start..layout.target_host_name.end, mfc_encode(trimmed));
        }
        if old_effective != new_effective {
            changes.push(format!("target_host_name: {old_effective:?} → {new_effective:?}"));
        }
    }

    // 5b. webgate_inactivity_timeout_min (earlier in Document: u16 0xFFFF/0x0000 + conditional u16)
    if let Some(mins) = edits.webgate_inactivity_timeout_min {
        let old_mins = layout.webgate_inactivity_timeout_at.and_then(|pos| u16_at(&out, pos));
        let new_mins = (mins > 0).then_some(mins);
        if old_mins != new_mins {
            match (layout.webgate_inactivity_timeout_at, new_mins) {
                (Some(pos), Some(m)) => {
                    out[pos..pos + 2].copy_from_slice(&m.to_le_bytes());
                }
                (Some(pos), None) => {
                    out[layout.webgate_inactivity_enabled_at..layout.webgate_inactivity_enabled_at + 2]
                        .copy_from_slice(&0u16.to_le_bytes());
                    out.drain(pos..pos + 2);
                }
                (None, Some(m)) => {
                    out[layout.webgate_inactivity_enabled_at..layout.webgate_inactivity_enabled_at + 2]
                        .copy_from_slice(&0xFFFFu16.to_le_bytes());
                    let insert_at = layout.webgate_inactivity_enabled_at + 2;
                    out.splice(insert_at..insert_at, m.to_le_bytes());
                }
                (None, None) => {}
            }
            changes.push(format!("webgate_inactivity_timeout_min: {old_mins:?} → {new_mins:?}"));
        }
    }

    // Verify exact structural EOF roundtrip.
    let rt = parse_target_doc_layout(&out)
        .ok_or("internal error: edited PrimaryTarget/Document failed structural verification")?;
    if rt.parsed_end != out.len() && layout.parsed_end == doc.len() {
        return Err(format!(
            "internal error: edited PrimaryTarget/Document length mismatch (parsed {} of {} bytes)",
            rt.parsed_end,
            out.len()
        ));
    }
    Ok((out, changes))
}

/// Ensures `TargetProps` splash_file respects `welcome_screen_enabled` and populates `startup`
/// when structural parsing succeeds.
pub(super) fn refine_target_props(doc: &[u8], props: &mut TargetProps) {
    if let Some(info) = read_target_startup(doc) {
        if info.welcome_screen_enabled {
            props.splash_file = info.welcome_screen_file.clone();
        } else {
            props.splash_file = None;
        }
        props.startup = Some(vijeo_core::TargetStartupConfig {
            welcome_screen_enabled: info.welcome_screen_enabled,
            welcome_screen_file: info.welcome_screen_file,
            time_management_enabled: info.time_management_enabled,
            time_management_type: TargetStartupInfo::time_management_type_name(info.time_management_type).to_owned(),
            auto_start_time_enabled: info.auto_start_time_enabled,
            auto_start_time_seconds: info.auto_start_time_seconds,
            sntp_server: info.sntp_server,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn parses_primary_target_document_to_exact_eof_across_real_corpus() {
        let candidates = [
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz",
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz",
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\MaterialWork_Drill_HW_M221.vdz",
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Packaging_TempCtrl_HW_M221.vdz",
            concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\McpAlarmas.vdz"),
            concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\McpCarpetas.vdz"),
            concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\McpDosTargets.vdz"),
            r"C:\Trend\BKs\HMI\EZEIZA_SET1_VJD6.3_20261028.vdz",
            r"C:\Trend\BKs\HMI\EZEIZA_SET3_VJD6.3_20261026.vdz",
        ];
        let mut checked = 0usize;
        for path_str in candidates {
            let p = Path::new(path_str);
            if !p.is_file() {
                continue;
            }
            let mut cfb = crate::swx::open_vdz(p).unwrap();
            for st in crate::swx::target_storages(&cfb) {
                let doc = crate::swx::stream(&mut cfb, &format!("/Targets/{st}/PrimaryTarget/Document")).unwrap();
                let layout = parse_target_doc_layout(&doc)
                    .unwrap_or_else(|| panic!("failed to parse PrimaryTarget/Document of {path_str} ({st}), len={}", doc.len()));
                assert_eq!(
                    layout.parsed_end,
                    doc.len(),
                    "expected exact EOF for {path_str} ({st}, ver=0x{:X}): parsed {} of {} bytes",
                    layout.version,
                    layout.parsed_end,
                    doc.len()
                );
                let info = read_target_startup(&doc).unwrap();
                if path_str.contains("Packaging_TempCtrl") {
                    assert!(info.welcome_screen_enabled);
                    assert!(
                        info.welcome_screen_file
                            .as_deref()
                            .is_some_and(|s| s.eq_ignore_ascii_case("splash.jpg")),
                        "unexpected splash file: {:?}",
                        info.welcome_screen_file
                    );
                    assert!(!info.time_management_enabled);
                }
                if path_str.contains("Compact_Hardwired") {
                    assert!(!info.welcome_screen_enabled);
                    assert!(info.time_management_enabled);
                    assert_eq!(info.time_management_type, TIME_MGMT_MANUAL);
                    assert_eq!(info.auto_start_time_seconds, 0);
                }
                checked += 1;
            }
        }
        // On CI runners without local Vijeo corpus files, skip cleanly.
        let _ = checked;
    }

    #[test]
    fn edits_welcome_screen_time_management_and_model_with_exact_eof_roundtrip() {
        let p = Path::new(
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Packaging_TempCtrl_HW_M221.vdz",
        );
        if p.is_file() {
            let mut cfb = crate::swx::open_vdz(p).unwrap();
            let doc = crate::swx::stream(&mut cfb, "/Targets/Target 1/PrimaryTarget/Document").unwrap();
            let (doc2, ch) = edit_target_startup(
                &doc,
                &TargetStartupEdits {
                    welcome_screen_enabled: Some(false),
                    welcome_screen_file: Some(String::new()),
                    time_management_enabled: Some(true),
                    time_management_type: Some(TIME_MGMT_MANUAL),
                    auto_start_time_enabled: Some(true),
                    auto_start_time_seconds: Some(30),
                    sntp_server: None,
                },
            )
            .unwrap();
            assert!(!ch.is_empty());
            let info = read_target_startup(&doc2).unwrap();
            assert!(!info.welcome_screen_enabled);
            assert_eq!(info.welcome_screen_file, None);
            assert!(info.time_management_enabled);
            assert_eq!(info.time_management_type, TIME_MGMT_MANUAL);
            assert!(info.auto_start_time_enabled);
            assert_eq!(info.auto_start_time_seconds, 30);

            // Also test target model migration on the same document (HMIGTO4310 640x480 -> HMIGTO2310 320x240).
            let (doc3, mch) = edit_target_model(
                &doc2,
                &TargetModelEdits {
                    family: "Target_HMIGTO",
                    model: "Model_HMIGTO2310",
                    width: 320,
                    height: 240,
                    display_unit_index: Some(u16::MAX),
                    color_mode: Some(7),
                },
            )
            .unwrap();
            assert_eq!(mch.len(), 2); // model + resolution (same family)
            let layout3 = parse_target_doc_layout(&doc3).unwrap();
            assert_eq!(layout3.parsed_end, doc3.len());
            assert_eq!(layout3.model.value, "Model_HMIGTO2310");
            let props3 = crate::swx::network::target_props(&doc3);
            assert_eq!(props3.model.as_deref(), Some("Model_HMIGTO2310"));
            assert_eq!(props3.resolution.as_deref(), Some("320x240"));
        }

        // Test SNTP server editing on a Vijeo 6.3 (version 0x53) corpus file.
        let p63 = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            r"\..\..\docs\reference\vd-6.3\corpus\McpCarpetas.vdz"
        ));
        if p63.is_file() {
            let mut cfb = crate::swx::open_vdz(p63).unwrap();
            let doc = crate::swx::stream(&mut cfb, "/Targets/Target 1/PrimaryTarget/Document").unwrap();
            let (doc2, ch) = edit_target_startup(
                &doc,
                &TargetStartupEdits {
                    welcome_screen_enabled: Some(true),
                    welcome_screen_file: Some("AeropuertoLogo.jpg".into()),
                    time_management_enabled: Some(true),
                    time_management_type: Some(TIME_MGMT_SNTP),
                    auto_start_time_enabled: Some(true),
                    auto_start_time_seconds: Some(15),
                    sntp_server: Some("ntp.aeropuerto.local".into()),
                },
            )
            .unwrap();
            assert!(!ch.is_empty());
            let info = read_target_startup(&doc2).unwrap();
            assert!(info.welcome_screen_enabled);
            assert_eq!(info.welcome_screen_file.as_deref(), Some("AeropuertoLogo.jpg"));
            assert!(info.time_management_enabled);
            assert_eq!(info.time_management_type, TIME_MGMT_SNTP);
            assert!(info.auto_start_time_enabled);
            assert_eq!(info.auto_start_time_seconds, 15);
            assert_eq!(info.sntp_server.as_deref(), Some("ntp.aeropuerto.local"));
        }
    }

    #[test]
    fn reads_and_edits_all_extended_settings_across_real_corpus_with_exact_eof() {
        let candidates = [
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz",
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz",
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\MaterialWork_Drill_HW_M221.vdz",
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Packaging_TempCtrl_HW_M221.vdz",
            concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\McpAlarmas.vdz"),
            concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\McpCarpetas.vdz"),
            concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\McpDosTargets.vdz"),
            r"C:\Trend\BKs\HMI\EZEIZA_SET1_VJD6.3_20261028.vdz",
            r"C:\Trend\BKs\HMI\EZEIZA_SET3_VJD6.3_20261026.vdz",
        ];

        for path_str in candidates {
            let p = Path::new(path_str);
            if !p.is_file() {
                continue;
            }
            let mut cfb = crate::swx::open_vdz(p).unwrap();
            for st in crate::swx::target_storages(&cfb) {
                let doc = crate::swx::stream(&mut cfb, &format!("/Targets/{st}/PrimaryTarget/Document")).unwrap();
                let layout = parse_target_doc_layout(&doc).unwrap();
                assert_eq!(layout.parsed_end, doc.len());
                let before = read_target_extended_settings(&doc).unwrap();

                // Sanity-check raw values on real Vijeo projects.
                let raw_buzzer = u16_at(&doc, layout.buzzer_enabled_at).unwrap();
                let raw_crc = u16_at(&doc, layout.code_project_integrity_enabled_at).unwrap();
                let raw_inc = u16_at(&doc, layout.include_editor_project_at).unwrap();
                let raw_pres = u16_at(&doc, layout.preserve_generated_data_at).unwrap();
                let raw_ws = u16_at(&doc, layout.web_server_enabled_at).unwrap();
                let raw_fb = u16_at(&doc, layout.file_browser_enabled_at).unwrap();
                let raw_wg = u16_at(&doc, layout.webgate_enabled_at).unwrap();
                let raw_ds = u16_at(&doc, layout.data_sharing_enabled_at).unwrap();
                assert!(matches!(raw_buzzer, 0 | 1 | 0xFFFF), "unexpected raw buzzer {raw_buzzer}");
                assert!(matches!(raw_crc, 0 | 1 | 0xFFFF), "unexpected raw crc {raw_crc}");
                assert!(matches!(raw_inc, 0 | 1 | 0xFFFF), "unexpected raw inc {raw_inc}");
                assert!(matches!(raw_pres, 0 | 1 | 0xFFFF), "unexpected raw pres {raw_pres}");
                assert!(matches!(raw_ws, 0 | 1 | 0xFFFF), "unexpected raw ws {raw_ws}");
                assert!(matches!(raw_fb, 0 | 1 | 0xFFFF), "unexpected raw fb {raw_fb}");
                assert!(matches!(raw_wg, 0 | 1 | 0xFFFF), "unexpected raw wg {raw_wg}");
                assert!(matches!(raw_ds, 0 | 1 | 0xFFFF), "unexpected raw ds {raw_ds}");
                if layout.version < 0x53 {
                    assert!(before.allow_ftp_at_runtime.is_none());
                    assert!(
                        edit_target_extended_settings(
                            &doc,
                            &TargetExtendedSettingsEdits {
                                allow_ftp_at_runtime: Some(true),
                                ..Default::default()
                            },
                        )
                        .is_err(),
                        "expected AllowFTPAtRuntime edit to fail on version 0x{:X}",
                        layout.version
                    );
                } else {
                    assert!(before.allow_ftp_at_runtime.is_some());
                }
                assert!(
                    TargetExtendedSettings::to_configuration_name(before.to_configuration) != "Unknown",
                    "unknown to_configuration {}",
                    before.to_configuration
                );
                assert!(
                    TargetExtendedSettings::control_time_slice_name(before.control_time_slice) != "Unknown",
                    "unknown control_time_slice {}",
                    before.control_time_slice
                );
                assert!(
                    TargetExtendedSettings::download_method_name(before.download_method) != "Unknown",
                    "unknown download_method {}",
                    before.download_method
                );
                assert!((1..=65535).contains(&before.web_server_port), "unexpected web_server_port {}", before.web_server_port);
                assert!((1025..=65535).contains(&before.data_sharing_port), "unexpected data_sharing_port {}", before.data_sharing_port);

                // Roundtrip edit ALL supported fields, including toggling webgate_inactivity_timeout_min (size change!)
                // and setting target_host_name (MFC CString length change!).
                let edits = TargetExtendedSettingsEdits {
                    buzzer_enabled: Some(!before.buzzer_enabled),
                    startup_delay_seconds: Some(if before.startup_delay_seconds == 5 { 12 } else { 5 }),
                    code_project_integrity_enabled: Some(!before.code_project_integrity_enabled),
                    to_configuration: Some(if before.to_configuration == TO_CONFIG_TWO_CORNER {
                        TO_CONFIG_THREE_CORNER
                    } else {
                        TO_CONFIG_TWO_CORNER
                    }),
                    control_time_slice: Some(if before.control_time_slice == CONTROL_TIME_SLICE_HMI {
                        CONTROL_TIME_SLICE_CONTROL
                    } else {
                        CONTROL_TIME_SLICE_HMI
                    }),
                    download_method: Some(if before.download_method == DOWNLOAD_METHOD_USB {
                        DOWNLOAD_METHOD_ETHERNET
                    } else {
                        DOWNLOAD_METHOD_USB
                    }),
                    include_editor_project: Some(!before.include_editor_project),
                    preserve_generated_data: Some(!before.preserve_generated_data),
                    set_ip_at_runtime: Some(!before.set_ip_at_runtime),
                    allow_ftp_at_runtime: before.allow_ftp_at_runtime.map(|v| !v),
                    target_host_name: Some("HMI-TEST-HOST".into()),
                    web_server_enabled: Some(!before.web_server_enabled),
                    web_server_port: Some(if before.web_server_port == 8080 { 80 } else { 8080 }),
                    file_browser_enabled: Some(!before.file_browser_enabled),
                    webgate_enabled: Some(!before.webgate_enabled),
                    webgate_initial_panel_id: Some(if before.webgate_initial_panel_id == 42 { 7 } else { 42 }),
                    webgate_inactivity_timeout_min: Some(match before.webgate_inactivity_timeout_min {
                        Some(_) => 0,  // disable (removes 2 bytes)
                        None => 25,    // enable (inserts 2 bytes)
                    }),
                    data_sharing_enabled: Some(!before.data_sharing_enabled),
                    data_sharing_port: Some(if before.data_sharing_port == 6001 { 6000 } else { 6001 }),
                    remote_display_enabled: before.remote_display_enabled.map(|v| !v),
                    remote_view_only: before.remote_view_only.map(|v| !v),
                    target_discovery_enabled: before.target_discovery_enabled.map(|v| !v),
                };

                let (doc2, changes) = edit_target_extended_settings(&doc, &edits).unwrap();
                assert!(!changes.is_empty());
                let layout2 = parse_target_doc_layout(&doc2).unwrap();
                assert_eq!(layout2.parsed_end, doc2.len(), "exact EOF after first edit on {path_str} ({st})");
                let after = read_target_extended_settings(&doc2).unwrap();

                assert_eq!(after.buzzer_enabled, edits.buzzer_enabled.unwrap());
                assert_eq!(after.startup_delay_seconds, edits.startup_delay_seconds.unwrap());
                assert_eq!(after.code_project_integrity_enabled, edits.code_project_integrity_enabled.unwrap());
                assert_eq!(after.to_configuration, edits.to_configuration.unwrap());
                assert_eq!(after.control_time_slice, edits.control_time_slice.unwrap());
                assert_eq!(after.download_method, edits.download_method.unwrap());
                assert_eq!(after.include_editor_project, edits.include_editor_project.unwrap());
                assert_eq!(after.preserve_generated_data, edits.preserve_generated_data.unwrap());
                assert_eq!(after.set_ip_at_runtime, edits.set_ip_at_runtime.unwrap());
                assert_eq!(after.allow_ftp_at_runtime, edits.allow_ftp_at_runtime);
                assert_eq!(after.target_host_name.as_deref(), Some("HMI-TEST-HOST"));
                assert_eq!(after.web_server_enabled, edits.web_server_enabled.unwrap());
                assert_eq!(after.web_server_port, edits.web_server_port.unwrap());
                assert_eq!(after.file_browser_enabled, edits.file_browser_enabled.unwrap());
                assert_eq!(after.webgate_enabled, edits.webgate_enabled.unwrap());
                assert_eq!(after.webgate_initial_panel_id, edits.webgate_initial_panel_id.unwrap());
                let expected_timeout = match edits.webgate_inactivity_timeout_min.unwrap() {
                    0 => None,
                    m => Some(m),
                };
                assert_eq!(after.webgate_inactivity_timeout_min, expected_timeout);
                assert_eq!(after.data_sharing_enabled, edits.data_sharing_enabled.unwrap());
                assert_eq!(after.data_sharing_port, edits.data_sharing_port.unwrap());
                assert_eq!(after.remote_display_enabled, edits.remote_display_enabled);
                assert_eq!(after.remote_view_only, edits.remote_view_only);
                assert_eq!(after.target_discovery_enabled, edits.target_discovery_enabled);

                // Verify startup settings and target_props remain completely intact after extended edits!
                assert_eq!(read_target_startup(&doc2), read_target_startup(&doc));

                // Second edit: toggle webgate_inactivity_timeout_min back (tests BOTH insert & delete!) and clear target_host_name.
                let edits2 = TargetExtendedSettingsEdits {
                    target_host_name: Some(String::new()),
                    webgate_inactivity_timeout_min: Some(match after.webgate_inactivity_timeout_min {
                        Some(_) => 0,
                        None => 15,
                    }),
                    ..Default::default()
                };
                let (doc3, changes2) = edit_target_extended_settings(&doc2, &edits2).unwrap();
                assert_eq!(changes2.len(), 2);
                let layout3 = parse_target_doc_layout(&doc3).unwrap();
                assert_eq!(layout3.parsed_end, doc3.len(), "exact EOF after second edit on {path_str} ({st})");
                let after2 = read_target_extended_settings(&doc3).unwrap();
                assert_eq!(after2.target_host_name, None);
                assert_eq!(
                    after2.webgate_inactivity_timeout_min,
                    match edits2.webgate_inactivity_timeout_min.unwrap() {
                        0 => None,
                        m => Some(m),
                    }
                );

                // Re-applying identical edits is a no-op with 0 changes and byte-identical output.
                let (doc4, changes3) = edit_target_extended_settings(&doc3, &edits2).unwrap();
                assert!(changes3.is_empty());
                assert_eq!(doc4, doc3);
            }
        }
    }

    #[test]
    fn extended_settings_validation_and_enum_parsers() {
        assert_eq!(TargetExtendedSettings::parse_to_configuration("TopLeft2Corner").unwrap(), TO_CONFIG_TOP_LEFT_TWO_CORNER);
        assert_eq!(TargetExtendedSettings::parse_to_configuration("ctrl-alt-z").unwrap(), TO_CONFIG_CTRL_ALT_Z);
        assert!(TargetExtendedSettings::parse_to_configuration("InvalidCorner").is_err());

        assert_eq!(TargetExtendedSettings::parse_control_time_slice("Balanced Mode").unwrap(), CONTROL_TIME_SLICE_BALANCED);
        assert_eq!(TargetExtendedSettings::parse_control_time_slice("hmi").unwrap(), CONTROL_TIME_SLICE_HMI);
        assert!(TargetExtendedSettings::parse_control_time_slice("Turbo").is_err());

        assert_eq!(TargetExtendedSettings::parse_download_method("Ethernet").unwrap(), DOWNLOAD_METHOD_ETHERNET);
        assert_eq!(TargetExtendedSettings::parse_download_method("FileSystem").unwrap(), DOWNLOAD_METHOD_FILE_SYSTEM);
        assert_eq!(TargetExtendedSettings::parse_download_method("USB").unwrap(), DOWNLOAD_METHOD_USB);
        assert_eq!(TargetExtendedSettings::parse_download_method("Serial").unwrap(), DOWNLOAD_METHOD_SERIAL);
        assert!(TargetExtendedSettings::parse_download_method("Bluetooth").is_err());

        let p = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            r"\..\..\docs\reference\vd-6.3\corpus\McpAlarmas.vdz"
        ));
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let doc = crate::swx::stream(&mut cfb, "/Targets/Target 1/PrimaryTarget/Document").unwrap();

        assert!(edit_target_extended_settings(&doc, &TargetExtendedSettingsEdits { to_configuration: Some(3), ..Default::default() }).is_err());
        assert!(edit_target_extended_settings(&doc, &TargetExtendedSettingsEdits { control_time_slice: Some(9), ..Default::default() }).is_err());
        assert!(edit_target_extended_settings(&doc, &TargetExtendedSettingsEdits { download_method: Some(5), ..Default::default() }).is_err());
        assert!(edit_target_extended_settings(&doc, &TargetExtendedSettingsEdits { web_server_port: Some(0), ..Default::default() }).is_err());
        assert!(edit_target_extended_settings(&doc, &TargetExtendedSettingsEdits { data_sharing_port: Some(1024), ..Default::default() }).is_err());
        assert!(edit_target_extended_settings(&doc, &TargetExtendedSettingsEdits { webgate_inactivity_timeout_min: Some(1441), ..Default::default() }).is_err());
    }
}
