//! Reads project configuration directly from a `.vdz` file without Vijeo, and writes download IP
//! settings and equipment addresses ([`edit_target`]).
//!
//! A `.vdz` file is a ZIP archive containing `<Project>.SwxCF`, an OLE compound file. What is read:
//! - `Targets\Target N\PrimaryTarget\Document`: target properties, serialized with MFC `CArchive`
//!   (`FF FE FF <len>` + UTF-16 strings). Strings at known positions are labelled.
//! - `Targets\Target N\Component M` (the one containing `DriverList`, usually 2): the I/O Manager.
//!   `DriverList` and `DriverK\ProtocolList` are records of `u32 bytes + null-terminated UTF-16`
//!   strings; `DriverK\DriverConfig` and `EquipmentJ\ProtocolConfig` are
//!   `u32 version + u32 bytes + UTF-16`.
//! - `Services\NameServer`: starts with the name of the first target.

mod drivers;
mod network;
mod target_doc;
mod target_lifecycle;

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::Path;

use vijeo_core::{
    IoDriverConfig, IoEquipmentConfig, ScanGroupInfo, TargetConfig, TargetExtendedConfig, TargetSecondaryConfig,
    VijeoError, VijeoResult,
};

pub use drivers::*;
pub use network::*;
pub use target_doc::*;
pub use target_lifecycle::*;

pub(super) type Cfb = cfb::CompoundFile<Cursor<Vec<u8>>>;

/// Reads the `.SwxCF` from the `.vdz` archive into memory.
pub fn open_vdz(vdz: &Path) -> VijeoResult<Cfb> {
    let file = std::fs::File::open(vdz).map_err(|e| VijeoError::io(vdz, e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| VijeoError::io(vdz, format!("not a valid .vdz: {e}")))?;
    let name = zip
        .file_names()
        .find(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf"))
        .map(str::to_owned)
        .ok_or_else(|| VijeoError::io(vdz, "the .vdz does not contain any .SwxCF file"))?;
    let mut buf = Vec::new();
    zip.by_name(&name).and_then(|mut f| f.read_to_end(&mut buf).map_err(Into::into)).map_err(|e| VijeoError::io(vdz, e))?;
    cfb::CompoundFile::open(Cursor::new(buf)).map_err(|e| VijeoError::io(vdz, format!("{name} is not a valid OLE compound file: {e}")))
}

/// Project name: derived from the `<name>.SwxCF` entry in the `.vdz`.
pub fn project_name(vdz: &Path) -> VijeoResult<String> {
    let file = std::fs::File::open(vdz).map_err(|e| VijeoError::io(vdz, e))?;
    let zip = zip::ZipArchive::new(file).map_err(|e| VijeoError::io(vdz, format!("not a valid .vdz: {e}")))?;
    let name = zip
        .file_names()
        .find(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf"))
        .ok_or_else(|| VijeoError::io(vdz, "the .vdz does not contain any .SwxCF file"))?;
    Ok(name[..name.len() - ".swxcf".len()].to_owned())
}

/// Reads a standalone `.SwxCF` file (from a project folder opened in `Vijeo-Manager`) into memory.
pub fn open_swx(path: &Path) -> VijeoResult<Cfb> {
    let buf = std::fs::read(path).map_err(|e| VijeoError::io(path, e))?;
    cfb::CompoundFile::open(Cursor::new(buf)).map_err(|e| VijeoError::io(path, format!("not a valid OLE compound file: {e}")))
}

pub fn stream(c: &mut Cfb, path: &str) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    c.open_stream(path).ok()?.read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// Replaces the contents of a stream with the exact length of `bytes`.
pub fn write_stream(c: &mut Cfb, path: &str, bytes: &[u8]) -> VijeoResult<()> {
    use std::io::Write;
    let service = path.trim_start_matches('/');
    if service.eq_ignore_ascii_case("Services/TagDatabase") {
        crate::tagdb::validate_envelope(bytes)?;
    } else if service.eq_ignore_ascii_case("Services/NameServer") {
        let ns = crate::tagdb::NameServer::parse(bytes)
            .ok_or_else(|| VijeoError::Refused("invalid NameServer structure or count above 32767".into()))?;
        ns.validate_ids(bytes).map_err(VijeoError::Refused)?;
    }
    let mut s = c.create_stream(path).map_err(|e| VijeoError::Internal(format!("failed to write {path}: {e}")))?;
    s.write_all(bytes).map_err(|e| VijeoError::Internal(format!("failed to write {path}: {e}")))
}

/// All streams in the file: `(path, contents)`.
pub fn all_streams(c: &mut Cfb) -> Vec<(String, Vec<u8>)> {
    let paths: Vec<String> = c.walk().filter(|e| e.is_stream()).map(|e| e.path().to_string_lossy().into_owned()).collect();
    paths.into_iter().filter_map(|p| stream(c, &p).map(|b| (p, b))).collect()
}

/// Sub-storages of `path` named `<prefix><number>`, sorted numerically.
pub(super) fn numbered(c: &Cfb, path: &str, prefix: &str) -> Vec<String> {
    let Ok(entries) = c.read_storage(path) else { return Vec::new() };
    let mut v: Vec<(u32, String)> = entries
        .filter(|e| e.is_storage())
        .filter_map(|e| Some((e.name().strip_prefix(prefix)?.trim().parse().ok()?, e.name().to_owned())))
        .collect();
    v.sort();
    v.into_iter().map(|(_, n)| n).collect()
}

/// Target storages (`Target1`, `Target2`, ...) in creation order.
pub fn target_storages(c: &Cfb) -> Vec<String> {
    numbered(c, "/Targets", "Target")
}

pub(super) fn substorages(c: &Cfb, path: &str) -> Vec<String> {
    c.read_storage(path).map(|es| es.filter(|e| e.is_storage()).map(|e| e.name().to_owned()).collect()).unwrap_or_default()
}

pub(super) fn utf16(b: &[u8]) -> Option<String> {
    let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16(&units).ok()
}

/// Non-empty `u32 bytes + null-terminated UTF-16` strings occurring in `b`, in order.
pub(super) fn len_prefixed_strings(b: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 4 <= b.len() {
        let len = u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize;
        if len >= 4 && len.is_multiple_of(2) && len <= 4096 && i + 4 + len <= b.len() {
            let body = &b[i + 4..i + 4 + len];
            if body[len - 2..] == [0, 0] {
                if let Some(s) = utf16(&body[..len - 2]) {
                    if !s.is_empty() && s.chars().all(|c| !c.is_control()) {
                        out.push(s);
                        i += 4 + len;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    out
}


/// Returns the in-memory `.SwxCF` bytes, including any written changes.
pub fn into_bytes(mut c: Cfb) -> VijeoResult<Vec<u8>> {
    c.flush().map_err(|e| VijeoError::Internal(format!("failed to flush .SwxCF: {e}")))?;
    Ok(c.into_inner().into_inner())
}

pub(super) fn settings(text: &str) -> BTreeMap<String, String> {
    text.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())).filter(|(k, _)| !k.is_empty()).collect()
}

/// `DriverList` / `ProtocolList` records: each ends with its storage name
/// (`Driver2`, `Equipment1`) preceded by its other fields.
pub(super) fn records(b: &[u8], storage_prefix: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    for s in len_prefixed_strings(b) {
        let is_storage = s.strip_prefix(storage_prefix).is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        cur.push(s);
        if is_storage {
            out.push(std::mem::take(&mut cur));
        }
    }
    out
}

/// Target I/O Manager: the `Component N` that contains `DriverList`. Usually 2, though not always
/// (`Compact_Hardwired_M221.vdz` has it at 4, with the editor at 3).
pub(super) fn io_path(c: &Cfb, base: &str) -> String {
    numbered(c, base, "Component ")
        .into_iter()
        .map(|comp| format!("{base}/{comp}"))
        .find(|p| c.is_stream(format!("{p}/DriverList")))
        .unwrap_or_else(|| format!("{base}/Component 2"))
}

fn drivers(c: &mut Cfb, target_storage: &str, base: &str) -> Vec<IoDriverConfig> {
    let io = io_path(c, base);
    let list = stream(c, &format!("{io}/DriverList")).map(|b| records(&b, "Driver")).unwrap_or_default();
    let mut out = Vec::new();
    for storage in numbered(c, &io, "Driver") {
        let dpath = format!("{io}/{storage}");
        // [name, manufacturer, driver id, storage]
        let rec = list.iter().find(|r| r.last() == Some(&storage));
        let field = |i: usize| rec.filter(|r| r.len() >= 4).map(|r| r[r.len() - 4 + i].clone());
        let protocols = stream(c, &format!("{dpath}/ProtocolList")).map(|b| records(&b, "Equipment")).unwrap_or_default();
        let mut equipment = Vec::new();
        for eq in numbered(c, &dpath, "Equipment") {
            let epath = format!("{dpath}/{eq}");
            // [name, protocol, storage]
            let rec = protocols.iter().find(|r| r.last() == Some(&eq)).filter(|r| r.len() >= 3);
            let protocol_id = rec.map(|r| r[r.len() - 2].clone());
            let address = stream(c, &format!("{epath}/ProtocolConfig")).and_then(|b| versioned_text(&b)).filter(|s| !s.is_empty());
            let (ip_address, port, unit_id) = address.as_deref().map(|a| equipment_address(a, protocol_id.as_deref())).unwrap_or_default();
            let scan_group_details = read_scan_groups(c, target_storage, &storage, &eq)
                .unwrap_or_default()
                .into_iter()
                .map(|sg| ScanGroupInfo::from_raw(sg.name, sg.storage, sg.scan_rate_ms, sg.data_sharing))
                .collect();
            equipment.push(IoEquipmentConfig {
                name: rec.map(|r| r[r.len() - 3].clone()).unwrap_or_else(|| eq.clone()),
                protocol_id,
                storage: eq,
                address,
                ip_address,
                port,
                unit_id,
                scan_groups: substorages(c, &epath),
                scan_group_details,
            });
        }
        out.push(IoDriverConfig {
            name: field(0).unwrap_or_else(|| storage.clone()),
            manufacturer: field(1),
            driver_id: field(2),
            settings: stream(c, &format!("{dpath}/DriverConfig")).and_then(|b| versioned_text(&b)).map(|t| settings(&t)).unwrap_or_default(),
            storage,
            equipment,
        });
    }
    out
}

pub(super) fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

pub(super) fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// `u32 bytes + null-terminated UTF-16` string at `i`: `(text, end)`.
pub(super) fn lp_at(b: &[u8], i: usize) -> Option<(String, usize)> {
    let len = u32_at(b, i)? as usize;
    let end = i + 4 + len;
    let body = b.get(i + 4..end)?;
    if len < 2 || !len.is_multiple_of(2) || body[len - 2..] != [0, 0] {
        return None;
    }
    Some((utf16(&body[..len - 2])?, end))
}

/// `NameServer`: `u16 1, u16 root_count`, the node trees, and a `u32` next free ID.
/// Node: `u16 1, u32 group, u16 kind, u16 n, n entries (u32 id, u32 bytes, null-terminated UTF-16)`,
/// `u16 child_count`, children. Trailing garbage from a longer previous save may remain (Vijeo does not
/// truncate the stream). Returns the names of each node in order, or `None` if it does not match this format.
pub(super) fn parse_name_server(b: &[u8]) -> Option<Vec<Vec<String>>> {
    fn node(b: &[u8], mut i: usize, depth: usize, out: &mut Vec<Vec<String>>) -> Option<usize> {
        if depth > 64 || u16_at(b, i)? != 1 {
            return None;
        }
        let n = u16_at(b, i + 8)?;
        i += 10;
        let mut names = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let (name, end) = lp_at(b, i + 4)?;
            names.push(name);
            i = end;
        }
        out.push(names);
        let children = u16_at(b, i)?;
        i += 2;
        for _ in 0..children {
            i = node(b, i, depth + 1, out)?;
        }
        Some(i)
    }
    if u16_at(b, 0)? != 1 {
        return None;
    }
    let mut nodes = Vec::new();
    let mut end = 4;
    for _ in 0..u16_at(b, 2)? {
        end = node(b, end, 0, &mut nodes)?;
    }
    u32_at(b, end)?;
    Some(nodes)
}
/// Target names: entries of the first `NameServer` node in creation order (matching the Navigator
/// and `Target N` storages; verified with two targets whose alphabetical order is reversed).
pub fn target_names(c: &mut Cfb) -> Option<Vec<String>> {
    parse_name_server(&stream(c, "/Services/NameServer")?)?.into_iter().next()
}

/// Configuration of each target in the file. `names` are the target names in creation order,
/// if known; otherwise they are read from `NameServer` ([`target_names`]).
pub fn read_targets(c: &mut Cfb, names: Option<&[String]>) -> Vec<TargetConfig> {
    let storages = numbered(c, "/Targets", "Target");
    let stored = target_names(c);
    let names = names.or(stored.as_deref()).filter(|n| n.len() == storages.len());
    let first_name = stream(c, "/Services/NameServer").and_then(|b| len_prefixed_strings(b.get(..1024.min(b.len()))?).into_iter().next());
    let mut out = Vec::new();
    for (i, storage) in storages.iter().enumerate() {
        let base = format!("/Targets/{storage}");
        let name = match names {
            Some(n) => n[i].clone(),
            _ if storages.len() == 1 => first_name.clone().unwrap_or_else(|| storage.clone()),
            _ => storage.clone(),
        };
        let doc_bytes = stream(c, &format!("{base}/PrimaryTarget/Document")).unwrap_or_default();
        let props = target_props(&doc_bytes);
        let extended = read_target_extended_settings(&doc_bytes).map(target_extended_to_config);
        let secondary = read_target_secondary_settings(&doc_bytes).map(target_secondary_to_config);
        let drivers_cfg = drivers(c, storage, &base);
        out.push(TargetConfig {
            name,
            storage: storage.clone(),
            family: props.family,
            description: props.description,
            model: props.model,
            hmi_type: None,
            resolution: props.resolution,
            download: props.download,
            splash_file: props.splash_file,
            startup: props.startup,
            extended,
            secondary,
            other_values: props.other_values,
            drivers: drivers_cfg,
        });
    }
    out
}

/// Converts low-level [`TargetSecondarySettings`] to the strongly-typed [`TargetSecondaryConfig`] domain struct.
pub fn target_secondary_to_config(s: TargetSecondarySettings) -> TargetSecondaryConfig {
    TargetSecondaryConfig {
        version: s.version,
        eth1_dhcp_enabled: s.eth1_dhcp_enabled,
        eth1_dhcp_host_name: s.eth1_dhcp_host_name,
        eth1_dns_server: s.eth1_dns_server,
        eth2_dhcp_enabled: s.eth2_dhcp_enabled,
        eth2_dhcp_host_name: s.eth2_dhcp_host_name,
        eth2_dns_server: s.eth2_dns_server,
        user_application_location: TargetSecondarySettings::data_location_name(s.user_application_location).to_owned(),
        web_server_files_location: TargetSecondarySettings::data_location_name(s.web_server_files_location).to_owned(),
        runtime_data_location: TargetSecondarySettings::data_location_name(s.runtime_data_location).to_owned(),
        secondary_drive: s.secondary_drive,
        optional_drive: s.optional_drive,
        sram_data_flush_rate_ms: s.sram_data_flush_rate_ms,
        low_space_notification_size: s.low_space_notification_size,
        discard_queued_writes: s.discard_queued_writes,
        disable_key_control: s.disable_key_control,
        hide_mouse_cursor: s.hide_mouse_cursor,
        runtime_always_on_top: s.runtime_always_on_top,
        vjda_port: s.vjda_port,
        remote_save_password: s.remote_save_password,
    }
}

/// Converts low-level [`TargetExtendedSettings`] to the strongly-typed [`TargetExtendedConfig`] domain struct.
pub fn target_extended_to_config(s: TargetExtendedSettings) -> TargetExtendedConfig {
    TargetExtendedConfig {
        version: s.version,
        buzzer_enabled: s.buzzer_enabled,
        startup_delay_seconds: s.startup_delay_seconds,
        code_project_integrity_enabled: s.code_project_integrity_enabled,
        to_configuration: TargetExtendedSettings::to_configuration_name(s.to_configuration).to_owned(),
        control_time_slice: TargetExtendedSettings::control_time_slice_name(s.control_time_slice).to_owned(),
        download_method: TargetExtendedSettings::download_method_name(s.download_method).to_owned(),
        include_editor_project: s.include_editor_project,
        preserve_generated_data: s.preserve_generated_data,
        set_ip_at_runtime: s.set_ip_at_runtime,
        allow_ftp_at_runtime: s.allow_ftp_at_runtime,
        target_host_name: s.target_host_name,
        web_server_enabled: s.web_server_enabled,
        web_server_port: s.web_server_port,
        file_browser_enabled: s.file_browser_enabled,
        webgate_enabled: s.webgate_enabled,
        webgate_initial_panel_id: s.webgate_initial_panel_id,
        webgate_inactivity_timeout_min: s.webgate_inactivity_timeout_min,
        data_sharing_enabled: s.data_sharing_enabled,
        data_sharing_port: s.data_sharing_port,
        remote_display_enabled: s.remote_display_enabled,
        remote_view_only: s.remote_view_only,
        target_discovery_enabled: s.target_discovery_enabled,
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use vijeo_core::{DownloadChanges, EquipmentChanges, TargetConfigChanges};

    fn lp(s: &str) -> Vec<u8> {
        let mut v: Vec<u8> = s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        let mut out = ((v.len()) as u32).to_le_bytes().to_vec();
        out.append(&mut v);
        out
    }

    fn mfc(s: &str) -> Vec<u8> {
        let mut out = vec![0xFF, 0xFE, 0xFF, s.encode_utf16().count() as u8];
        out.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
        out
    }

    #[test]
    fn driver_list_records() {
        // Actual DriverList header (6 u32 + u16) followed by one record.
        let mut b = vec![6, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0x3c, 0, 0, 0, 0x3e, 0, 0, 0, 0x40, 0, 0, 0, 6, 0];
        for s in ["ModbusTCP", "Schneider Electric Industries SAS", "Schneider_Modbus_PDL_TCP", "Driver2"] {
            b.extend(lp(s));
        }
        b.extend([0, 0, 0, 0]);
        assert_eq!(records(&b, "Driver"), vec![vec!["ModbusTCP", "Schneider Electric Industries SAS", "Schneider_Modbus_PDL_TCP", "Driver2"]]);
    }

    #[test]
    fn protocol_list_records() {
        let mut b = vec![0x0a, 0, 0, 0, 2, 0, 0, 0, 0x12, 0];
        for s in ["PROYC_Modbus", "Schneider_Modbus_PCL_TCP", "Equipment2"] {
            b.extend(lp(s));
        }
        b.extend([0, 0, 0, 0]);
        for s in ["VFD_EEMBC01A", "Schneider_Modbus_PCL_TCP", "Equipment3"] {
            b.extend(lp(s));
        }
        let r = records(&b, "Equipment");
        assert_eq!(r.len(), 2);
        assert_eq!(r[1], vec!["VFD_EEMBC01A", "Schneider_Modbus_PCL_TCP", "Equipment3"]);
    }

    #[test]
    fn equipment_addresses() {
        let p = Some("Schneider_Modbus_PCL_TCP");
        assert_eq!(equipment_address("[4]T:0:172.20.10.167:502:255:0:0.0.0.0:120:1:6:3:1", p), (Some("172.20.10.167".into()), Some(502), Some(255)));
        assert_eq!(equipment_address("[4]T:0:10.20.30.82:502:254:1:10.20.30.1:120:1:6:2:1:0", p), (Some("10.20.30.82".into()), Some(502), Some(254)));
        assert_eq!(equipment_address("[4]T:0:10.0.0.1:502:7", Some("Other_TCP")), (Some("10.0.0.1".into()), Some(502), None));
        assert_eq!(equipment_address("[2]S:1:9600", p), (None, None, None));
    }

    #[test]
    fn driver_settings() {
        let s = settings("TXWait=3\r\nBaudRate=19200\r\nDLMName=Modbus.dlm\r\n");
        assert_eq!(s.get("BaudRate").map(String::as_str), Some("19200"));
        assert_eq!(s.len(), 3);
    }

    #[test]
    fn ipc_documents_are_labelled_by_model() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        // Strings from a newly created HMIRSO (Model_IPC_RACK_RSO).
        assert!(is_labelled(&v(&["iPC Series", "", "Model_IPC_RACK_RSO", "0.0.0.0", "255.255.0.0", "0.0.0.0", "", "COM1"])));
        assert!(is_labelled(&v(&["iPC Series", "", "TARGET_HMI_P6", "0.0.0.0", "255.255.0.0", "0.0.0.0", "", "COM1"])), "Harmony P6");
        assert!(!is_labelled(&v(&["iPC Series", "Model_IPC_RACK_RSO", "0.0.0.0", "255.255.0.0", "0.0.0.0", "COM1", "", ""])), "does not match without description");
        assert!(!is_labelled(&v(&["Algo", "", "Otra cosa", "0.0.0.0", "", "", "", ""])));
    }

    #[test]
    fn target_document() {
        // PrimaryTarget\Document layout (Packaging_TempCtrl_HW_M221, HMIGTO4310).
        let mut d = vec![0x4d, 0, 0, 0];
        d.extend(mfc("Target_HMIGTO"));
        d.extend(mfc(""));
        d.extend([7, 0]);
        d.extend(mfc("Model_HMIGTO4310"));
        d.extend([2, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0]);
        for s in ["192.168.100.10", "255.255.255.0", "0.0.0.0"] {
            d.extend(mfc(s));
        }
        // ProyectoB (HMIGTO6310): 800x600.
        d.extend([1, 0, 0, 0, 0, 0, 0x20, 3, 0x58, 2, 0x70, 0x17, 0, 0]);
        d.extend(mfc("G:\\"));
        d.extend([0; 12]);
        d.extend(mfc("COM1"));
        d.extend([0x80, 0x25, 0, 0, 8, 0, 0, 0]);
        d.extend(mfc("splash.jpg"));
        d.extend(mfc("pool.ntp.org"));
        let p = target_props(&d);
        assert_eq!(p.family.as_deref(), Some("Target_HMIGTO"));
        assert_eq!(p.description, None);
        assert_eq!(p.model.as_deref(), Some("Model_HMIGTO4310"));
        assert_eq!(p.resolution.as_deref(), Some("800x600"));
        assert_eq!(p.download.ip_address.as_deref(), Some("192.168.100.10"));
        assert_eq!(p.download.subnet_mask.as_deref(), Some("255.255.255.0"));
        assert_eq!(p.download.path.as_deref(), Some("G:\\"));
        assert_eq!(p.download.serial_port.as_deref(), Some("COM1"));
        assert_eq!(p.download.baud_rate, Some(9600));
        assert_eq!(p.splash_file.as_deref(), Some("splash.jpg"));
        assert_eq!(p.other_values, vec!["pool.ntp.org"]);
    }

    #[test]
    fn mfc_encoding_round_trips() {
        let long = "x".repeat(300);
        for s in ["", "10.0.0.1", "Subestaciónes", long.as_str()] {
            let mut b = mfc_encode(s);
            b.extend([1, 2, 3]);
            assert_eq!(mfc_spans(&b), vec![(s.to_owned(), 0, b.len() - 3)], "{}", s.len());
        }
    }

    #[test]
    fn edits_equipment_addresses() {
        let a = "[4]T:0:10.0.0.101:502:255:0:0.0.0.0:120:1:6:3:0:0:0";
        assert_eq!(edit_equipment_address(a, true, Some("10.0.0.7"), None, None).unwrap(), "[4]T:0:10.0.0.7:502:255:0:0.0.0.0:120:1:6:3:0:0:0");
        assert_eq!(edit_equipment_address(a, true, None, Some(5020), Some(1)).unwrap(), "[4]T:0:10.0.0.101:5020:1:0:0.0.0.0:120:1:6:3:0:0:0");
        assert!(edit_equipment_address(a, false, None, Some(502), None).is_err(), "port outside Modbus TCP");
        assert_eq!(edit_equipment_address("[2]X:10.0.0.1:7", false, Some("10.0.0.2"), None, None).unwrap(), "[2]X:10.0.0.2:7");
        assert!(edit_equipment_address("[2]S:1:9600", true, Some("10.0.0.2"), None, None).is_err(), "no IP");
        assert!(edit_equipment_address("[4]T:0:10.0.0.1", true, None, Some(502), None).is_err(), "no port after IP");
    }

    #[test]
    fn rewrites_protocol_config_keeping_the_tail() {
        // Real layout (LAB03, Equipment2): version 8, null-terminated string, IEC mode 3, empty string, and counter.
        let mut b = vec![8, 0, 0, 0];
        b.extend(lp("[4]T:0:10.0.0.101:502:255"));
        let tail = [3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        b.extend(tail);
        let n = with_protocol_text(&b, "[4]T:0:192.168.10.20:502:1").unwrap();
        assert_eq!(versioned_text(&n).as_deref(), Some("[4]T:0:192.168.10.20:502:1"));
        assert_eq!(&n[..4], &[8, 0, 0, 0]);
        assert!(n.ends_with(&tail));
        assert_eq!(n.len(), b.len() + 2, "one extra character (+3 from IP, -2 from unit ID)");
    }

    #[test]
    fn ipv4_and_masks() {
        assert_eq!(parse_ipv4("f", " 10.0.0.1 ", false).unwrap(), "10.0.0.1");
        assert!(parse_ipv4("f", "10.0.0", false).is_err());
        assert!(parse_ipv4("f", "10.0.0.256", false).is_err());
        assert!(parse_ipv4("f", "255.255.252.0", true).is_ok());
        assert!(parse_ipv4("f", "255.0.255.0", true).is_err());
    }

    /// Minimal `.SwxCF` with one target (download properties followed by `tail`) and one Modbus TCP driver with two devices.
    fn sample_swx(tail: &[&str]) -> Cfb {
        use std::io::Write;
        let mut c = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        let mut doc = vec![0x53, 0, 0, 0];
        for s in ["Target_HMIGTU", "Subestaciónes"] {
            doc.extend(mfc(s));
        }
        doc.extend([3, 0]);
        doc.extend(mfc("Model_HMIG3U"));
        doc.extend([0x2d, 1, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0]);
        for s in ["10.0.0.125", "255.255.255.0", "0.0.0.0"] {
            doc.extend(mfc(s));
        }
        doc.extend([1, 0, 0, 0, 0, 0, 0, 4, 0, 3, 0x70, 0x17, 0, 0]);
        for s in ["E:\\", "COM2"] {
            doc.extend(mfc(s));
        }
        doc.extend([0x80, 0x25, 0, 0]);
        for s in tail {
            doc.extend(mfc(s));
            doc.extend([0, 0]);
        }
        let io = "/Targets/Target 1/Component 2";
        c.create_storage_all(format!("{io}/Driver4/Equipment2/ScanGroup1")).unwrap();
        c.create_storage_all(format!("{io}/Driver4/Equipment3")).unwrap();
        c.create_storage_all("/Targets/Target 1/PrimaryTarget").unwrap();
        let mut put = |p: &str, b: &[u8]| c.create_stream(p).unwrap().write_all(b).unwrap();
        put("/Targets/Target 1/PrimaryTarget/Document", &doc);
        let mut dl = vec![0; 8];
        for s in ["MODBUS_TCP", "Schneider Electric Industries SAS", "Schneider_Modbus_PDL_TCP", "Driver4"] {
            dl.extend(lp(s));
        }
        put(&format!("{io}/DriverList"), &dl);
        let mut pl = vec![0; 4];
        for s in ["PLC_MT", "Schneider_Modbus_PCL_TCP", "Equipment2", "PM3", "Schneider_Modbus_PCL_TCP", "Equipment3"] {
            pl.extend(lp(s));
        }
        put(&format!("{io}/Driver4/ProtocolList"), &pl);
        for (eq, addr) in [("Equipment2", "[4]T:0:10.0.0.101:502:255:0:0.0.0.0:120:1:6:3:0:0:0"), ("Equipment3", "[4]T:0:10.0.0.151:502:2:0:0.0.0.0:120:1:4:3:1:0:0")] {
            let mut b = vec![8, 0, 0, 0];
            b.extend(lp(addr));
            b.extend([3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            put(&format!("{io}/Driver4/{eq}/ProtocolConfig"), &b);
        }
        let bytes = into_bytes(c).unwrap();
        cfb::CompoundFile::open(Cursor::new(bytes)).unwrap()
    }

    #[test]
    fn edits_a_target_and_reads_back_what_was_expected() {
        // Like a GTU: the second Ethernet interface follows with another IP, untouched.
        let mut c = sample_swx(&["0.0.0.0", "192.168.1.125", "0.0.0.0", "255.255.0.0", "0.0.0.0"]);
        let before = read_targets(&mut c, None).remove(0);
        assert_eq!(before.download.ip_address.as_deref(), Some("10.0.0.125"));
        let changes = TargetConfigChanges {
            download: Some(vijeo_core::DownloadChanges { ip_address: Some("192.168.100.200".into()), subnet_mask: Some("255.255.255.0".into()), default_gateway: Some("192.168.100.1".into()) }),
            equipment: vec![
                EquipmentChanges { name: "plc_mt".into(), ip_address: Some("192.168.100.10".into()), unit_id: Some(1), ..Default::default() },
                EquipmentChanges { name: "PM3".into(), port: Some(502), ..Default::default() },
            ],
        };
        let edit = edit_target(&mut c, &before, &changes, true).unwrap();
        // The subnet mask already matched and PM3 was already using port 502: neither counts as a change.
        let fields: Vec<(&str, &str)> = edit.changes.iter().map(|x| (x.item.as_str(), x.field.as_str())).collect();
        assert_eq!(fields, [("download", "ip_address"), ("download", "default_gateway"), ("MODBUS_TCP/PLC_MT", "address")]);
        let mut c = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let after = read_targets(&mut c, None).remove(0);
        assert_eq!(serde_json::to_value(&after).unwrap(), serde_json::to_value(&edit.expected).unwrap());
        assert_eq!(after.download.ip_address.as_deref(), Some("192.168.100.200"));
        assert_eq!(after.download.default_gateway.as_deref(), Some("192.168.100.1"));
        assert_eq!(after.download.path.as_deref(), Some("E:\\"), "subsequent fields remain unchanged");
        assert_eq!(after.download.baud_rate, Some(9600));
        assert_eq!(after.resolution, before.resolution);
        assert_eq!(after.other_values, before.other_values);
        let eq = &after.drivers[0].equipment[0];
        assert_eq!((eq.ip_address.as_deref(), eq.port, eq.unit_id), (Some("192.168.100.10"), Some(502), Some(1)));
        assert_eq!(after.drivers[0].equipment[1].address, before.drivers[0].equipment[1].address);

        // Errors: nothing is written.
        for bad in [
            EquipmentChanges { name: "NoExiste".into(), ip_address: Some("10.0.0.1".into()), ..Default::default() },
            EquipmentChanges { name: "PM3".into(), ..Default::default() },
            EquipmentChanges { name: "PM3".into(), ip_address: Some("10.0.0.300".into()), ..Default::default() },
        ] {
            let ch = TargetConfigChanges { download: None, equipment: vec![bad] };
            assert!(edit_target(&mut c, &after, &ch, true).is_err());
        }
        let twice = TargetConfigChanges { download: None, equipment: vec![EquipmentChanges { name: "PM3".into(), unit_id: Some(9), ..Default::default() }; 2] };
        assert!(edit_target(&mut c, &after, &twice, true).is_err());
        assert_eq!(serde_json::to_value(read_targets(&mut c, None)).unwrap(), serde_json::to_value([&after]).unwrap());

        // The gateway is validated against the other network (192.168.1.125/16), not the download network.
        let gw = |g: &str| TargetConfigChanges {
            download: Some(vijeo_core::DownloadChanges { default_gateway: Some(g.into()), ..Default::default() }),
            equipment: vec![],
        };
        let err = edit_target(&mut c, &after, &gw("10.0.0.1"), true).err().unwrap().to_string();
        assert!(err.contains("1126") && err.contains("192.168.1.125/255.255.0.0"), "{err}");
        let e = edit_target(&mut c, &after, &gw("192.168.100.254"), true).unwrap();
        assert!(e.changes.iter().all(|x| x.item == "download"), "the other network is untouched");
    }

    #[test]
    fn keeps_eth2_of_dual_ethernet_targets_with_the_download_ip() {
        // Like PROYC (HMIG3U): ETH2 has the same IP as download, with a different gateway and subnet mask.
        let tail = ["0.0.0.0", "10.0.0.125", "111.111.111.111", "255.255.0.0", "0.0.0.0", "pool.ntp.org"];
        let mut c = sample_swx(&tail);
        let before = read_targets(&mut c, None).remove(0);
        let dl = TargetConfigChanges {
            download: Some(vijeo_core::DownloadChanges { ip_address: Some("10.0.0.126".into()), ..Default::default() }),
            equipment: vec![],
        };
        let edit = edit_target(&mut c, &before, &dl, true).unwrap();
        let got: Vec<(&str, &str)> = edit.changes.iter().map(|x| (x.item.as_str(), x.field.as_str())).collect();
        assert_eq!(got, [("download", "ip_address")]);
        let mut c = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let after = read_targets(&mut c, None).remove(0);
        assert_eq!(after.other_values, tail, "ETH2 stays unchanged");
        assert_eq!(after.download.ip_address.as_deref(), Some("10.0.0.126"));

        // The gateway is still validated against ETH2 (10.0.0.125/16).
        let gw = |g: &str| TargetConfigChanges {
            download: Some(vijeo_core::DownloadChanges { default_gateway: Some(g.into()), ..Default::default() }),
            equipment: vec![],
        };
        assert!(edit_target(&mut c, &after, &gw("172.16.0.1"), true).is_err());
        assert!(edit_target(&mut c, &after, &gw("10.0.200.1"), true).is_ok());

        // On a single-Ethernet model, the same file is treated as a network copy.
        let e = edit_target(&mut sample_swx(&tail), &before, &dl, false).unwrap();
        assert!(e.changes.iter().any(|x| x.item == "ethernet" && x.field == "ip_address"));
    }

    #[test]
    fn updates_the_network_copy_of_single_ethernet_targets() {
        // Like the STO in the Modbus example: the copy (IP, gateway, mask) mirrors the download settings.
        let mut c = sample_swx(&["0.0.0.0", "10.0.0.125", "0.0.0.0", "255.255.255.0", "0.0.0.0", "pool.ntp.org"]);
        let before = read_targets(&mut c, None).remove(0);
        let dl = |ip: &str, mask: Option<&str>| TargetConfigChanges {
            download: Some(vijeo_core::DownloadChanges { ip_address: Some(ip.into()), subnet_mask: mask.map(Into::into), default_gateway: Some("172.16.0.1".into()) }),
            equipment: vec![],
        };
        let edit = edit_target(&mut c, &before, &dl("172.16.0.20", Some("255.255.0.0")), false).unwrap();
        let got: Vec<(&str, &str, &str)> = edit.changes.iter().map(|x| (x.item.as_str(), x.field.as_str(), x.after.as_str())).collect();
        assert_eq!(
            got,
            [
                ("download", "ip_address", "172.16.0.20"),
                ("download", "subnet_mask", "255.255.0.0"),
                ("download", "default_gateway", "172.16.0.1"),
                ("ethernet", "ip_address", "172.16.0.20"),
                ("ethernet", "default_gateway", "172.16.0.1"),
                ("ethernet", "subnet_mask", "255.255.0.0"),
            ]
        );
        let mut c = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let after = read_targets(&mut c, None).remove(0);
        assert_eq!(after.other_values, ["0.0.0.0", "172.16.0.20", "172.16.0.1", "255.255.0.0", "0.0.0.0", "pool.ntp.org"]);
        assert_eq!(serde_json::to_value(&after).unwrap(), serde_json::to_value(&edit.expected).unwrap());

        // When the subnet mask is unchanged, the copy keeps the current download mask.
        let edit = edit_target(&mut c, &after, &dl("172.16.0.21", None), false).unwrap();
        let got: Vec<(&str, &str)> = edit.changes.iter().map(|x| (x.item.as_str(), x.field.as_str())).collect();
        assert_eq!(got, [("download", "ip_address"), ("ethernet", "ip_address")]);
    }

    fn ns_node(group: u32, entries: &[(u32, &str)], children: &[Vec<u8>]) -> Vec<u8> {
        let mut b = 1u16.to_le_bytes().to_vec();
        b.extend(group.to_le_bytes());
        b.extend(3u16.to_le_bytes());
        b.extend((entries.len() as u16).to_le_bytes());
        for (id, name) in entries {
            b.extend(id.to_le_bytes());
            b.extend(lp(name));
        }
        b.extend((children.len() as u16).to_le_bytes());
        children.iter().for_each(|ch| b.extend(ch));
        b
    }

    #[test]
    fn integrity_invalid_name_server_never_replaces_stream() {
        use std::io::Write;

        let mut c = open_vdz(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let path = "/Services/NameServer";
        let original = stream(&mut c, path).unwrap();
        for (entry, counter, expected) in [(1u32, 10u32, "duplicate NameServer ID 1"), (11, 10, "exceeds the stored counter")] {
            let mut invalid = vec![1, 0, 1, 0];
            invalid.extend(ns_node(1, &[(entry, "TargetOriginal")], &[]));
            invalid.extend(counter.to_le_bytes());
            let err = write_stream(&mut c, path, &invalid).unwrap_err();
            assert!(err.to_string().contains(expected), "{err}");
            assert_eq!(stream(&mut c, path).unwrap(), original);

            // Bypass the writer to simulate an existing damaged file in memory.
            c.create_stream(path).unwrap().write_all(&invalid).unwrap();
            let err = crate::vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap_err();
            assert!(err.to_string().contains(expected), "{err}");
            let err = crate::validator::collect_cfb(&mut c, None, None).unwrap_err();
            assert!(err.to_string().contains(expected), "{err}");
            write_stream(&mut c, path, &original).unwrap();
        }
    }

    #[test]
    fn integrity_name_server_signed_count_boundary() {
        let mut children = Vec::new();
        for id in 2..=32769 {
            children.push(ns_node(id, &[], &[]));
        }
        for count in [32767, 32768] {
            let mut raw = vec![1, 0, 1, 0];
            raw.extend(ns_node(1, &[], &children[..count]));
            raw.extend(32769u32.to_le_bytes());
            assert_eq!(crate::tagdb::NameServer::parse(&raw).is_some(), count == 32767);
        }
    }

    #[test]
    fn parses_name_server() {
        // Two roots (the first with targets and two children), last assigned ID, and trailing garbage from a previous save.
        let mut ns = vec![1, 0, 2, 0];
        ns.extend(ns_node(1, &[(1, "HMIs"), (2, "Otro")], &[ns_node(0x10, &[(5, "MODBUS")], &[]), ns_node(0x11, &[(6, "PLC")], &[])]));
        ns.extend(ns_node(2, &[], &[]));
        ns.extend(21u32.to_le_bytes());
        ns.extend([0xAB; 6]);
        let nodes = parse_name_server(&ns).unwrap();
        assert_eq!(nodes, [vec!["HMIs".to_owned(), "Otro".to_owned()], vec!["MODBUS".to_owned()], vec!["PLC".to_owned()], vec![]]);
        let mut bad = ns.clone();
        bad[0] = 2;
        assert!(parse_name_server(&bad).is_none());
        assert!(parse_name_server(&ns[..ns.len() - 10]).is_none(), "missing last assigned ID");
    }

    #[test]
    fn edits_eth2_driver_config_extended_protocol_props_and_rename() {
        use std::io::Write;
        // Start from sample_swx with ETH2, DriverConfig, NameServer, and an additional serial device.
        let mut c = sample_swx(&["0.0.0.0", "192.168.1.125", "0.0.0.0", "255.255.0.0", "0.0.0.0"]);
        let io = "/Targets/Target 1/Component 2";
        // DriverConfig for Driver4
        let mut dcfg = 10u32.to_le_bytes().to_vec();
        dcfg.extend(lp("BaudRate=19200\r\nPLCPort=COM1:\r\nParity=2\r\n"));
        dcfg.extend([0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        c.create_stream(format!("{io}/Driver4/DriverConfig")).unwrap().write_all(&dcfg).unwrap();
        // Serial Driver5 (Modbus RTU)
        c.create_storage_all(format!("{io}/Driver5/Equipment1")).unwrap();
        let mut dl = vec![0; 8];
        for s in [
            "MODBUS_TCP",
            "Schneider Electric Industries SAS",
            "Schneider_Modbus_PDL_TCP",
            "Driver4",
            "MODBUS_RTU",
            "Schneider Electric Industries SAS",
            "Schneider_ModBus_PDL_ModBus_SIO",
            "Driver5",
        ] {
            dl.extend(lp(s));
        }
        c.create_stream(format!("{io}/DriverList")).unwrap().write_all(&dl).unwrap();
        let mut pl5 = vec![0; 4];
        for s in ["VFD_RTU", "Schneider_ModBus_PCL_ModBus_SIO", "Equipment1"] {
            pl5.extend(lp(s));
        }
        c.create_stream(format!("{io}/Driver5/ProtocolList")).unwrap().write_all(&pl5).unwrap();
        let mut pcfg5 = 7u32.to_le_bytes().to_vec();
        pcfg5.extend(lp("[2]S:5:19200:8:1:0"));
        pcfg5.extend([3, 0, 0, 0]);
        c.create_stream(format!("{io}/Driver5/Equipment1/ProtocolConfig")).unwrap().write_all(&pcfg5).unwrap();
        // NameServer with target "TargetOriginal"
        c.create_storage_all("/Services").unwrap();
        let mut ns = vec![1, 0, 1, 0];
        ns.extend(ns_node(1, &[(2, "TargetOriginal")], &[]));
        ns.extend(10u32.to_le_bytes());
        c.create_stream("/Services/NameServer").unwrap().write_all(&ns).unwrap();

        let before = read_targets(&mut c, None).remove(0);
        assert_eq!(before.name, "TargetOriginal");
        let eth2 = read_eth2(&mut c, &before.storage).unwrap();
        assert_eq!((eth2.ip_address.as_str(), eth2.subnet_mask.as_str()), ("192.168.1.125", "255.255.0.0"));

        let mut dset = BTreeMap::new();
        dset.insert("BaudRate".into(), Some("38400".into()));
        dset.insert("PLCPort".into(), Some("COM2:".into()));
        dset.insert("Parity".into(), None);
        dset.insert("TimeoutPeriod".into(), Some("5000".into()));

        let changes = ExtendedTargetChanges {
            download: Some(DownloadChanges { ip_address: Some("10.1.0.50".into()), ..Default::default() }),
            eth2: Some(Eth2Changes {
                ip_address: Some("192.168.50.10".into()),
                subnet_mask: Some("255.255.255.0".into()),
                default_gateway: Some("192.168.50.1".into()),
            }),
            props: Some(TargetPropsChanges {
                description: Some("HMI Planta".into()),
                download_path: Some("D:\\".into()),
                serial_port: Some("COM3".into()),
                baud_rate: Some(115200),
                new_name: Some("HMI_Planta".into()),
                ..Default::default()
            }),
            drivers: vec![DriverConfigChanges { driver: "MODBUS_TCP".into(), settings: dset }],
            equipment: vec![
                ExtendedEquipmentChanges {
                    name: "PLC_MT".into(),
                    ip_address: Some("10.1.0.10".into()),
                    transport: Some("UDP".into()),
                    secondary_ip: Some("10.1.0.11".into()),
                    frame_length: Some(64),
                    uses_iec_syntax: Some(false),
                    word_order: Some(4),
                    byte_order: Some(1),
                    iec_address_mode: Some(1),
                    ..Default::default()
                },
                ExtendedEquipmentChanges { name: "VFD_RTU".into(), slave_address: Some(12), ..Default::default() },
            ],
        };

        let edit = edit_target_extended(&mut c, &before, &changes, true).unwrap();
        let mut c = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let after = read_targets(&mut c, None).remove(0);
        assert_eq!(serde_json::to_value(&after).unwrap(), serde_json::to_value(&edit.expected).unwrap());
        assert_eq!(after.name, "HMI_Planta");
        assert_eq!(after.description.as_deref(), Some("HMI Planta"));
        assert_eq!(after.download.ip_address.as_deref(), Some("10.1.0.50"));
        assert_eq!(after.download.path.as_deref(), Some("D:\\"));
        assert_eq!(after.download.serial_port.as_deref(), Some("COM3"));
        assert_eq!(after.download.baud_rate, Some(115200));
        let eth2_after = read_eth2(&mut c, &after.storage).unwrap();
        assert_eq!(eth2_after, Eth2Config { ip_address: "192.168.50.10".into(), default_gateway: "192.168.50.1".into(), subnet_mask: "255.255.255.0".into() });
        let drv4 = after.drivers.iter().find(|d| d.name == "MODBUS_TCP").unwrap();
        assert_eq!(drv4.settings.get("BaudRate").map(String::as_str), Some("38400"));
        assert_eq!(drv4.settings.get("PLCPort").map(String::as_str), Some("COM2:"));
        assert_eq!(drv4.settings.get("TimeoutPeriod").map(String::as_str), Some("5000"));
        assert!(!drv4.settings.contains_key("Parity"));
        let plc = drv4.equipment.iter().find(|e| e.name == "PLC_MT").unwrap();
        assert_eq!(plc.address.as_deref(), Some("[4]U:0:10.1.0.10:502:255:1:10.1.0.11:64:0:4:1:0:0:0"));
        let raw_plc = stream(&mut c, &format!("{io}/Driver4/Equipment2/ProtocolConfig")).unwrap();
        assert_eq!(read_protocol_iec_mode(&raw_plc), Some(1));
        let rtu = after.drivers.iter().find(|d| d.name == "MODBUS_RTU").unwrap().equipment[0].address.as_deref();
        assert_eq!(rtu, Some("[2]S:12:19200:8:1:0"));

        // ETH2 on a single-Ethernet model is rejected without modifying anything.
        let bad_eth2 = ExtendedTargetChanges { eth2: Some(Eth2Changes { ip_address: Some("1.2.3.4".into()), ..Default::default() }), ..Default::default() };
        assert!(edit_target_extended(&mut c, &after, &bad_eth2, false).is_err());
    }

    fn corpus_vdz(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus")
            .join(name)
    }

    #[test]
    fn corpus_io_streams_roundtrip_byte_for_byte() {
        let candidates = [
            corpus_vdz("McpAlarmas.vdz"),
            corpus_vdz("McpCarpetas.vdz"),
            corpus_vdz("McpDosTargets.vdz"),
            std::path::PathBuf::from(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz"),
            std::path::PathBuf::from(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz"),
            std::path::PathBuf::from(r"tests/fixtures/SAMPLE_LAB3.vdz"),
        ];
        // Local exports and installed Designer examples are independently optional.
        for path in &candidates {
            if !path.exists() {
                continue;
            }
            let mut c = open_vdz(path).unwrap();
            let raw_ns = stream(&mut c, "/Services/NameServer").unwrap();
            let ns = NameServerTree::parse(&raw_ns).unwrap_or_else(|| panic!("NameServer parse failed for {}", path.display()));
            let ns_re = ns.encode();
            assert_eq!(NameServerTree::parse(&ns_re).as_ref(), Some(&ns), "NameServer roundtrip for {}", path.display());
            assert!(parse_name_server(&ns_re).is_some());

            for target in target_storages(&c) {
                let io = io_path(&c, &format!("/Targets/{target}"));
                let raw_dl = stream(&mut c, &format!("{io}/DriverList")).unwrap();
                let dl = DriverListStream::parse(&raw_dl).unwrap_or_else(|| panic!("DriverList parse failed for {}:{target}", path.display()));
                assert_eq!(dl.version, 6);
                for drv in &dl.entries {
                    let dpath = format!("{io}/{}", drv.storage);
                    let raw_pl = stream(&mut c, &format!("{dpath}/ProtocolList")).unwrap();
                    let pl = ProtocolListStream::parse(&raw_pl).unwrap_or_else(|| panic!("ProtocolList parse failed for {}:{dpath}", path.display()));
                    assert_eq!(pl.encode(), raw_pl, "ProtocolList byte-exact roundtrip for {}:{dpath}", path.display());
                    for eq in &pl.entries {
                        let epath = format!("{dpath}/{}", eq.storage);
                        let raw_dev = stream(&mut c, &format!("{epath}/DeviceList")).unwrap();
                        let dev = DeviceListStream::parse(&raw_dev).unwrap_or_else(|| panic!("DeviceList parse failed for {}:{epath}", path.display()));
                        assert_eq!(dev.encode(), raw_dev, "DeviceList byte-exact roundtrip for {}:{epath}", path.display());
                        for sg in &dev.entries {
                            let ppath = format!("{epath}/{}/DeviceProperties", sg.storage);
                            let raw_props = stream(&mut c, &ppath).unwrap();
                            let props = DevicePropertiesStream::parse(&raw_props)
                                .unwrap_or_else(|| panic!("DeviceProperties parse failed for {}:{ppath}", path.display()));
                            assert_eq!(props.encode(), raw_props, "DeviceProperties byte-exact roundtrip for {}:{ppath}", path.display());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn reads_and_edits_scan_groups_on_real_corpus_vdz() {
        let path = corpus_vdz("McpCarpetas.vdz");
        if !path.is_file() {
            return;
        }
        let mut c = open_vdz(&path).unwrap();
        let targets = read_targets(&mut c, None);
        let t = &targets[0];
        let drv = &t.drivers[0];
        let eq = &drv.equipment[0];

        let sgs = read_scan_groups(&mut c, &t.storage, &drv.storage, &eq.storage).unwrap();
        assert_eq!(sgs.len(), 1);
        assert_eq!(sgs[0].name, "ModbusEquipment01SG01");
        assert_eq!(sgs[0].storage, "ScanGroup1");
        assert_eq!(sgs[0].scan_rate_ms, Some(250));
        assert_eq!(sgs[0].data_sharing, Some(0));

        // Edit scan rate (Fast = 50 ms) and rename scan group.
        let changes = edit_scan_group(
            &mut c,
            &t.storage,
            &drv.storage,
            &eq.storage,
            "ModbusEquipment01SG01",
            &ScanGroupChanges { new_name: Some("FastPollSG01".into()), scan_rate_ms: Some(50) },
        )
        .unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].field, "scan_rate_ms");
        assert_eq!(changes[0].after, "50");
        assert_eq!(changes[1].field, "name");
        assert_eq!(changes[1].before.as_deref(), Some("ModbusEquipment01SG01"));
        assert_eq!(changes[1].after, "FastPollSG01");

        // Roundtrip through CFB bytes.
        let mut c2 = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let sgs_after = read_scan_groups(&mut c2, &t.storage, &drv.storage, &eq.storage).unwrap();
        assert_eq!(sgs_after.len(), 1);
        assert_eq!(sgs_after[0].name, "FastPollSG01");
        assert_eq!(sgs_after[0].scan_rate_ms, Some(50));

        // Verify read_targets populates scan_group_details with classified mode/display.
        let targets_after = read_targets(&mut c2, None);
        let sg_det = &targets_after[0].drivers[0].equipment[0].scan_group_details[0];
        assert_eq!(sg_det.scan_mode, Some(vijeo_core::ScanRateMode::Fast));
        assert_eq!(sg_det.scan_rate_display.as_deref(), Some("Fast (50 ms)"));

        // Verify NameServer reflects the renamed scan group.
        let ns = NameServerTree::parse(&stream(&mut c2, "/Services/NameServer").unwrap()).unwrap();
        let io = io_path(&c2, &format!("/Targets/{}", t.storage));
        let drv_list = DriverListStream::parse(&stream(&mut c2, &format!("{io}/DriverList")).unwrap()).unwrap();
        let mut ns_mut = ns.clone();
        let sg_node = ns_mut.find_group_mut(drv_list.ns_scan_group_group).unwrap();
        assert!(sg_node.entries.iter().any(|(_, n)| n == "FastPollSG01"));
        assert!(!sg_node.entries.iter().any(|(_, n)| n == "ModbusEquipment01SG01"));

        // UserDefined whole seconds (00:05 = 5000 ms, 60:00 = 3_600_000 ms) and Slow (1000 ms) succeed.
        for rate in [1000, 2000, 5000, 90_000, 3_600_000] {
            let ch = edit_scan_group(&mut c2, &t.storage, &drv.storage, &eq.storage, "FastPollSG01", &ScanGroupChanges { scan_rate_ms: Some(rate), ..Default::default() }).unwrap();
            assert_eq!(ch.len(), 1);
        }

        // Invalid scan_rate_ms (0, 100, 500, 1500, 2500, 3_601_000) or empty changes rejected cleanly.
        assert!(edit_scan_group(&mut c2, &t.storage, &drv.storage, &eq.storage, "FastPollSG01", &ScanGroupChanges::default()).is_err());
        for bad in [0, 100, 500, 1500, 2500, 3_601_000, 86_400_000] {
            assert!(
                edit_scan_group(&mut c2, &t.storage, &drv.storage, &eq.storage, "FastPollSG01", &ScanGroupChanges { scan_rate_ms: Some(bad), ..Default::default() }).is_err(),
                "expected invalid scan_rate_ms {bad} to fail"
            );
        }
    }

    #[test]
    fn adds_and_removes_modbus_tcp_equipment_offline_on_real_vdz() {
        let path = corpus_vdz("McpCarpetas.vdz");
        if !path.is_file() {
            return;
        }
        let mut c = open_vdz(&path).unwrap();
        let t_before = read_targets(&mut c, None).remove(0);
        assert_eq!(t_before.drivers[0].equipment.len(), 1);

        // Add cloned equipment under existing ModbusTCP driver (UserDefined 00:05 = 5000 ms).
        let added = add_equipment_offline(
            &mut c,
            &t_before.storage,
            &OfflineEquipmentAdd {
                driver: "ModbusTCP".into(),
                name: "PLC_Bomba2".into(),
                clone_from: Some("M221_Controller".into()),
                ip_address: Some("10.0.0.55".into()),
                port: Some(5020),
                unit_id: Some(7),
                scan_group_name: Some("PLC_Bomba2_SG".into()),
                scan_rate_ms: Some(5000),
            },
        )
        .unwrap();
        assert_eq!(added.equipment.name, "PLC_Bomba2");
        assert_eq!(added.equipment.storage, "Equipment2");
        assert_eq!(added.equipment.ip_address.as_deref(), Some("10.0.0.55"));
        assert_eq!(added.equipment.port, Some(5020));
        assert_eq!(added.equipment.unit_id, Some(7));
        assert_eq!(added.scan_group.name, "PLC_Bomba2_SG");
        assert_eq!(added.scan_group.scan_rate_ms, Some(5000));

        // Duplicate equipment name rejected without mutating.
        assert!(add_equipment_offline(
            &mut c,
            &t_before.storage,
            &OfflineEquipmentAdd { driver: "ModbusTCP".into(), name: "PLC_Bomba2".into(), ..Default::default() },
        )
        .is_err());

        // Roundtrip through CFB bytes and verify everything reads back cleanly.
        let mut c2 = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let t_after = read_targets(&mut c2, None).remove(0);
        assert_eq!(t_after.drivers[0].equipment.len(), 2);
        let eq2 = t_after.drivers[0].equipment.iter().find(|e| e.name == "PLC_Bomba2").unwrap();
        assert_eq!((eq2.ip_address.as_deref(), eq2.port, eq2.unit_id), (Some("10.0.0.55"), Some(5020), Some(7)));
        let sgs2 = read_scan_groups(&mut c2, &t_after.storage, &t_after.drivers[0].storage, &eq2.storage).unwrap();
        assert_eq!(sgs2.len(), 1);
        assert_eq!(sgs2[0].name, "PLC_Bomba2_SG");
        assert_eq!(sgs2[0].scan_rate_ms, Some(5000));
        assert_eq!(eq2.scan_group_details[0].scan_mode, Some(vijeo_core::ScanRateMode::UserDefined));
        assert_eq!(eq2.scan_group_details[0].scan_interval.as_deref(), Some("00:05"));

        // Remove the newly added equipment and verify clean removal + monotonic next_equipment_num.
        let removed = remove_equipment_offline(&mut c2, &t_after.storage, "ModbusTCP", "PLC_Bomba2").unwrap();
        assert_eq!(removed.equipment, "PLC_Bomba2");
        assert_eq!(removed.storage, "Equipment2");
        assert_eq!(removed.removed_scan_groups, vec!["PLC_Bomba2_SG"]);

        let mut c3 = cfb::CompoundFile::open(Cursor::new(into_bytes(c2).unwrap())).unwrap();
        let t_final = read_targets(&mut c3, None).remove(0);
        assert_eq!(t_final.drivers[0].equipment.len(), 1);
        assert_eq!(t_final.drivers[0].equipment[0].name, "M221_Controller");

        // Verify next_equipment_num stayed monotonic (3) and NameServer no longer has PLC_Bomba2 / PLC_Bomba2_SG.
        let io = io_path(&c3, &format!("/Targets/{}", t_final.storage));
        let pl = ProtocolListStream::parse(&stream(&mut c3, &format!("{io}/{}/ProtocolList", t_final.drivers[0].storage)).unwrap()).unwrap();
        assert_eq!(pl.next_equipment_num, 3);
        let dl = DriverListStream::parse(&stream(&mut c3, &format!("{io}/DriverList")).unwrap()).unwrap();
        let mut ns = NameServerTree::parse(&stream(&mut c3, "/Services/NameServer").unwrap()).unwrap();
        assert!(!ns.find_group_mut(dl.ns_equipment_group).unwrap().entries.iter().any(|(_, n)| n == "PLC_Bomba2"));
        assert!(!ns.find_group_mut(dl.ns_scan_group_group).unwrap().entries.iter().any(|(_, n)| n == "PLC_Bomba2_SG"));
    }

    #[test]
    fn rejects_unverified_driver_family_and_handles_localized_scan_groups() {
        // Compact_Hardwired_M221.vdz has both ModbusTCP (verified) and SoMachineNetwork01 (unverified OMS driver).
        let hardwired = std::path::Path::new(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz");
        if hardwired.exists() {
            let mut c = open_vdz(hardwired).unwrap();
            let t = read_targets(&mut c, None).remove(0);
            let err = add_equipment_offline(
                &mut c,
                &t.storage,
                &OfflineEquipmentAdd { driver: "SoMachineNetwork01".into(), name: "TestOmsEq".into(), ..Default::default() },
            )
            .unwrap_err();
            assert!(err.to_string().contains("Schneider_Modbus_PDL_TCP"), "{err}");
        }

        // SAMPLE_LAB3.vdz has a Spanish localized scan group storage "Grupo de escaneo1" on Equipment2.
        let lab3 = std::path::Path::new(r"tests/fixtures/SAMPLE_LAB3.vdz");
        if lab3.exists() {
            let mut c = open_vdz(lab3).unwrap();
            let t = read_targets(&mut c, None).remove(0);
            let drv = &t.drivers[0];
            let eq = drv.equipment.iter().find(|e| e.storage == "Equipment2").unwrap();
            let sgs = read_scan_groups(&mut c, &t.storage, &drv.storage, &eq.storage).unwrap();
            assert_eq!(sgs.len(), 1);
            assert_eq!(sgs[0].storage, "Grupo de escaneo1");
            assert_eq!(sgs[0].scan_rate_ms, Some(250));
            let ch = edit_scan_group(
                &mut c,
                &t.storage,
                &drv.storage,
                &eq.storage,
                &sgs[0].name,
                &ScanGroupChanges { scan_rate_ms: Some(1000), ..Default::default() },
            )
            .unwrap();
            assert_eq!(ch.len(), 1);
            let sgs2 = read_scan_groups(&mut c, &t.storage, &drv.storage, &eq.storage).unwrap();
            assert_eq!(sgs2[0].scan_rate_ms, Some(1000));
        }
    }

    #[test]
    fn edit_target_extended_edits_equipment_scan_rate_and_validates_non_standard_rates() {
        let path = corpus_vdz("McpCarpetas.vdz");
        if !path.is_file() {
            return;
        }
        let mut c = open_vdz(&path).unwrap();
        let before = read_targets(&mut c, None).remove(0);
        assert_eq!(before.drivers[0].equipment[0].scan_group_details[0].scan_rate_ms, Some(250));

        // Update equipment scan rate via edit_target_extended to UserDefined 01:30 (90_000 ms).
        let ch = ExtendedTargetChanges {
            equipment: vec![ExtendedEquipmentChanges {
                name: "M221_Controller".into(),
                scan_rate_ms: Some(90_000),
                ..Default::default()
            }],
            ..Default::default()
        };
        let edit = edit_target_extended(&mut c, &before, &ch, false).unwrap();
        assert_eq!(edit.changes.len(), 1);
        assert_eq!(edit.changes[0].field, "scan_rate_ms");
        assert_eq!(edit.changes[0].before.as_deref(), Some("250"));
        assert_eq!(edit.changes[0].after, "90000");

        let mut c2 = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let after = read_targets(&mut c2, None).remove(0);
        assert_eq!(serde_json::to_value(&after).unwrap(), serde_json::to_value(&edit.expected).unwrap());
        let sg = &after.drivers[0].equipment[0].scan_group_details[0];
        assert_eq!(sg.scan_mode, Some(vijeo_core::ScanRateMode::UserDefined));
        assert_eq!(sg.scan_interval.as_deref(), Some("01:30"));
        assert_eq!(sg.scan_rate_display.as_deref(), Some("UserDefined (01:30)"));

        // Injecting a non-standard 500 ms directly triggers warnings in both validate_io and vdz_validate.
        let io = io_path(&c2, &format!("/Targets/{}", after.storage));
        let dp_path = format!(
            "{io}/{}/{}/{}/DeviceProperties",
            after.drivers[0].storage,
            after.drivers[0].equipment[0].storage,
            sg.storage
        );
        let mut bad_dp = stream(&mut c2, &dp_path).unwrap();
        bad_dp[4..8].copy_from_slice(&500u32.to_le_bytes());
        write_stream(&mut c2, &dp_path, &bad_dp).unwrap();
        let bad_target = read_targets(&mut c2, None).remove(0);
        let mut io_diags = Vec::new();
        crate::validator::rules::io::validate_io(&bad_target, &mut io_diags);
        assert!(
            io_diags.iter().any(|d| d.line.contains("non-standard scan rate (500 ms)")),
            "expected validate_io warning on 500 ms, got: {io_diags:?}"
        );
        let vdz_rep = crate::vdz_validate::validate_cfb(
            &mut c2,
            None,
            &crate::vdz_validate::ValidateOptions { include_scripts: false, ..Default::default() },
        )
        .unwrap();
        assert!(
            vdz_rep.diagnostics.iter().any(|d| d.rule == "invalid_scan_rate"),
            "expected vdz_validate invalid_scan_rate warning, got: {:?}",
            vdz_rep.diagnostics
        );
    }

    #[test]
    fn sample_site_lab5_in_memory_all_four_scan_modes_roundtrip() {
        let p = std::path::Path::new(r"tests/fixtures/SAMPLE_LAB5_B.vdz");
        if !p.is_file() {
            return;
        }
        // Read-only into memory (NEVER mutates original .vdz).
        let mut c = open_vdz(p).unwrap();
        let before = read_targets(&mut c, None).remove(0);
        let eqs = &before.drivers[0].equipment;
        assert!(eqs.len() >= 21, "expected 21 equipment items in SAMPLE_LAB5");
        assert!(eqs.iter().all(|e| e.scan_group_details.len() == 1 && e.scan_group_details[0].scan_rate_ms == Some(250)));

        // Configure 4 different equipment items to Fast (50), Medium (250), Slow (1000), and UserDefined (01:30 = 90_000).
        let changes = ExtendedTargetChanges {
            equipment: vec![
                ExtendedEquipmentChanges { name: "LAB5_PLC_MT".into(), scan_rate_ms: Some(50), ..Default::default() },
                ExtendedEquipmentChanges { name: "LAB5_PLC_BT".into(), scan_rate_ms: Some(1000), ..Default::default() },
                ExtendedEquipmentChanges { name: "LAB5_PM3".into(), scan_rate_ms: Some(90_000), ..Default::default() },
                ExtendedEquipmentChanges { name: "LAB1_PLC_MT".into(), scan_rate_ms: Some(3_600_000), ..Default::default() },
            ],
            ..Default::default()
        };
        let edit = edit_target_extended(&mut c, &before, &changes, true).unwrap();
        assert_eq!(edit.changes.len(), 4);

        let mut c2 = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let after = read_targets(&mut c2, None).remove(0);
        let rate_of = |name: &str| {
            after.drivers[0]
                .equipment
                .iter()
                .find(|e| e.name == name)
                .unwrap()
                .scan_group_details[0]
                .clone()
        };
        assert_eq!(rate_of("LAB5_PLC_MT").scan_mode, Some(vijeo_core::ScanRateMode::Fast));
        assert_eq!(rate_of("LAB5_PLC_BT").scan_mode, Some(vijeo_core::ScanRateMode::Slow));
        assert_eq!(rate_of("LAB5_PM3").scan_interval.as_deref(), Some("01:30"));
        assert_eq!(rate_of("LAB1_PLC_MT").scan_interval.as_deref(), Some("60:00"));
        // Spanish localized storage "Grupo de escaneo1" preserved cleanly on LAB1_PLC_MT
        assert_eq!(rate_of("LAB1_PLC_MT").storage, "Grupo de escaneo1");
    }

    #[test]
    fn renames_equipment_offline_including_sample_site_lab5_batch_and_swap() {
        // 1. Single rename + validation on McpCarpetas.vdz
        let path = corpus_vdz("McpCarpetas.vdz");
        if path.is_file() {
            let mut c = open_vdz(&path).unwrap();
            let before = read_targets(&mut c, None).remove(0);
            let old_eq = before.drivers[0].equipment[0].name.clone();
            // Invalid identifier rejected
            assert!(rename_equipment_offline(&mut c, &before.storage, None, &old_eq, "Bad Name!").is_err());
            // Rename succeeds
            let info = rename_equipment_offline(&mut c, &before.storage, None, &old_eq, "M221_Renamed").unwrap();
            assert_eq!(info.old_name, old_eq);
            assert_eq!(info.new_name, "M221_Renamed");
            let mut c2 = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
            let after = read_targets(&mut c2, None).remove(0);
            assert_eq!(after.drivers[0].equipment[0].name, "M221_Renamed");
            // NameServer updated
            let io = io_path(&c2, &format!("/Targets/{}", after.storage));
            let dl = DriverListStream::parse(&stream(&mut c2, &format!("{io}/DriverList")).unwrap()).unwrap();
            let mut ns = NameServerTree::parse(&stream(&mut c2, "/Services/NameServer").unwrap()).unwrap();
            let eq_entries = &ns.find_group_mut(dl.ns_equipment_group).unwrap().entries;
            assert!(eq_entries.iter().any(|(_, n)| n == "M221_Renamed"));
            assert!(!eq_entries.iter().any(|(_, n)| n == &old_eq));
        }

        // 2. Real SAMPLE_LAB5_B.vdz (read-only into memory): rename all 6 LABx_PM3/PM4 -> PM1/PM2 + TagDB sync + swap
        let p = std::path::Path::new(r"tests/fixtures/SAMPLE_LAB5_B.vdz");
        if !p.is_file() {
            return;
        }
        let mut c = open_vdz(p).unwrap();
        let before = read_targets(&mut c, None).remove(0);
        let pairs = [
            ("LAB1_PM3", "LAB1_PM1"),
            ("LAB1_PM4", "LAB1_PM2"),
            ("LAB3_PM3", "LAB3_PM1"),
            ("LAB3_PM4", "LAB3_PM2"),
            ("LAB5_PM3", "LAB5_PM1"),
            ("LAB5_PM4", "LAB5_PM2"),
        ];
        // Collision with existing equipment rejected without mutating
        let collision = ExtendedTargetChanges {
            equipment: vec![ExtendedEquipmentChanges {
                name: "LAB1_PM3".into(),
                new_name: Some("LAB1_PM4".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(edit_target_extended(&mut c, &before, &collision, true).is_err());

        // Batch rename all 6 equipment items
        let changes = ExtendedTargetChanges {
            equipment: pairs
                .iter()
                .map(|(old, new)| ExtendedEquipmentChanges {
                    name: (*old).into(),
                    new_name: Some((*new).into()),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let edit = edit_target_extended(&mut c, &before, &changes, true).unwrap();
        assert_eq!(edit.renamed_equipment.len(), 6);
        assert_eq!(edit.changes.len(), 6);

        // Sync TagDatabase scan group labels
        let raw_db = stream(&mut c, "/Services/TagDatabase").unwrap();
        let raw_ns = stream(&mut c, "/Services/NameServer").unwrap();
        let mut db = crate::tagdb::TagDb::parse(raw_db, raw_ns).unwrap();
        let db_renames: Vec<(String, String, Vec<u32>)> = edit
            .renamed_equipment
            .iter()
            .map(|r| (r.old_name.clone(), r.new_name.clone(), r.scan_group_ns_ids.clone()))
            .collect();
        let updated_sgs = db.rename_equipment_scan_groups(&db_renames).unwrap();
        assert_eq!(updated_sgs, 6);
        let (db_bytes, _) = db.into_streams();
        write_stream(&mut c, "/Services/TagDatabase", &db_bytes).unwrap();

        // Roundtrip CFB and verify ProtocolList, NameServer, and TagDatabase variables
        let mut c2 = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let after = read_targets(&mut c2, None).remove(0);
        let eq_names: Vec<&str> = after.drivers[0].equipment.iter().map(|e| e.name.as_str()).collect();
        for (old, new) in &pairs {
            assert!(eq_names.contains(new), "missing renamed equipment {new}");
            assert!(!eq_names.contains(old), "old equipment {old} still present");
        }
        let db2 = crate::tagdb::TagDb::parse(
            stream(&mut c2, "/Services/TagDatabase").unwrap(),
            stream(&mut c2, "/Services/NameServer").unwrap(),
        )
        .unwrap();
        let vars = db2.variables(&after.name, false, false);
        for (old, new) in &pairs {
            assert!(
                vars.iter().any(|v| v.extra.get("ScanGroup").map(String::as_str) == Some(*new)),
                "expected variables with ScanGroup={new}"
            );
            assert!(
                !vars.iter().any(|v| v.extra.get("ScanGroup").map(String::as_str) == Some(*old)),
                "stale variables still reference ScanGroup={old}"
            );
        }

        // Atomic swap LAB1_PM1 <-> LAB1_PM2 in one edit
        let swap = ExtendedTargetChanges {
            equipment: vec![
                ExtendedEquipmentChanges { name: "LAB1_PM1".into(), new_name: Some("LAB1_PM2".into()), ..Default::default() },
                ExtendedEquipmentChanges { name: "LAB1_PM2".into(), new_name: Some("LAB1_PM1".into()), ..Default::default() },
            ],
            ..Default::default()
        };
        let swap_edit = edit_target_extended(&mut c2, &after, &swap, true).unwrap();
        assert_eq!(swap_edit.renamed_equipment.len(), 2);
    }
}
