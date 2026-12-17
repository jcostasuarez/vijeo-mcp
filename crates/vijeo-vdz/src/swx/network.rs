//! Reading/editing target properties (`PrimaryTarget\Document`), ETH1/ETH2 networks, and driver/equipment configuration.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use vijeo_core::{
    format_suggestions, ConfigChange, DownloadChanges, EquipmentChanges, TargetConfig, TargetConfigChanges, TargetDownload, VijeoError, VijeoResult,
};

use super::drivers::{
    prepare_equipment_default_scan_rate, prepare_equipment_renames, EquipmentRenameSpec, RenamedEquipmentInfo,
};
use super::{io_path, lp_at, parse_name_server, settings, stream, target_names, u16_at, u32_at, utf16, write_stream, Cfb};

/// `u32 version + u32 bytes + UTF-16`.
pub(super) fn versioned_text(b: &[u8]) -> Option<String> {
    let len = u32::from_le_bytes(b.get(4..8)?.try_into().ok()?) as usize;
    let s = utf16(b.get(8..8 + len)?)?;
    Some(s.trim_end_matches('\0').to_owned())
}

/// MFC `CString` values (`FF FE FF` + character count + UTF-16) with their end offsets.
pub(super) fn mfc_strings(b: &[u8]) -> Vec<(String, usize)> {
    mfc_spans(b).into_iter().map(|(s, _, end)| (s, end)).collect()
}

/// Like [`mfc_strings`], also returning the start offset of each string (the `FF FE FF` prefix).
pub(super) fn mfc_spans(b: &[u8]) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 4 <= b.len() {
        if b[i..i + 3] != [0xFF, 0xFE, 0xFF] {
            i += 1;
            continue;
        }
        let (len, start) = match b[i + 3] {
            0xFF => match b.get(i + 4..i + 6).map(|x| u16::from_le_bytes([x[0], x[1]])) {
                Some(0xFFFF) => match b.get(i + 6..i + 10) {
                    Some(x) => (u32::from_le_bytes(x.try_into().unwrap()) as usize, i + 10),
                    None => break,
                },
                Some(n) => (n as usize, i + 6),
                None => break,
            },
            n => (n as usize, i + 4),
        };
        match b.get(start..start + 2 * len).and_then(utf16) {
            Some(s) => {
                out.push((s, i, start + 2 * len));
                i = start + 2 * len;
            }
            None => i += 3,
        }
    }
    out
}

/// Encodes an MFC `CString`: `FF FE FF`, character count (`u8`, or `FF` + `u16`, or `FF FF FF` + `u32`), and UTF-16.
pub(super) fn mfc_encode(s: &str) -> Vec<u8> {
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut out = vec![0xFF, 0xFE, 0xFF];
    match units.len() {
        n if n < 0xFF => out.push(n as u8),
        n if n < 0xFFFF => {
            out.push(0xFF);
            out.extend((n as u16).to_le_bytes());
        }
        n => {
            out.extend([0xFF, 0xFF, 0xFF]);
            out.extend((n as u32).to_le_bytes());
        }
    }
    out.extend(units.iter().flat_map(|u| u.to_le_bytes()));
    out
}

pub(super) fn is_ipv4(s: &str) -> bool {
    s.parse::<std::net::Ipv4Addr>().is_ok()
}

fn is_image(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    [".jpg", ".jpeg", ".bmp", ".png", ".gif"].iter().any(|e| l.ends_with(e))
}

/// Target properties. Order verified on GTO/STO/GTU: family, description, model, IP, subnet mask,
/// default gateway, download path, serial port (followed by the baud rate as a `u32`). The resolution
/// is stored as two `u16` values (width, height) 6 bytes after the default gateway (verified across
/// 20 projects: 320x240, 800x600, 1024x768, 1280x800).
pub(super) struct TargetProps {
    pub(super) family: Option<String>,
    pub(super) description: Option<String>,
    pub(super) model: Option<String>,
    pub(super) resolution: Option<String>,
    pub(super) download: TargetDownload,
    pub(super) splash_file: Option<String>,
    pub(super) startup: Option<vijeo_core::TargetStartupConfig>,
    pub(super) other_values: Vec<String>,
}

/// The first 8 strings of `Document` are the known-position properties ([`TargetProps`]). iPC
/// models store the family under its commercial name (`iPC Series`) instead of `Target_*`, so they
/// are recognized by the model code (`Model_IPC_RACK_RSO`, or `TARGET_HMI_P6` on Harmony P6;
/// verified with `--probe-models`).
pub(super) fn is_labelled<'a>(texts: impl IntoIterator<Item = &'a String>) -> bool {
    let t: Vec<&String> = texts.into_iter().take(8).collect();
    let model_code = |s: &str| ["model_", "target_"].iter().any(|p| s.to_ascii_lowercase().starts_with(p));
    t.len() == 8
        && (t[0].starts_with("Target_") || (!t[0].is_empty() && model_code(t[2])))
        && t[3..6].iter().all(|s| s.is_empty() || is_ipv4(s))
}

pub(super) fn target_props(doc: &[u8]) -> TargetProps {
    let strings = mfc_strings(doc);
    let s = |i: usize| strings.get(i).map(|(v, _)| v.clone()).filter(|v| !v.is_empty());
    let labelled = is_labelled(strings.iter().map(|(s, _)| s));
    let mut props = TargetProps {
        family: None,
        description: None,
        model: None,
        resolution: None,
        download: TargetDownload::default(),
        splash_file: None,
        startup: None,
        other_values: Vec::new(),
    };
    let mut rest = 0;
    if labelled {
        let baud = doc.get(strings[7].1..strings[7].1 + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap())).filter(|b| (300..=1_000_000).contains(b));
        let at = strings[5].1 + 6;
        props.resolution = doc
            .get(at..at + 4)
            .map(|x| (u16::from_le_bytes([x[0], x[1]]), u16::from_le_bytes([x[2], x[3]])))
            .filter(|(w, h)| (1..=8192).contains(w) && (1..=8192).contains(h))
            .map(|(w, h)| format!("{w}x{h}"));
        props.family = s(0);
        props.description = s(1);
        props.model = s(2);
        props.download = TargetDownload { ip_address: s(3), subnet_mask: s(4), default_gateway: s(5), path: s(6), serial_port: s(7), baud_rate: baud };
        rest = 8;
    }
    for (v, _) in &strings[rest.min(strings.len())..] {
        if v.is_empty() {
            continue;
        }
        if props.splash_file.is_none() && is_image(v) {
            props.splash_file = Some(v.clone());
        } else {
            props.other_values.push(v.clone());
        }
    }
    super::target_doc::refine_target_props(doc, &mut props);
    props
}

/// `[4]T:0:172.20.10.167:502:255:0:...` -> `(IP, port, unit ID if Modbus TCP)`.
pub(super) fn equipment_address(address: &str, protocol: Option<&str>) -> (Option<String>, Option<u16>, Option<u8>) {
    let body = address.split_once(']').map(|(_, r)| r).unwrap_or(address);
    let fields: Vec<&str> = body.split(':').map(str::trim).collect();
    let Some(ip_at) = fields.iter().position(|f| is_ipv4(f)) else { return (None, None, None) };
    let port = fields.get(ip_at + 1).and_then(|p| p.parse().ok());
    let unit = port.and(is_modbus_tcp(protocol).then(|| fields.get(ip_at + 2).and_then(|u| u.parse().ok())).flatten());
    (Some(fields[ip_at].to_owned()), port, unit)
}

fn is_modbus_tcp(protocol: Option<&str>) -> bool {
    protocol.is_some_and(|p| {
        let p = p.to_ascii_lowercase();
        p.contains("modbus") && p.contains("tcp")
    })
}

/// Rewrites `address` with a new IP and, for Modbus TCP only, a new port or unit ID (the two fields
/// immediately following the IP). All other fields are left untouched.
pub(super) fn edit_equipment_address(address: &str, modbus_tcp: bool, ip: Option<&str>, port: Option<u16>, unit: Option<u8>) -> Result<String, String> {
    let (prefix, body) = match address.split_once(']') {
        Some((p, rest)) => (&address[..p.len() + 1], rest),
        None => ("", address),
    };
    let mut fields: Vec<String> = body.split(':').map(str::to_owned).collect();
    let ip_at = fields.iter().position(|f| is_ipv4(f.trim())).ok_or("equipment configuration has no IPv4 address")?;
    if (port.is_some() || unit.is_some()) && !modbus_tcp {
        return Err("port and unit_id can only be changed on Modbus TCP equipment".into());
    }
    let mut set = |at: usize, what: &str, value: String, ok: fn(&str) -> bool| match fields.get_mut(at) {
        Some(f) if ok(f.trim()) => {
            *f = value;
            Ok(())
        }
        _ => Err(format!("equipment configuration has no {what} after the IP: {address}")),
    };
    if let Some(ip) = ip {
        set(ip_at, "IP", ip.to_owned(), |_| true)?;
    }
    if let Some(p) = port {
        set(ip_at + 1, "port", p.to_string(), |f| f.parse::<u16>().is_ok())?;
    }
    if let Some(u) = unit {
        set(ip_at + 2, "unit ID", u.to_string(), |f| f.parse::<u8>().is_ok())?;
    }
    Ok(format!("{prefix}{}", fields.join(":")))
}

/// Rewrites `ProtocolConfig` with a new string, preserving the version and trailing data (IEC mode,
/// second string, and counter; inventory §12.8), and keeping null termination if it was present.
pub(super) fn with_protocol_text(b: &[u8], text: &str) -> Option<Vec<u8>> {
    let len = u32_at(b, 4)? as usize;
    let old = b.get(8..8 + len)?;
    let nul = old.ends_with(&[0, 0]);
    let body: Vec<u8> = text.encode_utf16().chain(nul.then_some(0)).flat_map(u16::to_le_bytes).collect();
    let mut out = b[..4].to_vec();
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    out.extend_from_slice(&b[8 + len..]);
    Some(out)
}

/// Canonical Modbus TCP protocol profile extracted from a `ProtocolConfig` stream.
/// Masks per-equipment endpoint fields (`ip`, `port`, `unit_id`) while preserving transport,
/// secondary IP, frame length, IEC syntax, word/byte order, extra flags, binary version, and
/// binary tail (including `iec_address_mode`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProtocolProfile {
    pub(super) version: u32,
    pub(super) masked_address: String,
    pub(super) tail: Vec<u8>,
    pub(super) iec_address_mode: Option<i32>,
}

impl ProtocolProfile {
    pub(super) fn describe(&self) -> String {
        match self.iec_address_mode {
            Some(m) => format!("{} (iec_mode={m})", self.masked_address),
            None => self.masked_address.clone(),
        }
    }
}

/// Extracts the canonical [`ProtocolProfile`] from a raw `ProtocolConfig` stream.
pub(super) fn protocol_config_profile(raw: &[u8]) -> Option<ProtocolProfile> {
    let version = u32_at(raw, 0)?;
    let len = u32_at(raw, 4)? as usize;
    let addr = versioned_text(raw)?;
    let tail = raw.get(8 + len..)?.to_vec();
    let iec_address_mode = read_protocol_iec_mode(raw);

    let (prefix, body) = match addr.split_once(']') {
        Some((p, rest)) => (&addr[..p.len() + 1], rest),
        None => ("", addr.as_str()),
    };
    let mut fields: Vec<String> = body.split(':').map(str::to_owned).collect();
    if let Some(ip_at) = fields.iter().position(|f| is_ipv4(f.trim())) {
        fields[ip_at] = "<ip>".to_owned();
        if let Some(p) = fields.get_mut(ip_at + 1) {
            if p.trim().parse::<u16>().is_ok() {
                *p = "<port>".to_owned();
            }
        }
        if let Some(u) = fields.get_mut(ip_at + 2) {
            if u.trim().parse::<u8>().is_ok() {
                *u = "<unit>".to_owned();
            }
        }
    }
    let masked_address = format!("{prefix}{}", fields.join(":"));
    Some(ProtocolProfile { version, masked_address, tail, iec_address_mode })
}

/// Canonical IPv4 address; when `mask` is true, also validates that the bits form a contiguous subnet mask.
pub(super) fn parse_ipv4(field: &str, value: &str, mask: bool) -> VijeoResult<String> {
    let ip: std::net::Ipv4Addr = value.trim().parse().map_err(|_| VijeoError::invalid(field, format!("'{value}' is not a valid IPv4 address")))?;
    let bits = u32::from(ip);
    if mask && bits.leading_ones() + bits.trailing_zeros() != 32 {
        return Err(VijeoError::invalid(field, format!("'{value}' is not a valid subnet mask")));
    }
    Ok(ip.to_string())
}

/// Return indices in API order [IP, gateway, mask]. The native layout ends with
/// [ETH1 copy, IPAddress1, Subnetmask1, DefaultGateway1] just before DHCP2.
fn network_indices(doc: &[u8], spans: &[(String, usize, usize)], dual: bool) -> Option<[usize; 3]> {
    if let Some(layout) = super::parse_target_doc_layout(doc) {
        let end = layout.eth2_dhcp_enabled_at?;
        let gw = spans.iter().position(|s| s.2 == end)?;
        let first = gw.checked_sub(3)?;
        if !spans[first..=gw].windows(2).all(|w| w[0].2 == w[1].1) {
            return None;
        }
        if !dual {
            // Only the IP is mirrored. Never touch the adjacent ETH2 fields.
            return (spans[first].0 == spans[3].0).then_some([first, 5, 4]);
        }
        return Some([gw - 2, gw, gw - 1]);
    }
    // Legacy documents with an isolated IP/gateway/mask tuple. Refuse ambiguous layouts.
    let mut candidates = (8..spans.len().saturating_sub(2)).filter(|&k| {
        is_ipv4(&spans[k].0) && is_ipv4(&spans[k + 1].0) && is_valid_nonzero_mask(&spans[k + 2].0)
            && spans.get(k + 3).is_none_or(|next| next.1 != spans[k + 2].2 || !is_ipv4(&next.0))
    });
    let k = candidates.next()?;
    candidates.next().is_none().then_some([k, k + 1, k + 2])
}

pub(crate) fn secondary_network(doc: &[u8], dual: bool) -> Option<(String, String, String)> {
    let spans = mfc_spans(doc);
    let [ip, gw, mask] = network_indices(doc, &spans, dual)?;
    (spans[ip].0 != "0.0.0.0").then(|| (spans[ip].0.clone(), spans[gw].0.clone(), spans[mask].0.clone()))
}

pub(super) fn same_subnet(a: &str, b: &str, mask: &str) -> bool {
    let n = |s: &str| s.parse::<std::net::Ipv4Addr>().map(u32::from).ok();
    matches!((n(a), n(b), n(mask)), (Some(a), Some(b), Some(m)) if a & m == b & m)
}

/// Current ETH2 configuration (second network in `Document`, on `dual_ethernet` models).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Eth2Config {
    pub ip_address: String,
    pub default_gateway: String,
    pub subnet_mask: String,
}

/// Changes to the second Ethernet interface (ETH2) on dual-Ethernet models (HMIG2U, HMIG3U, HMIG3X).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Eth2Changes {
    #[serde(default)]
    pub ip_address: Option<String>,
    #[serde(default)]
    pub subnet_mask: Option<String>,
    #[serde(default)]
    pub default_gateway: Option<String>,
}

/// Changes to target properties (`PrimaryTarget\Document` and renaming in `NameServer`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetPropsChanges {
    /// Target description (string index 1 of `PrimaryTarget\Document`).
    #[serde(default)]
    pub description: Option<String>,
    /// Download path (string index 6, e.g. `E:\` or `G:\`).
    #[serde(default)]
    pub download_path: Option<String>,
    /// Serial download port (string index 7, e.g. `COM1`).
    #[serde(default)]
    pub serial_port: Option<String>,
    /// Serial download baud rate (`u32` following string 7; `300..=1_000_000`).
    #[serde(default)]
    pub baud_rate: Option<u32>,
    /// New target name (rewrites its entry in node 0 of `/Services/NameServer`).
    #[serde(default)]
    pub new_name: Option<String>,
    /// Enable/disable Custom Welcome Screen (`PrimaryTarget/Document`).
    #[serde(default)]
    pub welcome_screen_enabled: Option<bool>,
    /// Custom Welcome Screen file name (e.g. `"Splash.jpg"` or `""`).
    #[serde(default)]
    pub welcome_screen_file: Option<String>,
    /// Enable/disable Target Time Management (`PrimaryTarget/Document`).
    #[serde(default)]
    pub time_management_enabled: Option<bool>,
    /// Time Management mode (`"PLCDialogTable"`, `"ManualConfiguration"`, or `"SNTP"`).
    #[serde(default)]
    pub time_management_type: Option<String>,
    /// Enable/disable Auto Start Time delay.
    #[serde(default)]
    pub auto_start_time_enabled: Option<bool>,
    /// Auto Start Time delay in seconds (`0..=3600`).
    #[serde(default)]
    pub auto_start_time_seconds: Option<i16>,
    /// SNTP server address (requires Document version >= `0x4F`).
    #[serde(default)]
    pub sntp_server: Option<String>,
}

impl TargetPropsChanges {
    pub fn has_startup_edits(&self) -> bool {
        self.welcome_screen_enabled.is_some()
            || self.welcome_screen_file.is_some()
            || self.time_management_enabled.is_some()
            || self.time_management_type.is_some()
            || self.auto_start_time_enabled.is_some()
            || self.auto_start_time_seconds.is_some()
            || self.sntp_server.is_some()
    }
}

/// Changes to a driver's `DriverConfig` (`Key=Value\r\n` UTF-16): `Some(v)` sets/adds, `None` removes the key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverConfigChanges {
    pub driver: String,
    pub settings: BTreeMap<String, Option<String>>,
}

/// Extended changes to an equipment's `ProtocolConfig` (extended Modbus TCP, IEC mode, and serial devices).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtendedEquipmentChanges {
    pub name: String,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub ip_address: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub unit_id: Option<u8>,
    /// Modbus TCP transport: `"T"` / `"TCP"` or `"U"` / `"UDP"` (field 0 of `[4]T:0:...`).
    #[serde(default)]
    pub transport: Option<String>,
    /// Modbus TCP secondary IP (fields 5 and 6 of `[4]T:0:<ip>:<port>:<unit>:<en>:<sec_ip>:...`); `"0.0.0.0"` disables it.
    #[serde(default)]
    pub secondary_ip: Option<String>,
    /// Maximum Modbus TCP frame length (field 7, e.g. 120).
    #[serde(default)]
    pub frame_length: Option<u16>,
    /// IEC syntax flag in the Modbus TCP address string (field 8: `1`/`0`).
    #[serde(default)]
    pub uses_iec_syntax: Option<bool>,
    /// Modbus TCP word order (field 9, e.g. 4 or 6).
    #[serde(default)]
    pub word_order: Option<u8>,
    /// Modbus TCP byte order (field 10, e.g. 3).
    #[serde(default)]
    pub byte_order: Option<u8>,
    /// IEC addressing mode in the binary tail of `ProtocolConfig` (`u32` = `mode + 3`, inventory §12.8).
    #[serde(default)]
    pub iec_address_mode: Option<i32>,
    /// Slave address for serial equipment (`[N]S:<slave>:...`, e.g. Modbus RTU).
    #[serde(default)]
    pub slave_address: Option<u8>,
    /// Scan rate in milliseconds for the equipment's single/default scan group (`50`, `250`, `1000`, or whole seconds `2000..=3_600_000`).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
    /// New equipment name (updates `ProtocolList`, `/Services/NameServer`, and `/Services/TagDatabase` block `4010`).
    #[serde(default)]
    pub new_name: Option<String>,
}

/// Extended target configuration edit request (for Wave 2).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ExtendedTargetChanges {
    #[serde(default)]
    pub download: Option<DownloadChanges>,
    #[serde(default)]
    pub eth2: Option<Eth2Changes>,
    #[serde(default)]
    pub props: Option<TargetPropsChanges>,
    #[serde(default)]
    pub drivers: Vec<DriverConfigChanges>,
    #[serde(default)]
    pub equipment: Vec<ExtendedEquipmentChanges>,
}

fn is_valid_nonzero_mask(s: &str) -> bool {
    let Ok(ip) = s.parse::<std::net::Ipv4Addr>() else { return false };
    let bits = u32::from(ip);
    bits != 0 && bits.leading_ones() + bits.trailing_zeros() == 32
}

/// Earlier editors wrote the secondary IP one slot before IPAddress1.
/// Expose this value as evidence only, never as the intended address.
pub(crate) fn preceding_eth2_address(doc: &[u8]) -> Option<String> {
    let spans = mfc_spans(doc);
    super::parse_target_doc_layout(doc)?.eth2_dhcp_enabled_at?;
    let [ip, _, _] = network_indices(doc, &spans, true)?;
    let address = &spans[ip.checked_sub(1)?].0;
    is_ipv4(address).then(|| address.clone())
}

/// Reads the ETH2 configuration (IP, default gateway, subnet mask) from a target's `Document`.
pub fn read_eth2(c: &mut Cfb, storage: &str) -> Option<Eth2Config> {
    let doc = stream(c, &format!("/Targets/{storage}/PrimaryTarget/Document"))?;
    let spans = mfc_spans(&doc);
    if !is_labelled(spans.iter().map(|(s, ..)| s)) {
        return None;
    }
    let [k, gw, mask] = network_indices(&doc, &spans, true)?;
    Some(Eth2Config { ip_address: spans[k].0.clone(), default_gateway: spans[gw].0.clone(), subnet_mask: spans[mask].0.clone() })
}

/// Reads extended target settings from `/Targets/<storage>/PrimaryTarget/Document`.
pub fn read_target_extended_settings_from_cfb(
    c: &mut Cfb,
    storage: &str,
) -> Option<super::target_doc::TargetExtendedSettings> {
    let doc = stream(c, &format!("/Targets/{storage}/PrimaryTarget/Document"))?;
    super::target_doc::read_target_extended_settings(&doc)
}

/// Applies extended target settings edits to `/Targets/<storage>/PrimaryTarget/Document`,
/// verifying exact structural EOF round-trip integrity before writing back to `c`.
pub fn edit_target_extended_settings_in_cfb(
    c: &mut Cfb,
    storage: &str,
    edits: &super::target_doc::TargetExtendedSettingsEdits,
) -> VijeoResult<Vec<ConfigChange>> {
    let path = format!("/Targets/{storage}/PrimaryTarget/Document");
    let doc = stream(c, &path)
        .ok_or_else(|| VijeoError::Internal(format!("target storage '{storage}' has no {path}")))?;
    let (edited, descs) = super::target_doc::edit_target_extended_settings(&doc, edits)
        .map_err(|e| VijeoError::invalid("extended_settings", e))?;
    if edited != doc {
        write_stream(c, &path, &edited)?;
    }
    let changes = descs
        .into_iter()
        .map(|desc| {
            let (field, rest) = desc.split_once(": ").unwrap_or(("extended_settings", desc.as_str()));
            let (before, after) = rest
                .split_once(" → ")
                .map(|(b, a)| (Some(b.to_owned()), a.to_owned()))
                .unwrap_or((None, rest.to_owned()));
            ConfigChange { item: "target".into(), field: field.to_owned(), before, after }
        })
        .collect();
    Ok(changes)
}

/// Edits `Key=Value\r\n` entries in a `DriverConfig` stream while preserving the version, existing
/// key order, and binary tail (`with_protocol_text`). `Some(v)` sets or adds; `None` removes the key.
pub fn edit_driver_config(raw: &[u8], updates: &BTreeMap<String, Option<String>>) -> Result<(Vec<u8>, Vec<ConfigChange>), String> {
    if updates.is_empty() {
        return Err("no keys specified for DriverConfig".into());
    }
    let text = versioned_text(raw).ok_or_else(|| "unrecognized DriverConfig format".to_owned())?;
    for (k, v) in updates {
        let kt = k.trim();
        if kt.is_empty() || kt.contains(['=', '\r', '\n']) {
            return Err(format!("invalid DriverConfig key: '{k}'"));
        }
        if let Some(val) = v {
            if val.contains(['\r', '\n']) {
                return Err(format!("DriverConfig value for '{kt}' cannot contain line breaks"));
            }
        }
    }
    let mut lines: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let kt = k.trim();
            if !kt.is_empty() {
                lines.push((kt.to_owned(), v.trim().to_owned()));
            }
        }
    }
    let mut changes = Vec::new();
    for (k, val) in updates {
        let kt = k.trim();
        let pos = lines.iter().position(|(ek, _)| ek.eq_ignore_ascii_case(kt));
        match (pos, val) {
            (Some(i), Some(new_v)) => {
                let new_v = new_v.trim().to_owned();
                if lines[i].1 != new_v {
                    let key = lines[i].0.clone();
                    let before = lines[i].1.clone();
                    lines[i].1 = new_v.clone();
                    changes.push(ConfigChange { item: "driver".into(), field: key, before: Some(before), after: new_v });
                }
            }
            (None, Some(new_v)) => {
                let new_v = new_v.trim().to_owned();
                lines.push((kt.to_owned(), new_v.clone()));
                changes.push(ConfigChange { item: "driver".into(), field: kt.to_owned(), before: None, after: new_v });
            }
            (Some(i), None) => {
                let (key, before) = lines.remove(i);
                changes.push(ConfigChange { item: "driver".into(), field: key, before: Some(before), after: String::new() });
            }
            (None, None) => {}
        }
    }
    if changes.is_empty() {
        return Ok((raw.to_vec(), changes));
    }
    let mut rebuilt = String::new();
    for (k, v) in &lines {
        rebuilt.push_str(k);
        rebuilt.push('=');
        rebuilt.push_str(v);
        rebuilt.push_str("\r\n");
    }
    let bytes = with_protocol_text(raw, &rebuilt).ok_or_else(|| "failed to rewrite DriverConfig".to_owned())?;
    Ok((bytes, changes))
}

fn is_serial_protocol(address: &str, protocol: Option<&str>) -> bool {
    let body = address.split_once(']').map(|(_, r)| r).unwrap_or(address);
    if body.starts_with("S:") {
        return true;
    }
    protocol.is_some_and(|p| {
        let l = p.to_ascii_lowercase();
        l.contains("sio") || l.contains("rtu") || l.contains("serial")
    })
}

/// Edits extended fields in the `ProtocolConfig` string (full Modbus TCP and serial slave address).
fn edit_equipment_address_extended(address: &str, protocol: Option<&str>, e: &ExtendedEquipmentChanges) -> Result<String, String> {
    let (prefix, body) = match address.split_once(']') {
        Some((p, rest)) => (&address[..p.len() + 1], rest),
        None => ("", address),
    };
    let mut fields: Vec<String> = body.split(':').map(str::to_owned).collect();
    let modbus_tcp = is_modbus_tcp(protocol);
    let serial = is_serial_protocol(address, protocol);

    if let Some(slave) = e.slave_address {
        if !serial {
            return Err("slave_address only applies to serial equipment (S:<slave>:...)".into());
        }
        let at = if fields.first().is_some_and(|f| f.trim().eq_ignore_ascii_case("S")) { 1 } else { 0 };
        match fields.get_mut(at) {
            Some(f) if f.trim().parse::<u16>().is_ok() => *f = slave.to_string(),
            _ => return Err(format!("serial configuration has no numeric slave address: {address}")),
        }
    }

    let has_tcp_ext = e.port.is_some()
        || e.unit_id.is_some()
        || e.transport.is_some()
        || e.secondary_ip.is_some()
        || e.frame_length.is_some()
        || e.uses_iec_syntax.is_some()
        || e.word_order.is_some()
        || e.byte_order.is_some();

    if has_tcp_ext && !modbus_tcp {
        return Err("port, unit_id, transport, secondary_ip, frame_length, uses_iec_syntax, word_order, and byte_order only apply to Modbus TCP equipment".into());
    }

    if e.ip_address.is_some() || has_tcp_ext {
        let ip_at = fields.iter().position(|f| is_ipv4(f.trim())).ok_or("equipment configuration has no IPv4 address")?;
        let mut set = |at: usize, what: &str, value: String, ok: fn(&str) -> bool| match fields.get_mut(at) {
            Some(f) if ok(f.trim()) => {
                *f = value;
                Ok(())
            }
            _ => Err(format!("equipment configuration has no {what} at the expected position: {address}")),
        };
        if let Some(ip) = &e.ip_address {
            let ip = parse_ipv4("ip_address", ip, false).map_err(|err| err.to_string())?;
            set(ip_at, "IP", ip, |_| true)?;
        }
        if let Some(p) = e.port {
            if p == 0 {
                return Err("port cannot be 0".into());
            }
            set(ip_at + 1, "port", p.to_string(), |f| f.parse::<u16>().is_ok())?;
        }
        if let Some(u) = e.unit_id {
            set(ip_at + 2, "unit ID", u.to_string(), |f| f.parse::<u8>().is_ok())?;
        }
        if let Some(tr) = &e.transport {
            let code = match tr.trim().to_ascii_uppercase().as_str() {
                "T" | "TCP" => "T",
                "U" | "UDP" => "U",
                other => return Err(format!("transport '{other}': use TCP (T) or UDP (U)")),
            };
            if ip_at < 2 {
                return Err(format!("Modbus TCP configuration has no transport prefix: {address}"));
            }
            set(ip_at - 2, "transport", code.to_owned(), |f| matches!(f, "T" | "U"))?;
        }
        if let Some(sec_ip) = &e.secondary_ip {
            let sec_ip = parse_ipv4("secondary_ip", sec_ip, false).map_err(|err| err.to_string())?;
            let enabled = if sec_ip == "0.0.0.0" { "0" } else { "1" };
            set(ip_at + 3, "EnableSecondaryIPAddress", enabled.to_owned(), |f| matches!(f, "0" | "1"))?;
            set(ip_at + 4, "SecondaryIPAddress", sec_ip, is_ipv4)?;
        }
        if let Some(fl) = e.frame_length {
            if fl == 0 {
                return Err("frame_length cannot be 0".into());
            }
            set(ip_at + 5, "FrameLength", fl.to_string(), |f| f.parse::<u16>().is_ok())?;
        }
        if let Some(iec) = e.uses_iec_syntax {
            set(ip_at + 6, "UsesIECSyntax", if iec { "1" } else { "0" }.to_owned(), |f| matches!(f, "0" | "1"))?;
        }
        if let Some(wo) = e.word_order {
            set(ip_at + 7, "WordOrder", wo.to_string(), |f| f.parse::<u8>().is_ok())?;
        }
        if let Some(bo) = e.byte_order {
            set(ip_at + 8, "ByteOrder", bo.to_string(), |f| f.parse::<u8>().is_ok())?;
        }
    }

    Ok(format!("{prefix}{}", fields.join(":")))
}

/// Reads the IEC mode from the tail of `ProtocolConfig` (`u32` immediately after the string = `mode + 3`, inventory §12.8).
pub fn read_protocol_iec_mode(raw: &[u8]) -> Option<i32> {
    let len = u32_at(raw, 4)? as usize;
    let stored = u32_at(raw, 8 + len)? as i32;
    Some(stored - 3)
}

/// Rewrites the IEC mode in the tail of `ProtocolConfig` (`u32` = `mode + 3`).
fn with_protocol_iec_mode(raw: &[u8], mode: i32) -> Option<Vec<u8>> {
    let len = u32_at(raw, 4)? as usize;
    let at = 8 + len;
    if at + 4 > raw.len() {
        return None;
    }
    let stored = (mode + 3) as u32;
    let mut out = raw.to_vec();
    out[at..at + 4].copy_from_slice(&stored.to_le_bytes());
    Some(out)
}

/// Renames a target in node 0 of `/Services/NameServer` (preserving its ID and the rest of the tree).
pub fn rename_target_in_nameserver(c: &mut Cfb, old_name: &str, new_name: &str) -> VijeoResult<ConfigChange> {
    let new_name = new_name.trim();
    crate::validate::name("new_name", new_name)?;
    let mut ns = stream(c, "/Services/NameServer").ok_or_else(|| VijeoError::Internal(".SwxCF has no /Services/NameServer".into()))?;
    if u16_at(&ns, 0) != Some(1) || u16_at(&ns, 2).is_none_or(|r| r == 0) || u16_at(&ns, 4) != Some(1) {
        return Err(VijeoError::Refused("unrecognized /Services/NameServer header".into()));
    }
    let count = u16_at(&ns, 12).ok_or_else(|| VijeoError::Refused("truncated NameServer".into()))? as usize;
    let mut i = 14;
    let mut entries: Vec<(u32, String, usize, usize)> = Vec::with_capacity(count);
    for _ in 0..count {
        let id = u32_at(&ns, i).ok_or_else(|| VijeoError::Refused("truncated NameServer".into()))?;
        let (name, end) = lp_at(&ns, i + 4).ok_or_else(|| VijeoError::Refused("unrecognized NameServer entry".into()))?;
        entries.push((id, name, i, end - i));
        i = end;
    }
    let Some(&(id, ref found, pos, size)) = entries.iter().find(|(_, n, _, _)| n.eq_ignore_ascii_case(old_name.trim())) else {
        let hint = format_suggestions(old_name, entries.iter().map(|(_, n, _, _)| n.as_str()));
        return Err(VijeoError::TargetNotFound(format!("{old_name}{hint}")));
    };
    if found == new_name {
        return Ok(ConfigChange { item: "target".into(), field: "name".into(), before: Some(found.clone()), after: new_name.to_owned() });
    }
    if entries.iter().any(|(oid, n, _, _)| *oid != id && n.eq_ignore_ascii_case(new_name)) {
        return Err(VijeoError::invalid("new_name", format!("target '{new_name}' already exists")));
    }
    let mut text: Vec<u8> = new_name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let mut enc = id.to_le_bytes().to_vec();
    enc.extend((text.len() as u32).to_le_bytes());
    enc.append(&mut text);
    let before = found.clone();
    ns.splice(pos..pos + size, enc);
    // Validate that NameServer remains intact before writing.
    if parse_name_server(&ns).is_none() {
        return Err(VijeoError::Internal("NameServer became unreadable after renaming target".into()));
    }
    write_stream(c, "/Services/NameServer", &ns)?;
    Ok(ConfigChange { item: "target".into(), field: "name".into(), before: Some(before), after: new_name.to_owned() })
}

/// Extended version of [`edit_target`]: in addition to download settings and Modbus TCP equipment,
/// supports ETH2 on dual-Ethernet models, `DriverConfig` (`Key=Value`), extended/serial `ProtocolConfig`
/// fields, and target properties/renaming (`PrimaryTarget\Document` and `/Services/NameServer`).
/// Everything is validated before writing.
pub fn edit_target_extended(c: &mut Cfb, t: &TargetConfig, changes: &ExtendedTargetChanges, dual_ethernet: bool) -> VijeoResult<TargetEdit> {
    let base = format!("/Targets/{}", t.storage);
    let mut out = Vec::new();
    let mut expected = t.clone();
    let mut writes: Vec<(String, Vec<u8>)> = Vec::new();

    let has_startup = changes.props.as_ref().is_some_and(TargetPropsChanges::has_startup_edits);
    let need_doc = changes.download.is_some()
        || changes.eth2.is_some()
        || has_startup
        || changes.props.as_ref().is_some_and(|p| p.description.is_some() || p.download_path.is_some() || p.serial_port.is_some() || p.baud_rate.is_some());

    if need_doc {
        let path = format!("{base}/PrimaryTarget/Document");
        let doc = stream(c, &path).ok_or_else(|| VijeoError::Internal(format!("target '{}' has no {path}", t.name)))?;
        let spans = mfc_spans(&doc);
        if !is_labelled(spans.iter().map(|(s, ..)| s)) {
            return Err(VijeoError::Refused(format!("unrecognized property format for target '{}'", t.name)));
        }
        // (string index, item, field, new value)
        let mut repl: Vec<(usize, &str, &str, String)> = Vec::new();
        let mut fin_dl = [spans[3].0.clone(), spans[4].0.clone(), spans[5].0.clone()];

        if let Some(d) = &changes.download {
            for (i, field, v, mask) in [(3, "ip_address", &d.ip_address, false), (4, "subnet_mask", &d.subnet_mask, true), (5, "default_gateway", &d.default_gateway, false)] {
                if let Some(v) = v {
                    let canon = parse_ipv4(&format!("download.{field}"), v, mask)?;
                    if field == "ip_address" && canon == "0.0.0.0" {
                        return Err(VijeoError::invalid(
                            "download.ip_address",
                            "0.0.0.0 is not a valid Ethernet download IP (causes Warning/Error 1125 in Vijeo-Designer)",
                        ));
                    }
                    fin_dl[i - 3] = canon.clone();
                    repl.push((i, "download", field, canon));
                }
            }
        }

        // ETH2 (dual_ethernet models) or network copy on single-Ethernet models.
        let mut fin_eth2: Option<(usize, [String; 3])> = None;
        if let Some(e2) = &changes.eth2 {
            if !dual_ethernet {
                return Err(VijeoError::invalid("eth2", format!("target '{}' is not a dual-Ethernet model (HMIG2U/HMIG3U/HMIG3X)", t.name)));
            }
            let [k, gateway, mask_idx] = network_indices(&doc, &spans, true).ok_or_else(|| VijeoError::Refused(format!("ETH2 triple not found in Document of '{}'", t.name)))?;
            let mut cur = [spans[k].0.clone(), spans[gateway].0.clone(), spans[mask_idx].0.clone()];
            if let Some(ip) = &e2.ip_address {
                let canon = parse_ipv4("eth2.ip_address", ip, false)?;
                cur[0] = canon.clone();
                repl.push((k, "eth2", "ip_address", canon));
            }
            if let Some(gw) = &e2.default_gateway {
                let canon = parse_ipv4("eth2.default_gateway", gw, false)?;
                cur[1] = canon.clone();
                repl.push((gateway, "eth2", "default_gateway", canon));
            }
            if let Some(mask) = &e2.subnet_mask {
                let canon = parse_ipv4("eth2.subnet_mask", mask, true)?;
                cur[2] = canon.clone();
                repl.push((mask_idx, "eth2", "subnet_mask", canon));
            }
            if cur[1] != "0.0.0.0" && cur[0] != "0.0.0.0" && !same_subnet(&cur[1], &cur[0], &cur[2]) {
                return Err(VijeoError::invalid("eth2.default_gateway", format!("{} is not in the ETH2 subnet {}/{}", cur[1], cur[0], cur[2])));
            }
            fin_eth2 = Some((k, cur));
        }

        if changes.download.is_some() {
            let net = network_indices(&doc, &spans, dual_ethernet).filter(|idx| spans[idx[0]].0 != "0.0.0.0");
            let copy = net.filter(|idx| !dual_ethernet && spans[idx[0]].0 == spans[3].0 && spans[3].0 != "0.0.0.0");
            if let Some([k, gateway, mask]) = copy {
                for (j, field, v) in [(k, "ip_address", &fin_dl[0]), (gateway, "default_gateway", &fin_dl[2]), (mask, "subnet_mask", &fin_dl[1])] {
                    if j < 8 { continue; }
                    repl.push((j, "ethernet", field, v.clone()));
                }
            }
            let (net_ip, net_mask) = match (&fin_eth2, net.filter(|_| copy.is_none())) {
                (Some((_, cur)), _) if cur[0] != "0.0.0.0" => (cur[0].as_str(), cur[2].as_str()),
                (_, Some([k, _, mask])) => (spans[k].0.as_str(), spans[mask].0.as_str()),
                _ => (fin_dl[0].as_str(), fin_dl[1].as_str()),
            };
            if fin_dl[2] != "0.0.0.0" && !same_subnet(&fin_dl[2], net_ip, net_mask) {
                let why = if copy.is_none() && (fin_eth2.is_some() || net.is_some()) {
                    format!("Vijeo validates the download default gateway against ETH2 ({net_ip}/{net_mask}) and fails with error 1126 outside it")
                } else {
                    format!("not in subnet {net_ip}/{net_mask}")
                };
                return Err(VijeoError::invalid("download.default_gateway", format!("{}: {why}", fin_dl[2])));
            }
        }

        let mut baud_change: Option<(u32, u32)> = None;
        if let Some(p) = &changes.props {
            if let Some(desc) = &p.description {
                repl.push((1, "target", "description", desc.clone()));
            }
            if let Some(dp) = &p.download_path {
                repl.push((6, "download", "path", dp.clone()));
            }
            if let Some(sp) = &p.serial_port {
                repl.push((7, "download", "serial_port", sp.clone()));
            }
            if let Some(baud) = p.baud_rate {
                if !(300..=1_000_000).contains(&baud) {
                    return Err(VijeoError::invalid("props.baud_rate", "baud_rate out of range (300..=1000000)"));
                }
                let old_baud = u32_at(&doc, spans[7].2).ok_or_else(|| VijeoError::Refused("baud_rate not found after serial port".into()))?;
                if old_baud != baud {
                    baud_change = Some((old_baud, baud));
                }
            }
        }

        repl.retain(|(i, _, _, v)| spans[*i].0 != *v);
        repl.sort_by_key(|r| r.0);
        // Avoid duplicate indices (e.g. download and eth2 never collide since download is 3..=5 and eth2 >= 8).
        let mut doc_new = doc.clone();
        // Apply baud_rate BEFORE modifying strings at or before index 7 (if string 7 or an earlier one changes
        // length, the u32 offset at spans[7].2 shifts; since we splice back-to-front, writing at first is safe).
        if let Some((old_b, new_b)) = baud_change {
            let at = spans[7].2;
            // Any replacement after index 7 has offset > at, so writing at first and splicing back-to-front preserves offsets.
            doc_new[at..at + 4].copy_from_slice(&new_b.to_le_bytes());
            out.push(ConfigChange { item: "download".into(), field: "baud_rate".into(), before: Some(old_b.to_string()), after: new_b.to_string() });
        }
        for (i, _, _, v) in repl.iter().rev() {
            doc_new.splice(spans[*i].1..spans[*i].2, mfc_encode(v));
        }
        for (i, item, field, v) in repl {
            out.push(ConfigChange { item: item.into(), field: field.into(), before: Some(spans[i].0.clone()).filter(|s| !s.is_empty()), after: v });
        }
        if has_startup {
            let p = changes.props.as_ref().unwrap();
            let tm_type = match &p.time_management_type {
                Some(raw) => Some(
                    super::target_doc::TargetStartupInfo::parse_time_management_type(raw)
                        .map_err(|e| VijeoError::invalid("props.time_management_type", e))?,
                ),
                None => None,
            };
            let startup_edits = super::target_doc::TargetStartupEdits {
                welcome_screen_enabled: p.welcome_screen_enabled,
                welcome_screen_file: p.welcome_screen_file.clone(),
                time_management_enabled: p.time_management_enabled,
                time_management_type: tm_type,
                auto_start_time_enabled: p.auto_start_time_enabled,
                auto_start_time_seconds: p.auto_start_time_seconds,
                sntp_server: p.sntp_server.clone(),
            };
            let before_info = super::target_doc::read_target_startup(&doc_new);
            let (edited_doc, startup_changes) = super::target_doc::edit_target_startup(&doc_new, &startup_edits)
                .map_err(|e| VijeoError::invalid("props", e))?;
            if !startup_changes.is_empty() {
                let after_info = super::target_doc::read_target_startup(&edited_doc);
                for desc in startup_changes {
                    let (field, rest) = desc.split_once(": ").unwrap_or(("startup", desc.as_str()));
                    let (before, after) = rest.split_once(" → ").map(|(b, a)| (Some(b.to_owned()), a.to_owned())).unwrap_or((None, rest.to_owned()));
                    let _ = (&before_info, &after_info);
                    out.push(ConfigChange { item: "startup".into(), field: field.to_owned(), before, after });
                }
                doc_new = edited_doc;
            }
        }
        if doc_new != doc {
            let props = target_props(&doc_new);
            expected.description = props.description;
            expected.download = props.download;
            expected.splash_file = props.splash_file;
            expected.startup = props.startup;
            expected.other_values = props.other_values;
            writes.push((path, doc_new));
        }
    }

    let io = io_path(c, &base);
    // DriverConfig changes.
    let mut seen_drivers = Vec::new();
    for (k, dc) in changes.drivers.iter().enumerate() {
        let name = dc.driver.trim();
        let di = t
            .drivers
            .iter()
            .position(|d| d.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| VijeoError::invalid(format!("drivers[{k}].driver"), format!("no driver '{name}' in '{}'", t.name)))?;
        if seen_drivers.contains(&di) {
            return Err(VijeoError::invalid(format!("drivers[{k}].driver"), format!("driver '{name}' is listed more than once")));
        }
        seen_drivers.push(di);
        let drv = &t.drivers[di];
        let path = format!("{io}/{}/DriverConfig", drv.storage);
        let raw = stream(c, &path).ok_or_else(|| VijeoError::Refused(format!("driver '{}' has no DriverConfig", drv.name)))?;
        let (bytes, mut dchanges) = edit_driver_config(&raw, &dc.settings).map_err(|e| VijeoError::invalid(format!("drivers[{k}]"), e))?;
        if !dchanges.is_empty() {
            for ch in &mut dchanges {
                ch.item = drv.name.clone();
            }
            out.extend(dchanges);
            writes.push((path, bytes.clone()));
            expected.drivers[di].settings = versioned_text(&bytes).map(|txt| settings(&txt)).unwrap_or_default();
        }
    }

    // Extended equipment ProtocolConfig, scan rate, and rename changes.
    let mut seen_eq = Vec::new();
    let mut eq_renames: Vec<(usize, usize, EquipmentRenameSpec)> = Vec::new();
    for (k, e) in changes.equipment.iter().enumerate() {
        let field = |f: &str| format!("equipment[{k}].{f}");
        let rename_to = e.new_name.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let any_str = e.ip_address.is_some()
            || e.port.is_some()
            || e.unit_id.is_some()
            || e.transport.is_some()
            || e.secondary_ip.is_some()
            || e.frame_length.is_some()
            || e.uses_iec_syntax.is_some()
            || e.word_order.is_some()
            || e.byte_order.is_some()
            || e.slave_address.is_some();
        if !any_str && e.iec_address_mode.is_none() && e.scan_rate_ms.is_none() && rename_to.is_none() {
            return Err(VijeoError::invalid(field("name"), "no changes specified"));
        }
        let eq_key = EquipmentChanges { name: e.name.clone(), driver: e.driver.clone(), ip_address: None, port: None, unit_id: None };
        let (di, ei) = find_equipment(t, &eq_key).map_err(|r| VijeoError::invalid(field("name"), r))?;
        if seen_eq.contains(&(di, ei)) {
            return Err(VijeoError::invalid(field("name"), format!("equipment '{}' is listed more than once", e.name)));
        }
        seen_eq.push((di, ei));
        let (drv, eq) = (&t.drivers[di], &t.drivers[di].equipment[ei]);

        if any_str || e.iec_address_mode.is_some() {
            let path = format!("{io}/{}/{}/ProtocolConfig", drv.storage, eq.storage);
            let raw = stream(c, &path).ok_or_else(|| VijeoError::Refused(format!("equipment '{}' has no ProtocolConfig", eq.name)))?;
            let mut bytes = raw.clone();
            let mut changed = false;

            if any_str {
                let address = versioned_text(&bytes).filter(|s| !s.is_empty()).ok_or_else(|| VijeoError::Refused(format!("equipment '{}' has no stored address", eq.name)))?;
                let new = edit_equipment_address_extended(&address, eq.protocol_id.as_deref(), e).map_err(|r| VijeoError::invalid(format!("equipment[{k}]"), r))?;
                if new != address {
                    bytes = with_protocol_text(&bytes, &new).ok_or_else(|| VijeoError::Refused(format!("unrecognized ProtocolConfig format for '{}'", eq.name)))?;
                    let x = &mut expected.drivers[di].equipment[ei];
                    (x.ip_address, x.port, x.unit_id) = equipment_address(&new, x.protocol_id.as_deref());
                    x.address = Some(new.clone());
                    out.push(ConfigChange { item: format!("{}/{}", drv.name, eq.name), field: "address".into(), before: Some(address), after: new });
                    changed = true;
                }
            }
            if let Some(mode) = e.iec_address_mode {
                let old_mode = read_protocol_iec_mode(&bytes).ok_or_else(|| VijeoError::Refused(format!("ProtocolConfig for '{}' has no IEC mode", eq.name)))?;
                if old_mode != mode {
                    bytes = with_protocol_iec_mode(&bytes, mode).ok_or_else(|| VijeoError::Refused(format!("failed to write IEC mode for '{}'", eq.name)))?;
                    out.push(ConfigChange { item: format!("{}/{}", drv.name, eq.name), field: "iec_address_mode".into(), before: Some(old_mode.to_string()), after: mode.to_string() });
                    changed = true;
                }
            }
            if changed {
                writes.push((path, bytes));
            }
        }

        if let Some(rate) = e.scan_rate_ms {
            if let Some(prep) =
                prepare_equipment_default_scan_rate(c, &io, &drv.storage, &eq.name, &eq.storage, rate)?
            {
                writes.push((prep.props_path, prep.bytes));
                let x = &mut expected.drivers[di].equipment[ei];
                x.scan_group_details = vec![prep.info];
                out.push(ConfigChange {
                    item: format!("{}/{}", drv.name, eq.name),
                    field: "scan_rate_ms".into(),
                    before: Some(prep.before_ms.to_string()),
                    after: rate.to_string(),
                });
            }
        }

        if let Some(nn) = rename_to {
            crate::validate::identifier(&field("new_name"), nn)?;
            if nn != eq.name {
                eq_renames.push((
                    di,
                    ei,
                    EquipmentRenameSpec {
                        field: field("new_name"),
                        driver: drv.name.clone(),
                        driver_storage: drv.storage.clone(),
                        storage: eq.storage.clone(),
                        old_name: eq.name.clone(),
                        new_name: nn.to_owned(),
                    },
                ));
            }
        }
    }

    let renamed_equipment = if !eq_renames.is_empty() {
        let specs: Vec<EquipmentRenameSpec> = eq_renames.iter().map(|(_, _, s)| EquipmentRenameSpec {
            field: s.field.clone(),
            driver: s.driver.clone(),
            driver_storage: s.driver_storage.clone(),
            storage: s.storage.clone(),
            old_name: s.old_name.clone(),
            new_name: s.new_name.clone(),
        }).collect();
        let (rename_writes, infos) = prepare_equipment_renames(c, &io, &specs)?;
        writes.extend(rename_writes);
        for ((di, ei, _), info) in eq_renames.iter().zip(&infos) {
            expected.drivers[*di].equipment[*ei].name = info.new_name.clone();
            out.push(ConfigChange {
                item: format!("{}/{}", info.driver, info.old_name),
                field: "name".into(),
                before: Some(info.old_name.clone()),
                after: info.new_name.clone(),
            });
        }
        infos
    } else {
        Vec::new()
    };

    // Rename target in NameServer (validate before writing anything).
    let rename = changes.props.as_ref().and_then(|p| p.new_name.as_deref()).map(str::trim).filter(|n| !n.is_empty());
    if let Some(new_name) = rename {
        crate::validate::name("props.new_name", new_name)?;
        if !t.name.eq_ignore_ascii_case(new_name) {
            if let Some(names) = target_names(c) {
                if names.iter().any(|n| n.eq_ignore_ascii_case(new_name)) {
                    return Err(VijeoError::invalid("props.new_name", format!("target '{new_name}' already exists")));
                }
            }
        }
    }

    if changes.download.as_ref().is_some_and(|d| d.ip_address.is_some()) {
        crate::actions::ip_guard::plan(c, t, &expected, &mut writes, &mut out)?;
    }
    for (path, bytes) in writes {
        write_stream(c, &path, &bytes)?;
    }
    if let Some(new_name) = rename {
        let ch = rename_target_in_nameserver(c, &t.name, new_name)?;
        if ch.before.as_deref() != Some(ch.after.as_str()) {
            expected.name = ch.after.clone();
            out.push(ch);
        }
    }

    Ok(TargetEdit { changes: out, expected, renamed_equipment })
}

/// Result of [`edit_target`].
pub struct TargetEdit {
    pub changes: Vec<ConfigChange>,
    /// The target as it should be read back from the file once written.
    pub expected: TargetConfig,
    /// Equipment items renamed by this edit (for syncing `TagDatabase` block `4010` and script warnings).
    pub renamed_equipment: Vec<RenamedEquipmentInfo>,
}

/// Applies `changes` to target `t` in `c` (in memory): download IP settings in strings 4 through 6
/// of `PrimaryTarget\Document` (and in the target network copy when applicable: `network_indices`)
/// and each equipment's address in its `ProtocolConfig`. Validates everything before writing: if
/// anything fails, `c` is left unchanged. Values that already match do not count as changes.
///
/// `dual_ethernet`: the model has ETH2 (catalog `DualEthernetSupported`). In that case the target
/// network is ETH2 and is never treated as a copy of the download settings, even if it has the same
/// IP (e.g. the PROYC project, an HMIG3U).
pub fn edit_target(c: &mut Cfb, t: &TargetConfig, changes: &TargetConfigChanges, dual_ethernet: bool) -> VijeoResult<TargetEdit> {
    let base = format!("/Targets/{}", t.storage);
    let mut out = Vec::new();
    let mut expected = t.clone();
    let mut writes: Vec<(String, Vec<u8>)> = Vec::new();

    if let Some(d) = &changes.download {
        let wanted = [(3, "ip_address", &d.ip_address, false), (4, "subnet_mask", &d.subnet_mask, true), (5, "default_gateway", &d.default_gateway, false)];
        let mut values = Vec::new();
        for (i, field, v, mask) in wanted {
            if let Some(v) = v {
                values.push((i, field, parse_ipv4(&format!("download.{field}"), v, mask)?));
            }
        }
        if !values.is_empty() {
            let path = format!("{base}/PrimaryTarget/Document");
            let doc = stream(c, &path).ok_or_else(|| VijeoError::Internal(format!("target '{}' has no {path}", t.name)))?;
            let spans = mfc_spans(&doc);
            if !is_labelled(spans.iter().map(|(s, ..)| s)) {
                return Err(VijeoError::Refused(format!("unrecognized property format for target '{}': download IP not changed", t.name)));
            }
            // (string index, item, field, value)
            let mut repl: Vec<(usize, &str, &str, String)> = Vec::new();
            let mut fin = [spans[3].0.clone(), spans[4].0.clone(), spans[5].0.clone()];
            for (i, field, v) in values {
                fin[i - 3] = v.clone();
                repl.push((i, "download", field, v));
            }
            // Target network (IP, gateway, mask): if it mirrors the download settings, update it alongside;
            // otherwise (ETH2 on dual-Ethernet models), leave it alone and validate the gateway against it.
            let net = network_indices(&doc, &spans, dual_ethernet).filter(|idx| spans[idx[0]].0 != "0.0.0.0");
            let copy = net.filter(|idx| !dual_ethernet && spans[idx[0]].0 == spans[3].0 && spans[3].0 != "0.0.0.0");
            if let Some([k, gateway, mask]) = copy {
                for (j, field, v) in [(k, "ip_address", &fin[0]), (gateway, "default_gateway", &fin[2]), (mask, "subnet_mask", &fin[1])] {
                    if j < 8 { continue; }
                    repl.push((j, "ethernet", field, v.clone()));
                }
            }
            let (net_ip, net_mask) = match net.filter(|_| copy.is_none()) {
                Some([k, _, mask]) => (spans[k].0.as_str(), spans[mask].0.as_str()),
                None => (fin[0].as_str(), fin[1].as_str()),
            };
            if fin[2] != "0.0.0.0" && !same_subnet(&fin[2], net_ip, net_mask) {
                let why = if copy.is_none() && net.is_some() {
                    format!(
                        "Vijeo validates the download default gateway against the target's other network ({net_ip}/{net_mask}, ETH2 on dual-Ethernet models, which this tool does not modify), and outside it compilation fails with error 1126 'Subnet Mask/Default Gateway is invalid'"
                    )
                } else {
                    format!("not in subnet {net_ip}/{net_mask}")
                };
                return Err(VijeoError::invalid("download.default_gateway", format!("{}: {why}; use 0.0.0.0 (no gateway) or an address in that subnet", fin[2])));
            }
            repl.retain(|(i, _, _, v)| spans[*i].0 != *v);
            repl.sort_by_key(|r| r.0);
            let mut doc_new = doc.clone();
            // Splice back-to-front so earlier string offsets remain valid.
            for (i, _, _, v) in repl.iter().rev() {
                doc_new.splice(spans[*i].1..spans[*i].2, mfc_encode(v));
            }
            for (i, item, field, v) in repl {
                out.push(ConfigChange { item: item.into(), field: field.into(), before: Some(spans[i].0.clone()).filter(|s| !s.is_empty()), after: v });
            }
            if doc_new != doc {
                let props = target_props(&doc_new);
                (expected.download, expected.other_values) = (props.download, props.other_values);
                writes.push((path, doc_new));
            }
        }
    }

    let io = io_path(c, &base);
    let mut seen = Vec::new();
    for (k, e) in changes.equipment.iter().enumerate() {
        let field = |f: &str| format!("equipment[{k}].{f}");
        if e.ip_address.is_none() && e.port.is_none() && e.unit_id.is_none() {
            return Err(VijeoError::invalid(field("name"), "no changes specified (ip_address, port, or unit_id)"));
        }
        if e.port == Some(0) {
            return Err(VijeoError::invalid(field("port"), "port cannot be 0"));
        }
        let (di, ei) = find_equipment(t, e).map_err(|r| VijeoError::invalid(field("name"), r))?;
        if seen.contains(&(di, ei)) {
            return Err(VijeoError::invalid(field("name"), format!("equipment '{}' is listed more than once", e.name)));
        }
        seen.push((di, ei));
        let ip = e.ip_address.as_deref().map(|v| parse_ipv4(&field("ip_address"), v, false)).transpose()?;
        let (drv, eq) = (&t.drivers[di], &t.drivers[di].equipment[ei]);
        let path = format!("{io}/{}/{}/ProtocolConfig", drv.storage, eq.storage);
        let raw = stream(c, &path).ok_or_else(|| VijeoError::Refused(format!("equipment '{}' has no ProtocolConfig", eq.name)))?;
        let address = versioned_text(&raw).filter(|s| !s.is_empty()).ok_or_else(|| VijeoError::Refused(format!("equipment '{}' has no stored address", eq.name)))?;
        let new = edit_equipment_address(&address, is_modbus_tcp(eq.protocol_id.as_deref()), ip.as_deref(), e.port, e.unit_id)
            .map_err(|r| VijeoError::invalid(format!("equipment[{k}]"), r))?;
        if new == address {
            continue;
        }
        let bytes = with_protocol_text(&raw, &new).ok_or_else(|| VijeoError::Refused(format!("unrecognized ProtocolConfig format for '{}'", eq.name)))?;
        writes.push((path, bytes));
        let x = &mut expected.drivers[di].equipment[ei];
        (x.ip_address, x.port, x.unit_id) = equipment_address(&new, x.protocol_id.as_deref());
        x.address = Some(new.clone());
        out.push(ConfigChange { item: format!("{}/{}", drv.name, eq.name), field: "address".into(), before: Some(address), after: new });
    }

    if changes.download.as_ref().is_some_and(|d| d.ip_address.is_some()) {
        crate::actions::ip_guard::plan(c, t, &expected, &mut writes, &mut out)?;
    }
    for (path, bytes) in writes {
        use std::io::Write;
        let mut s = c.create_stream(&path).map_err(|e| VijeoError::Internal(format!("failed to write {path}: {e}")))?;
        s.write_all(&bytes).map_err(|e| VijeoError::Internal(format!("failed to write {path}: {e}")))?;
    }
    Ok(TargetEdit { changes: out, expected, renamed_equipment: Vec::new() })
}

/// Finds `(driver_index, equipment_index)` in the target matching `e` by name (and driver, if specified).
fn find_equipment(t: &TargetConfig, e: &EquipmentChanges) -> Result<(usize, usize), String> {
    let name = e.name.trim();
    let found: Vec<(usize, usize)> = t
        .drivers
        .iter()
        .enumerate()
        .filter(|(_, d)| e.driver.as_deref().is_none_or(|n| d.name.eq_ignore_ascii_case(n.trim())))
        .flat_map(|(di, d)| d.equipment.iter().enumerate().filter(|(_, q)| q.name.eq_ignore_ascii_case(name)).map(move |(ei, _)| (di, ei)))
        .collect();
    match found.as_slice() {
        [one] => Ok(*one),
        [] => {
            let all: Vec<String> = t.drivers.iter().flat_map(|d| d.equipment.iter().map(move |q| format!("{}/{}", d.name, q.name))).collect();
            let hint = format_suggestions(name, t.drivers.iter().flat_map(|d| d.equipment.iter().map(|q| q.name.as_str())));
            Err(format!("no equipment '{name}' in target '{}' (available: {}){hint}", t.name, if all.is_empty() { "none".into() } else { all.join(", ") }))
        }
        many => {
            let drivers: Vec<&str> = many.iter().map(|(di, _)| t.drivers[*di].name.as_str()).collect();
            Err(format!("{} equipment items named '{name}' found (drivers: {}): specify driver", many.len(), drivers.join(", ")))
        }
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;
    use std::path::Path;

    fn corpus_vdz(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus")
            .join(name)
    }

    #[test]
    fn edit_target_extended_rejects_zero_ethernet_download_ip() {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let targets = crate::swx::read_targets(&mut cfb, None);
        let t = &targets[0];
        let changes = ExtendedTargetChanges {
            download: Some(DownloadChanges {
                ip_address: Some("0.0.0.0".into()),
                subnet_mask: None,
                default_gateway: None,
            }),
            ..Default::default()
        };
        let Err(err) = edit_target_extended(&mut cfb, t, &changes, false) else {
            panic!("expected 0.0.0.0 download IP to be rejected");
        };
        assert!(err.to_string().contains("1125"), "expected 1125 hint, got: {err}");
    }

    #[test]
    fn protocol_config_profile_masks_endpoint_and_detects_modbus_diffs() {
        let make = |addr: &str, iec_mode: i32| {
            let mut b = 8u32.to_le_bytes().to_vec();
            let body: Vec<u8> = addr.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            b.extend((body.len() as u32).to_le_bytes());
            b.extend(body);
            b.extend(((iec_mode + 3) as u32).to_le_bytes());
            b.extend([2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            b
        };
        let a = protocol_config_profile(&make("[4]T:0:10.0.1.10:502:1:0:0.0.0.0:120:1:6:3:0:0:0", 0)).unwrap();
        let b = protocol_config_profile(&make("[4]T:0:10.0.1.20:5020:255:0:0.0.0.0:120:1:6:3:0:0:0", 0)).unwrap();
        let c = protocol_config_profile(&make("[4]T:0:10.0.3.10:502:1:0:0.0.0.0:120:1:4:3:1:0:0", 0)).unwrap();
        let d = protocol_config_profile(&make("[4]T:0:10.0.1.10:502:1:0:0.0.0.0:120:1:6:3:0:0:0", 1)).unwrap();

        assert_eq!(a, b, "endpoint-only diffs (IP/port/unit) must share the same protocol profile");
        assert_ne!(a, c, "word_order / extra Modbus flags must produce distinct profiles");
        assert_ne!(a, d, "binary iec_address_mode tail must produce distinct profiles");
        assert_eq!(c.describe(), "[4]T:0:<ip>:<port>:<unit>:0:0.0.0.0:120:1:4:3:1:0:0 (iec_mode=0)");
    }

    #[test]
    fn eth2_edits_only_the_three_native_fields_before_dhcp2() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz");
        let mut c = crate::swx::open_vdz(&p).unwrap();
        let t = crate::swx::read_targets(&mut c, None).remove(0);
        let path = format!("/Targets/{}/PrimaryTarget/Document", t.storage);
        let mut doc = stream(&mut c, &path).unwrap();
        let end = crate::swx::parse_target_doc_layout(&doc).unwrap().eth2_dhcp_enabled_at.unwrap();
        let spans = mfc_spans(&doc);
        let last = spans.iter().position(|s| s.2 == end).unwrap();
        let start = spans[last - 3].1;
        let fields = |values: [&str; 4]| values.into_iter().flat_map(mfc_encode).collect::<Vec<_>>();
        let old = fields(["192.0.2.112", "192.0.2.113", "255.255.255.0", "192.0.2.1"]);
        doc.splice(start..end, old.clone());
        write_stream(&mut c, &path, &doc).unwrap();
        let prev = read_eth2(&mut c, &t.storage).unwrap();
        assert_eq!(prev.ip_address, "192.0.2.113");
        assert_eq!(prev.default_gateway, "192.0.2.1");
        let changes = ExtendedTargetChanges {
            eth2: Some(Eth2Changes {
                ip_address: Some("10.2.3.4".into()),
                subnet_mask: Some("255.255.0.0".into()),
                default_gateway: Some("10.2.0.1".into()),
            }),
            ..Default::default()
        };
        edit_target_extended(&mut c, &t, &changes, true).unwrap();
        doc.splice(start..start + old.len(), fields(["192.0.2.112", "10.2.3.4", "255.255.0.0", "10.2.0.1"]));
        assert_eq!(stream(&mut c, &path).unwrap(), doc);
        assert_eq!(secondary_network(&doc, true).unwrap().0, "10.2.3.4");
    }

    #[test]
    fn cfb_extended_settings_roundtrip_preserves_exact_eof() {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let before = read_target_extended_settings_from_cfb(&mut cfb, "Target 1").unwrap();
        assert_eq!(before.version, 0x53);

        let edits = super::super::target_doc::TargetExtendedSettingsEdits {
            buzzer_enabled: Some(false),
            startup_delay_seconds: Some(7),
            allow_ftp_at_runtime: Some(true),
            target_host_name: Some("HMI-SAMPLE-01".into()),
            web_server_enabled: Some(true),
            web_server_port: Some(8080),
            webgate_enabled: Some(true),
            webgate_initial_panel_id: Some(10),
            webgate_inactivity_timeout_min: Some(30),
            data_sharing_enabled: Some(true),
            data_sharing_port: Some(6010),
            remote_display_enabled: Some(true),
            remote_view_only: Some(true),
            target_discovery_enabled: Some(true),
            ..Default::default()
        };
        let changes = edit_target_extended_settings_in_cfb(&mut cfb, "Target 1", &edits).unwrap();
        assert!(!changes.is_empty());

        let after = read_target_extended_settings_from_cfb(&mut cfb, "Target 1").unwrap();
        assert!(!after.buzzer_enabled);
        assert_eq!(after.startup_delay_seconds, 7);
        assert_eq!(after.allow_ftp_at_runtime, Some(true));
        assert_eq!(after.target_host_name.as_deref(), Some("HMI-SAMPLE-01"));
        assert!(after.web_server_enabled);
        assert_eq!(after.web_server_port, 8080);
        assert!(after.webgate_enabled);
        assert_eq!(after.webgate_initial_panel_id, 10);
        assert_eq!(after.webgate_inactivity_timeout_min, Some(30));
        assert!(after.data_sharing_enabled);
        assert_eq!(after.data_sharing_port, 6010);
        assert_eq!(after.remote_display_enabled, Some(true));
        assert_eq!(after.remote_view_only, Some(true));
        assert_eq!(after.target_discovery_enabled, Some(true));

        let doc = stream(&mut cfb, "/Targets/Target 1/PrimaryTarget/Document").unwrap();
        let layout = super::super::target_doc::parse_target_doc_layout(&doc).unwrap();
        assert_eq!(layout.parsed_end, doc.len());
    }
}
