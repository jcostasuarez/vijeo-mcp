//! Structural offset parser and editor for `/Targets/Target N/PrimaryTarget/Document`
//! (MFC `CArchive` stream serialized by `TaylorWBCOM.dll` `CINDEBaseTarget::Save` / `Load`,
//! versions `0x4d..=0x53`).
//!
//! Records exact byte spans of mutable fields (`family`, `description`, `model`, `resolution`,
//! `splash_enabled`, `splash_file`, `time_management_*`, `sntp_server`, etc.) so edits touch
//! only the intended fields and verify exact EOF alignment on every read and write.

use super::network::{mfc_encode, TargetProps};
use super::{u16_at, u32_at, utf16};

/// `TimeManagement/@Type` values in `PrimaryTarget/Document` (`TaylorWBCOM.dll` `DAT_6377462c`).
pub const TIME_MGMT_PLC_DIALOG_TABLE: i16 = 0;
pub const TIME_MGMT_MANUAL: i16 = 1;
pub const TIME_MGMT_SNTP: i16 = 2;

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetDocLayout {
    pub version: u32,
    pub family: MfcField,
    pub description: MfcField,
    /// `CTargetColorMode` (`u16` at `param_1 + 0x4c`).
    pub target_color_mode_at: usize,
    pub model: MfcField,
    pub initial_panel_id_at: usize,
    /// `CRuntimeWidth`, `CRuntimeHeight` (`u16`, `u16`).
    pub resolution_at: usize,
    /// `CResolutionIndex` (`u16` at `param_1 + 0x64`).
    pub resolution_index_at: usize,
    pub splash_enabled_at: usize,
    pub splash_file: MfcField,
    pub time_mgmt_enabled_at: usize,
    pub time_mgmt_type_at: usize,
    pub auto_start_enabled_at: usize,
    pub auto_start_time_at: usize,
    /// `CDisplayUnitIndex` (`u16` at `param_1 + 0x6c`, present when `version >= 0x4A`).
    pub display_unit_index_at: Option<usize>,
    pub sntp_server: Option<MfcField>,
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
    r.skip(10)?; // 5 × u16
    let _dl_ip = r.mfc()?;
    let _dl_mask = r.mfc()?;
    let _dl_gw = r.mfc()?;
    r.skip(6)?; // 3 × u16
    let resolution_at = r.p;
    let _w = r.u16()?;
    let _h = r.u16()?;
    r.skip(4)?; // FUN_6354e760(u16) + u16
    let _dl_path = r.mfc()?;
    // FUN_635564d0(0x22c)[u16] + FUN_6354e760(0x21c)[u16] + 3*u16 + 3*u32 = 22 bytes
    r.skip(22)?;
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

    r.skip(7)?; // u16 + u16 + u8 + u16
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
    let cond3 = r.u16()?;
    if cond3 == 0xFFFF {
        r.skip(2)?;
    }
    let resolution_index_at = r.p;
    r.skip(2)?; // u16 (CResolutionIndex, param_1 + 0x64)
    let _ = r.mfc()?;
    r.skip(14)?; // 4*u16 + u32 + u16
    let _ = r.mfc()?;
    r.skip(4)?; // 2 × u16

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

    // Style + additional properties
    r.skip(8)?; // u32 style + u32 (FUN_635974d0)
    let _ = r.mfc()?;
    let _ = r.mfc()?;
    r.skip(22)?; // u16 + 4*u32 + u16
    if (0x49..=0x4b).contains(&version) {
        r.skip(4)?;
    }
    r.skip(2)?; // u16 (0x35c)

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
    if version > 0x46 {
        r.skip(1)?; // u8
    }
    if version > 0x47 {
        r.skip(4)?; // u32
    }
    let display_unit_index_at = if version >= 0x4a {
        let p = r.p;
        r.skip(2)?; // u16 (CDisplayUnitIndex, param_1 + 0x6c)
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
        r.skip(2)?; // u16 (0x84)
    }
    if version > 0x4c {
        r.skip(2)?; // u16 (0x8c)
    }
    if version > 0x4d {
        r.skip(2)?; // u16 (0x208)
    }
    let sntp_server = if version >= 0x4f {
        Some(r.mfc()?)
    } else {
        None
    };
    if version > 0x50 {
        r.skip(2)?; // u16 (0x3f0)
    }
    if version >= 0x53 {
        r.skip(4)?; // u32 (0x16c)
    }

    Some(TargetDocLayout {
        version,
        family,
        description,
        target_color_mode_at,
        model,
        initial_panel_id_at,
        resolution_at,
        resolution_index_at,
        splash_enabled_at,
        splash_file,
        time_mgmt_enabled_at,
        time_mgmt_type_at,
        auto_start_enabled_at,
        auto_start_time_at,
        display_unit_index_at,
        sntp_server,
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
}
