//! Offline I/O Manager CRUD (Drivers, Equipment, and Scan Groups).

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use vijeo_core::{
    format_scan_rate, format_suggestions, resolve_scan_rate_ms, validate_scan_rate_ms, ConfigChange, IoEquipmentConfig,
    ScanGroupInfo, ScanRateMode, VijeoError, VijeoResult,
};

use super::network::{
    edit_driver_config, edit_equipment_address, equipment_address, is_ipv4, parse_ipv4, protocol_config_profile,
    versioned_text, with_protocol_text, ProtocolProfile,
};
use super::{io_path, lp_at, numbered, parse_name_server, stream, target_storages, u16_at, u32_at, utf16, write_stream, Cfb};

// ---------- Offline I/O Manager CRUD (Drivers / Equipment / Scan Groups) ----------

/// Driver family verified byte-for-byte against the real corpus for offline equipment creation.
const VERIFIED_MODBUS_TCP_DRIVER_ID: &str = "Schneider_Modbus_PDL_TCP";
const VERIFIED_MODBUS_TCP_PROTOCOL_ID: &str = "Schneider_Modbus_PCL_TCP";

pub(super) fn lp_encode(s: &str) -> Vec<u8> {
    let body: Vec<u8> = s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let mut out = (body.len() as u32).to_le_bytes().to_vec();
    out.extend(body);
    out
}

/// Reads a BSTR stream value (`u32 byte_len` followed by UTF-16LE + NUL when `byte_len >= 2`,
/// or empty string when `byte_len == 0` matching `TISIOManagers.dll` `FUN_637d35e8`).
fn bstr_lp_at(b: &[u8], i: usize) -> Option<(String, usize)> {
    let len = u32_at(b, i)? as usize;
    if len == 0 {
        return Some((String::new(), i + 4));
    }
    let end = i.checked_add(4)?.checked_add(len)?;
    let body = b.get(i + 4..end)?;
    if len < 2 || !len.is_multiple_of(2) || body[len - 2..] != [0, 0] {
        return None;
    }
    Some((utf16(&body[..len - 2])?, end))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DriverListEntry {
    name: String,
    manufacturer: String,
    driver_id: String,
    pub(super) storage: String,
    flags: u32,
}

/// Stream `<io>/DriverList`: 26-byte header (`u32 ver=6, u32 unk=0, u32 n, u32 ns_drv, u32 ns_eq, u32 ns_sg, u16 next_drv`)
/// followed by `n` records of 4 `lp_str` strings + `u32 flags`. Verified byte-for-byte across the corpus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DriverListStream {
    pub(super) version: u32,
    reserved: u32,
    ns_driver_group: u32,
    pub(super) ns_equipment_group: u32,
    pub(super) ns_scan_group_group: u32,
    next_driver_num: u16,
    pub(super) entries: Vec<DriverListEntry>,
}

impl DriverListStream {
    pub(super) fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < 26 {
            return None;
        }
        let version = u32_at(b, 0)?;
        if version != 6 {
            return None;
        }
        let reserved = u32_at(b, 4)?;
        let count = u32_at(b, 8)? as usize;
        let ns_driver_group = u32_at(b, 12)?;
        let ns_equipment_group = u32_at(b, 16)?;
        let ns_scan_group_group = u32_at(b, 20)?;
        let next_driver_num = u16_at(b, 24)?;
        let mut pos = 26;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let (name, p1) = lp_at(b, pos)?;
            let (manufacturer, p2) = lp_at(b, p1)?;
            let (driver_id, p3) = lp_at(b, p2)?;
            let (storage, p4) = lp_at(b, p3)?;
            let flags = u32_at(b, p4)?;
            pos = p4 + 4;
            entries.push(DriverListEntry { name, manufacturer, driver_id, storage, flags });
        }
        if pos != b.len() {
            return None;
        }
        Some(Self { version, reserved, ns_driver_group, ns_equipment_group, ns_scan_group_group, next_driver_num, entries })
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(self.version.to_le_bytes());
        out.extend(self.reserved.to_le_bytes());
        out.extend((self.entries.len() as u32).to_le_bytes());
        out.extend(self.ns_driver_group.to_le_bytes());
        out.extend(self.ns_equipment_group.to_le_bytes());
        out.extend(self.ns_scan_group_group.to_le_bytes());
        out.extend(self.next_driver_num.to_le_bytes());
        for e in &self.entries {
            out.extend(lp_encode(&e.name));
            out.extend(lp_encode(&e.manufacturer));
            out.extend(lp_encode(&e.driver_id));
            out.extend(lp_encode(&e.storage));
            out.extend(e.flags.to_le_bytes());
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProtocolListEntry {
    name: String,
    protocol_id: String,
    pub(super) storage: String,
    flags: u32,
}

/// Stream `<io>/<DriverK>/ProtocolList`: 10-byte header (`u32 ver=10, u32 n, u16 next_eq`)
/// followed by `n` records of 3 `lp_str` strings + `u32 flags`. Verified byte-for-byte across the corpus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProtocolListStream {
    pub(super) version: u32,
    pub(super) next_equipment_num: u16,
    pub(super) entries: Vec<ProtocolListEntry>,
}

impl ProtocolListStream {
    pub(super) fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < 10 {
            return None;
        }
        let version = u32_at(b, 0)?;
        if version != 10 {
            return None;
        }
        let count = u32_at(b, 4)? as usize;
        let next_equipment_num = u16_at(b, 8)?;
        let mut pos = 10;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let (name, p1) = lp_at(b, pos)?;
            let (protocol_id, p2) = lp_at(b, p1)?;
            let (storage, p3) = lp_at(b, p2)?;
            let flags = u32_at(b, p3)?;
            pos = p3 + 4;
            entries.push(ProtocolListEntry { name, protocol_id, storage, flags });
        }
        if pos != b.len() {
            return None;
        }
        Some(Self { version, next_equipment_num, entries })
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(self.version.to_le_bytes());
        out.extend((self.entries.len() as u32).to_le_bytes());
        out.extend(self.next_equipment_num.to_le_bytes());
        for e in &self.entries {
            out.extend(lp_encode(&e.name));
            out.extend(lp_encode(&e.protocol_id));
            out.extend(lp_encode(&e.storage));
            out.extend(e.flags.to_le_bytes());
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DeviceListEntry {
    name: String,
    pub(super) storage: String,
    flags: u32,
}

/// Binary `CDialogTableInfo` record embedded inside `<io>/<DriverK>/<EquipmentJ>/DeviceList`
/// when `dialog_table_enabled == 1`. Verified byte-for-byte against `TISIOManagers.dll`
/// `CDialogTableInfo::Load` (`0x637d3fde`), `CDialogTableInfo::Save` (`0x637d3b7b`),
/// and `DeviceList::Load`/`Save` (`0x637f2eb2` / `0x637f36ba`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DialogTableBinary {
    /// Dialog table format version (`Save` always writes `2`; read when `DeviceList.version > 6`).
    pub(super) dt_version: u32,
    /// PLC start address (e.g. `"%MW0"`, `"400001"`).
    pub(super) start_address: String,
    /// First PLC->HMI read address (or `""`).
    pub(super) read_address: String,
    /// Polling cycle time in milliseconds (`100..=65535`, default `1000`).
    pub(super) cycle_time_ms: u32,
    /// Alarm group ID (`0xFFFFFFFF` = None).
    pub(super) alarm_group_id: u32,
    /// Alarm group name (`""` = None; present when `dt_version > 0`).
    pub(super) alarm_group_name: String,
    /// PLC clock time format (`0` = HEX, `1` = BCD).
    pub(super) plc_time_format: u16,
    /// HMI terminal clock time format (`0` = HEX, `1` = BCD).
    pub(super) hmi_time_format: u16,
    /// Enabled dialog table function IDs (`1..=35`, sorted ascending).
    pub(super) functions: Vec<u32>,
    /// Alarm table word size (`>= 1`, default `1`; present when `DeviceList.version > 5`).
    pub(super) alarm_table_size: i16,
    /// Free-format print table word size (`>= 1`, default `20`; present when `dt_version >= 2`).
    pub(super) free_format_print_table_size: i16,
}

impl Default for DialogTableBinary {
    fn default() -> Self {
        Self {
            dt_version: 2,
            start_address: String::new(),
            read_address: String::new(),
            cycle_time_ms: 1000,
            alarm_group_id: u32::MAX,
            alarm_group_name: String::new(),
            plc_time_format: 0,
            hmi_time_format: 0,
            functions: Vec::new(),
            alarm_table_size: 1,
            free_format_print_table_size: 20,
        }
    }
}

impl DialogTableBinary {
    fn parse(b: &[u8], mut pos: usize, dev_list_version: u32) -> Option<(Self, usize)> {
        let dt_version = if dev_list_version > 6 {
            let v = u32_at(b, pos)?;
            pos += 4;
            v
        } else {
            0
        };
        let (start_address, p1) = bstr_lp_at(b, pos)?;
        let (read_address, p2) = bstr_lp_at(b, p1)?;
        let cycle_time_ms = u32_at(b, p2)?;
        let alarm_group_id = u32_at(b, p2 + 4)?;
        pos = p2 + 8;
        let alarm_group_name = if dt_version > 0 {
            let (s, p3) = bstr_lp_at(b, pos)?;
            pos = p3;
            s
        } else {
            String::new()
        };
        let plc_time_format = u16_at(b, pos)?;
        let hmi_time_format = u16_at(b, pos + 2)?;
        let func_count = u32_at(b, pos + 4)? as usize;
        pos += 8;
        if func_count > 128 {
            return None;
        }
        let mut functions = Vec::with_capacity(func_count);
        for _ in 0..func_count {
            functions.push(u32_at(b, pos)?);
            pos += 4;
        }
        let alarm_table_size = if dev_list_version > 5 {
            let v = u16_at(b, pos)? as i16;
            pos += 2;
            v
        } else {
            1
        };
        let free_format_print_table_size = if dt_version >= 2 {
            let v = u16_at(b, pos)? as i16;
            pos += 2;
            v
        } else {
            20
        };
        Some((
            Self {
                dt_version,
                start_address,
                read_address,
                cycle_time_ms,
                alarm_group_id,
                alarm_group_name,
                plc_time_format,
                hmi_time_format,
                functions,
                alarm_table_size,
                free_format_print_table_size,
            },
            pos,
        ))
    }

    fn encode(&self, out: &mut Vec<u8>, dev_list_version: u32) {
        // CDialogTableInfo::Save always writes dt_version = 2 when DeviceList.version > 6.
        let dt_ver = if dev_list_version > 6 { 2u32 } else { self.dt_version };
        if dev_list_version > 6 {
            out.extend(dt_ver.to_le_bytes());
        }
        out.extend(lp_encode(&self.start_address));
        out.extend(lp_encode(&self.read_address));
        out.extend(self.cycle_time_ms.to_le_bytes());
        out.extend(self.alarm_group_id.to_le_bytes());
        if dt_ver > 0 {
            out.extend(lp_encode(&self.alarm_group_name));
        }
        out.extend(self.plc_time_format.to_le_bytes());
        out.extend(self.hmi_time_format.to_le_bytes());
        out.extend((self.functions.len() as u32).to_le_bytes());
        for &fid in &self.functions {
            out.extend(fid.to_le_bytes());
        }
        if dev_list_version > 5 {
            out.extend((self.alarm_table_size as u16).to_le_bytes());
        }
        if dt_ver >= 2 {
            out.extend((self.free_format_print_table_size as u16).to_le_bytes());
        }
    }
}

/// Stream `<io>/<DriverK>/<EquipmentJ>/DeviceList`: header (`u32 ver∈{7,8}, u32 n, u16 next_sg, u8 dialog_table_enabled`),
/// optional embedded `CDialogTableInfo` when `dialog_table_enabled == 1`, followed by `n` records of
/// 2 `lp_str` strings (`name`, `storage`) + `u32 flags`. Verified byte-for-byte against `TISIOManagers.dll` and corpus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DeviceListStream {
    pub(super) version: u32,
    pub(super) next_scan_group_num: u16,
    pub(super) dialog_table: Option<DialogTableBinary>,
    pub(super) entries: Vec<DeviceListEntry>,
}

impl DeviceListStream {
    pub(super) fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < 11 {
            return None;
        }
        let version = u32_at(b, 0)?;
        if !matches!(version, 7 | 8) {
            return None;
        }
        let count = u32_at(b, 4)? as usize;
        let next_scan_group_num = u16_at(b, 8)?;
        let flag = b[10];
        let mut pos = 11;
        let dialog_table = if flag != 0 {
            let (dt, end) = DialogTableBinary::parse(b, pos, version)?;
            pos = end;
            Some(dt)
        } else {
            None
        };
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let (name, p1) = lp_at(b, pos)?;
            let (storage, p2) = lp_at(b, p1)?;
            let flags = u32_at(b, p2)?;
            pos = p2 + 4;
            entries.push(DeviceListEntry { name, storage, flags });
        }
        if pos != b.len() {
            return None;
        }
        Some(Self { version, next_scan_group_num, dialog_table, entries })
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(self.version.to_le_bytes());
        out.extend((self.entries.len() as u32).to_le_bytes());
        out.extend(self.next_scan_group_num.to_le_bytes());
        if let Some(dt) = &self.dialog_table {
            out.push(1);
            dt.encode(&mut out, self.version);
        } else {
            out.push(0);
        }
        for e in &self.entries {
            out.extend(lp_encode(&e.name));
            out.extend(lp_encode(&e.storage));
            out.extend(e.flags.to_le_bytes());
        }
        out
    }
}

/// Stream `<io>/<DriverK>/<EquipmentJ>/<ScanGroupStorage>/DeviceProperties` (12 bytes):
/// `u32 ver=4`, `u32 scan_rate_ms` (50=Fast, 250=Medium, 1000=Slow, 2000..=3600000 whole seconds=UserDefined),
/// `u32 extra_len` (0 = none; historically called `data_sharing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DevicePropertiesStream {
    pub(super) version: u32,
    pub(super) scan_rate_ms: u32,
    pub(super) data_sharing: u32,
}

impl DevicePropertiesStream {
    pub(super) fn parse(b: &[u8]) -> Option<Self> {
        if b.len() != 12 {
            return None;
        }
        let version = u32_at(b, 0)?;
        if version != 4 {
            return None;
        }
        Some(Self { version, scan_rate_ms: u32_at(b, 4)?, data_sharing: u32_at(b, 8)? })
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(12);
        out.extend(self.version.to_le_bytes());
        out.extend(self.scan_rate_ms.to_le_bytes());
        out.extend(self.data_sharing.to_le_bytes());
        out
    }
}

/// Full `/Services/NameServer` tree for structured reading and mutation (adding, renaming, removing entries).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NsTreeNode {
    group: u32,
    kind: u16,
    pub(super) entries: Vec<(u32, String)>,
    children: Vec<NsTreeNode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NameServerTree {
    roots: Vec<NsTreeNode>,
    next_free_id: u32,
}

impl NameServerTree {
    pub(super) fn parse(b: &[u8]) -> Option<Self> {
        fn parse_node(b: &[u8], i: usize, depth: usize) -> Option<(NsTreeNode, usize)> {
            if depth > 64 || u16_at(b, i)? != 1 {
                return None;
            }
            let group = u32_at(b, i + 2)?;
            let kind = u16_at(b, i + 6)?;
            let n = u16_at(b, i + 8)? as usize;
            let mut pos = i + 10;
            let mut entries = Vec::with_capacity(n);
            for _ in 0..n {
                let id = u32_at(b, pos)?;
                let (name, end) = lp_at(b, pos + 4)?;
                entries.push((id, name));
                pos = end;
            }
            let child_count = u16_at(b, pos)? as usize;
            pos += 2;
            let mut children = Vec::with_capacity(child_count);
            for _ in 0..child_count {
                let (child, end) = parse_node(b, pos, depth + 1)?;
                children.push(child);
                pos = end;
            }
            Some((NsTreeNode { group, kind, entries, children }, pos))
        }
        if u16_at(b, 0)? != 1 {
            return None;
        }
        let root_count = u16_at(b, 2)? as usize;
        let mut pos = 4;
        let mut roots = Vec::with_capacity(root_count);
        for _ in 0..root_count {
            let (node, end) = parse_node(b, pos, 0)?;
            roots.push(node);
            pos = end;
        }
        let next_free_id = u32_at(b, pos)?;
        Some(Self { roots, next_free_id })
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        fn write_node(n: &NsTreeNode, out: &mut Vec<u8>) {
            out.extend(1u16.to_le_bytes());
            out.extend(n.group.to_le_bytes());
            out.extend(n.kind.to_le_bytes());
            out.extend((n.entries.len() as u16).to_le_bytes());
            for (id, name) in &n.entries {
                out.extend(id.to_le_bytes());
                out.extend(lp_encode(name));
            }
            out.extend((n.children.len() as u16).to_le_bytes());
            for ch in &n.children {
                write_node(ch, out);
            }
        }
        let mut out = Vec::new();
        out.extend(1u16.to_le_bytes());
        out.extend((self.roots.len() as u16).to_le_bytes());
        for r in &self.roots {
            write_node(r, &mut out);
        }
        out.extend(self.next_free_id.to_le_bytes());
        out
    }

    pub(super) fn find_group_mut(&mut self, group: u32) -> Option<&mut NsTreeNode> {
        fn rec(nodes: &mut [NsTreeNode], group: u32) -> Option<&mut NsTreeNode> {
            for n in nodes {
                if n.group == group {
                    return Some(n);
                }
                if let Some(found) = rec(&mut n.children, group) {
                    return Some(found);
                }
            }
            None
        }
        rec(&mut self.roots, group)
    }

    fn add_entry(&mut self, group: u32, name: &str) -> Result<u32, String> {
        let id = self.next_free_id;
        let node = self.find_group_mut(group).ok_or_else(|| format!("group {group} not found in NameServer"))?;
        if node.entries.iter().any(|(_, existing)| existing.eq_ignore_ascii_case(name)) {
            return Err(format!("'{name}' already exists in NameServer group {group}"));
        }
        node.entries.push((id, name.to_owned()));
        self.next_free_id = id.checked_add(1).ok_or_else(|| "next_free_id overflow in NameServer".to_owned())?;
        Ok(id)
    }

    fn remove_entry_by_name(&mut self, group: u32, name: &str) -> Result<Option<(u32, String)>, String> {
        let node = self.find_group_mut(group).ok_or_else(|| format!("group {group} not found in NameServer"))?;
        if let Some(pos) = node.entries.iter().position(|(_, existing)| existing.eq_ignore_ascii_case(name)) {
            Ok(Some(node.entries.remove(pos)))
        } else {
            Ok(None)
        }
    }

    fn rename_entry(&mut self, group: u32, old_name: &str, new_name: &str) -> Result<String, String> {
        let node = self.find_group_mut(group).ok_or_else(|| format!("group {group} not found in NameServer"))?;
        let Some(pos) = node.entries.iter().position(|(_, existing)| existing.eq_ignore_ascii_case(old_name)) else {
            return Err(format!("'{old_name}' not found in NameServer group {group}"));
        };
        if node.entries.iter().enumerate().any(|(idx, (_, existing))| idx != pos && existing.eq_ignore_ascii_case(new_name)) {
            return Err(format!("'{new_name}' already exists in NameServer group {group}"));
        }
        let before = node.entries[pos].1.clone();
        node.entries[pos].1 = new_name.to_owned();
        Ok(before)
    }
}

/// Configuration of a scan group (`DeviceList` + `<ScanGroup>/DeviceProperties`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanGroupConfig {
    /// Scan group name (e.g. `ModbusEquipment01SG01`).
    pub name: String,
    /// OLE storage name of the scan group (e.g. `ScanGroup1` or `Grupo de escaneo1`).
    pub storage: String,
    /// Scan rate in milliseconds (`DeviceProperties` u32 @ +4; 250 = Medium).
    pub scan_rate_ms: Option<u32>,
    /// `DataSharing` field (`DeviceProperties` u32 @ +8; 0 = Disabled).
    pub data_sharing: Option<u32>,
}

/// Offline changes to a scan group.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanGroupChanges {
    /// New scan group name (updates `DeviceList` and `/Services/NameServer`).
    #[serde(default)]
    pub new_name: Option<String>,
    /// New scan rate in milliseconds (Vijeo 6.3: `50`=Fast, `250`=Medium, `1000`=Slow, or whole seconds `2000..=3_600_000`=UserDefined).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
}

/// Request to add/clone an equipment device offline under a verified driver (`Schneider_Modbus_PDL_TCP`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineEquipmentAdd {
    /// Name of the existing driver in the target (case-insensitive).
    pub driver: String,
    /// Name of the new equipment (valid and unique in `ProtocolList` and `NameServer`).
    pub name: String,
    /// Existing equipment under the same driver to clone `ProtocolConfig` and `DeviceProperties` from (defaults to the first).
    #[serde(default)]
    pub clone_from: Option<String>,
    /// IPv4 address of the new equipment (Modbus TCP).
    #[serde(default)]
    pub ip_address: Option<String>,
    /// TCP port of the new equipment (Modbus TCP).
    #[serde(default)]
    pub port: Option<u16>,
    /// Unit ID of the new equipment (Modbus TCP).
    #[serde(default)]
    pub unit_id: Option<u8>,
    /// Name of the initial scan group (defaults to `<name>SG01`).
    #[serde(default)]
    pub scan_group_name: Option<String>,
    /// Initial scan rate in ms (defaults to the template's rate or 250 ms).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
}

/// Result of [`add_equipment_offline`].
#[derive(Debug, Clone, Serialize)]
pub struct OfflineEquipmentAddResult {
    pub driver: String,
    pub driver_storage: String,
    pub equipment: IoEquipmentConfig,
    pub scan_group: ScanGroupConfig,
    pub ns_equipment_id: u32,
    pub ns_scan_group_id: u32,
    /// Template equipment from which `ProtocolConfig` and `DeviceProperties` were cloned (`None` if VD6.3 defaults were used).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloned_from: Option<String>,
    /// Non-fatal warnings (e.g. differing scan rates among existing equipment when `clone_from` and `scan_rate_ms` were omitted).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Result of [`remove_equipment_offline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineEquipmentRemoveResult {
    pub driver: String,
    pub equipment: String,
    pub storage: String,
    pub removed_scan_groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_scan_group_ns_ids: Vec<u32>,
}

/// Metadata for a single renamed equipment device (used to sync `TagDatabase` block `4010` and warn on scripts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenamedEquipmentInfo {
    pub driver: String,
    pub driver_storage: String,
    pub old_name: String,
    pub new_name: String,
    pub storage: String,
    /// `/Services/NameServer` IDs of the equipment's scan groups (`ns_scan_group_group`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scan_group_ns_ids: Vec<u32>,
}

/// Input tuple for [`prepare_equipment_renames`].
pub(super) struct EquipmentRenameSpec {
    pub(super) field: String,
    pub(super) driver: String,
    pub(super) driver_storage: String,
    pub(super) storage: String,
    pub(super) old_name: String,
    pub(super) new_name: String,
}

/// Looks up the `/Services/NameServer` ID of a scan group in `target_storage` (case-insensitive).
pub fn scan_group_ns_id(c: &mut Cfb, target_storage: &str, scan_group_name: &str) -> Option<u32> {
    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let dl = DriverListStream::parse(&stream(c, &format!("{io}/DriverList"))?)?;
    let mut ns = NameServerTree::parse(&stream(c, "/Services/NameServer")?)?;
    let node = ns.find_group_mut(dl.ns_scan_group_group)?;
    let needle = scan_group_name.trim();
    node.entries.iter().find(|(_, n)| n.eq_ignore_ascii_case(needle)).map(|(id, _)| *id)
}

/// Staged edit to an equipment's default scan group `DeviceProperties` stream.
pub(super) struct PreparedScanRateEdit {
    pub(super) props_path: String,
    pub(super) bytes: Vec<u8>,
    pub(super) before_ms: u32,
    pub(super) info: ScanGroupInfo,
}

/// Prepares a validated edit to an equipment's single/default scan group `DeviceProperties` stream
/// without writing yet (used by `edit_target_extended` for atomic multi-stream commits).
/// Returns `Ok(None)` when the scan rate already equals `scan_rate_ms`.
pub(super) fn prepare_equipment_default_scan_rate(
    c: &mut Cfb,
    io: &str,
    driver_storage: &str,
    equipment_name: &str,
    equipment_storage: &str,
    scan_rate_ms: u32,
) -> VijeoResult<Option<PreparedScanRateEdit>> {
    validate_scan_rate_ms("scan_rate_ms", scan_rate_ms)?;
    let epath = format!("{io}/{driver_storage}/{equipment_storage}");
    let dl_path = format!("{epath}/DeviceList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("equipment '{equipment_name}' has no DeviceList")))?;
    let dl = DeviceListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dl_path}")))?;
    if dl.entries.len() != 1 {
        let names: Vec<&str> = dl.entries.iter().map(|e| e.name.as_str()).collect();
        return Err(VijeoError::invalid(
            "scan_rate_ms",
            format!(
                "equipment '{equipment_name}' has {} scan groups ({}); use vdz_scangroup_edit specifying scan_group",
                dl.entries.len(),
                names.join(", ")
            ),
        ));
    }
    let sg = &dl.entries[0];
    let props_path = format!("{epath}/{}/DeviceProperties", sg.storage);
    let raw_props = stream(c, &props_path)
        .ok_or_else(|| VijeoError::Refused(format!("scan group '{}' has no DeviceProperties", sg.name)))?;
    let mut props = DevicePropertiesStream::parse(&raw_props)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {props_path}")))?;
    if props.scan_rate_ms == scan_rate_ms {
        return Ok(None);
    }
    let before_ms = props.scan_rate_ms;
    props.scan_rate_ms = scan_rate_ms;
    let info = ScanGroupInfo::from_raw(sg.name.clone(), sg.storage.clone(), Some(scan_rate_ms), Some(props.data_sharing));
    Ok(Some(PreparedScanRateEdit { props_path, bytes: props.encode(), before_ms, info }))
}

/// Edits the scan rate of an equipment's single/default scan group directly in `DeviceProperties`.
pub fn edit_equipment_default_scan_rate(
    c: &mut Cfb,
    target_storage: &str,
    driver_storage: &str,
    equipment_name: &str,
    equipment_storage: &str,
    scan_rate_ms: u32,
) -> VijeoResult<Option<ConfigChange>> {
    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let Some(prep) =
        prepare_equipment_default_scan_rate(c, &io, driver_storage, equipment_name, equipment_storage, scan_rate_ms)?
    else {
        return Ok(None);
    };
    write_stream(c, &prep.props_path, &prep.bytes)?;
    Ok(Some(ConfigChange {
        item: prep.info.name,
        field: "scan_rate_ms".into(),
        before: Some(prep.before_ms.to_string()),
        after: scan_rate_ms.to_string(),
    }))
}

/// Reads the scan groups of an equipment device (`DeviceList` + `<sg>/DeviceProperties`).
pub fn read_scan_groups(c: &mut Cfb, target_storage: &str, driver_storage: &str, equipment_storage: &str) -> VijeoResult<Vec<ScanGroupConfig>> {
    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let epath = format!("{io}/{driver_storage}/{equipment_storage}");
    let raw = stream(c, &format!("{epath}/DeviceList"))
        .ok_or_else(|| VijeoError::Refused(format!("equipment '{epath}' has no DeviceList")))?;
    let dl = DeviceListStream::parse(&raw)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {epath}/DeviceList")))?;
    let mut out = Vec::with_capacity(dl.entries.len());
    for entry in dl.entries {
        let props = stream(c, &format!("{epath}/{}/DeviceProperties", entry.storage))
            .and_then(|b| DevicePropertiesStream::parse(&b));
        out.push(ScanGroupConfig {
            name: entry.name,
            storage: entry.storage,
            scan_rate_ms: props.map(|p| p.scan_rate_ms),
            data_sharing: props.map(|p| p.data_sharing),
        });
    }
    Ok(out)
}

/// Edits verified properties of a scan group (`scan_rate_ms` in `DeviceProperties` and/or
/// renaming in `DeviceList` + `/Services/NameServer`). Validates everything before writing.
pub fn edit_scan_group(
    c: &mut Cfb,
    target_storage: &str,
    driver_storage: &str,
    equipment_storage: &str,
    scan_group_name: &str,
    changes: &ScanGroupChanges,
) -> VijeoResult<Vec<ConfigChange>> {
    let new_name = changes.new_name.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if new_name.is_none() && changes.scan_rate_ms.is_none() {
        return Err(VijeoError::invalid("changes", "no changes specified (new_name or scan_rate_ms)"));
    }
    if let Some(n) = new_name {
        crate::validate::name("new_name", n)?;
    }
    if let Some(rate) = changes.scan_rate_ms {
        validate_scan_rate_ms("scan_rate_ms", rate)?;
    }

    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let epath = format!("{io}/{driver_storage}/{equipment_storage}");
    let dl_path = format!("{epath}/DeviceList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("equipment '{epath}' has no DeviceList")))?;
    let mut dl = DeviceListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dl_path}")))?;

    let target_sg = scan_group_name.trim();
    let idx = dl
        .entries
        .iter()
        .position(|e| e.name.eq_ignore_ascii_case(target_sg))
        .ok_or_else(|| {
            let hint = format_suggestions(target_sg, dl.entries.iter().map(|e| e.name.as_str()));
            VijeoError::invalid("scan_group_name", format!("scan group '{target_sg}' does not exist in {epath}{hint}"))
        })?;

    let sg_storage = dl.entries[idx].storage.clone();
    let old_name = dl.entries[idx].name.clone();
    let mut writes: Vec<(String, Vec<u8>)> = Vec::new();
    let mut out = Vec::new();

    if let Some(rate) = changes.scan_rate_ms {
        let props_path = format!("{epath}/{sg_storage}/DeviceProperties");
        let raw_props = stream(c, &props_path)
            .ok_or_else(|| VijeoError::Refused(format!("scan group '{old_name}' has no DeviceProperties")))?;
        let mut props = DevicePropertiesStream::parse(&raw_props)
            .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {props_path}")))?;
        if props.scan_rate_ms != rate {
            let before = props.scan_rate_ms;
            props.scan_rate_ms = rate;
            writes.push((props_path, props.encode()));
            out.push(ConfigChange {
                item: old_name.clone(),
                field: "scan_rate_ms".into(),
                before: Some(before.to_string()),
                after: rate.to_string(),
            });
        }
    }

    if let Some(nn) = new_name {
        if dl.entries.iter().enumerate().any(|(i, e)| i != idx && e.name.eq_ignore_ascii_case(nn)) {
            return Err(VijeoError::invalid("new_name", format!("scan group '{nn}' already exists in {epath}")));
        }
        if old_name != nn {
            let raw_drv_list = stream(c, &format!("{io}/DriverList"))
                .ok_or_else(|| VijeoError::Refused(format!("target '{target_storage}' has no DriverList")))?;
            let drv_list = DriverListStream::parse(&raw_drv_list)
                .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {io}/DriverList")))?;
            let raw_ns = stream(c, "/Services/NameServer")
                .ok_or_else(|| VijeoError::Internal(".SwxCF has no /Services/NameServer".into()))?;
            let mut ns = NameServerTree::parse(&raw_ns)
                .ok_or_else(|| VijeoError::Refused("unrecognized format in /Services/NameServer".into()))?;
            ns.rename_entry(drv_list.ns_scan_group_group, &old_name, nn)
                .map_err(|e| VijeoError::invalid("new_name", e))?;
            let ns_bytes = ns.encode();
            if parse_name_server(&ns_bytes).is_none() {
                return Err(VijeoError::Internal("NameServer became unreadable after renaming scan group".into()));
            }
            dl.entries[idx].name = nn.to_owned();
            writes.push((dl_path, dl.encode()));
            writes.push(("/Services/NameServer".into(), ns_bytes));
            out.push(ConfigChange {
                item: old_name.clone(),
                field: "name".into(),
                before: Some(old_name),
                after: nn.to_owned(),
            });
        }
    }

    for (path, bytes) in writes {
        write_stream(c, &path, &bytes)?;
    }
    Ok(out)
}

/// Adds (or clones) an equipment device offline under an existing verified driver (`Schneider_Modbus_PDL_TCP`).
/// Updates `ProtocolList`, creates the `EquipmentJ` storage + `ProtocolConfig` + `DeviceList` +
/// `ScanGroup1/DeviceProperties`, and registers both equipment and scan group in `/Services/NameServer`.
/// Cleanly rejects any driver family not verified against the corpus.
pub fn add_equipment_offline(c: &mut Cfb, target_storage: &str, req: &OfflineEquipmentAdd) -> VijeoResult<OfflineEquipmentAddResult> {
    let eq_name = req.name.trim();
    crate::validate::identifier("name", eq_name)?;
    let default_sg = format!("{eq_name}SG01");
    let sg_name = req.scan_group_name.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&default_sg);
    crate::validate::identifier("scan_group_name", sg_name)?;
    if let Some(rate) = req.scan_rate_ms {
        validate_scan_rate_ms("scan_rate_ms", rate)?;
    }
    if req.port == Some(0) {
        return Err(VijeoError::invalid("port", "port cannot be 0"));
    }
    let ip_override = req.ip_address.as_deref().map(|v| parse_ipv4("ip_address", v, false)).transpose()?;
    if ip_override.as_deref() == Some("0.0.0.0") {
        return Err(VijeoError::invalid(
            "ip_address",
            "0.0.0.0 is not a valid equipment IP (Vijeo-Designer fails to build with Error 1331: requires Equipment Address)",
        ));
    }

    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let dl_path = format!("{io}/DriverList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("target '{target_storage}' has no DriverList")))?;
    let drv_list = DriverListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dl_path}")))?;

    let drv = drv_list
        .entries
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(req.driver.trim()))
        .ok_or_else(|| {
            let hint = format_suggestions(req.driver.trim(), drv_list.entries.iter().map(|d| d.name.as_str()));
            VijeoError::invalid("driver", format!("driver '{}' does not exist in {target_storage}{hint}", req.driver.trim()))
        })?;

    if drv.driver_id != VERIFIED_MODBUS_TCP_DRIVER_ID {
        return Err(VijeoError::Refused(format!(
            "offline equipment creation is only verified for {VERIFIED_MODBUS_TCP_DRIVER_ID}; rejecting unverified family '{}' (driver '{}')",
            drv.driver_id, drv.name
        )));
    }

    let dpath = format!("{io}/{}", drv.storage);
    let pl_path = format!("{dpath}/ProtocolList");
    let raw_pl = stream(c, &pl_path).ok_or_else(|| VijeoError::Refused(format!("driver '{}' has no ProtocolList", drv.name)))?;
    let mut pl = ProtocolListStream::parse(&raw_pl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {pl_path}")))?;

    if pl.entries.iter().any(|e| e.name.eq_ignore_ascii_case(eq_name)) {
        return Err(VijeoError::invalid("name", format!("equipment '{eq_name}' already exists in driver '{}'", drv.name)));
    }

    let raw_ns = stream(c, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal(".SwxCF has no /Services/NameServer".into()))?;
    let mut ns = NameServerTree::parse(&raw_ns)
        .ok_or_else(|| VijeoError::Refused("unrecognized format in /Services/NameServer".into()))?;

    // Resolve equipment template:
    // - Explicit `clone_from`: clone that exact equipment.
    // - Omitted `clone_from`: safe only if 0/1 existing equipment or all existing equipment share
    //   the exact same Modbus `ProtocolConfig` profile (ignoring per-device IP/port/unit_id).
    //   If multiple distinct Modbus profiles exist under the driver, refuse so we never silently
    //   copy the wrong equipment's settings (e.g. SET1 instead of SET3).
    let explicit_clone = req.clone_from.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let mut warnings = Vec::new();
    let template_entry = match explicit_clone {
        Some(src) => Some(
            pl.entries
                .iter()
                .find(|e| e.name.eq_ignore_ascii_case(src))
                .ok_or_else(|| {
                    let hint = format_suggestions(src, pl.entries.iter().map(|e| e.name.as_str()));
                    VijeoError::invalid("clone_from", format!("template equipment '{src}' does not exist in '{}'{hint}", drv.name))
                })?,
        ),
        None => {
            if pl.entries.len() > 1 {
                let mut profiles: Vec<(Option<ProtocolProfile>, String, Vec<String>)> = Vec::new();
                for entry in &pl.entries {
                    let pcfg_path = format!("{dpath}/{}/ProtocolConfig", entry.storage);
                    let prof = stream(c, &pcfg_path).and_then(|b| protocol_config_profile(&b));
                    let desc = prof
                        .as_ref()
                        .map(ProtocolProfile::describe)
                        .unwrap_or_else(|| "<unreadable ProtocolConfig>".to_owned());
                    if let Some((_, _, names)) = profiles.iter_mut().find(|(p, _, _)| *p == prof) {
                        names.push(entry.name.clone());
                    } else {
                        profiles.push((prof, desc, vec![entry.name.clone()]));
                    }
                }
                if profiles.len() > 1 {
                    let summary = profiles
                        .iter()
                        .map(|(_, desc, names)| {
                            let shown = if names.len() <= 5 {
                                names.join(", ")
                            } else {
                                format!("{}, ... (+{} more)", names[..5].join(", "), names.len() - 5)
                            };
                            format!("  - {desc}: {shown}")
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    return Err(VijeoError::invalid(
                        "clone_from",
                        format!(
                            "driver '{}' has existing equipment with {} different Modbus protocol configurations; specify `clone_from` to choose which template to copy:\n{summary}",
                            drv.name,
                            profiles.len()
                        ),
                    ));
                }
                if req.scan_rate_ms.is_none() {
                    let mut rates: Vec<u32> = Vec::new();
                    for entry in &pl.entries {
                        let tpl_path = format!("{dpath}/{}", entry.storage);
                        if let Some(rate) = stream(c, &format!("{tpl_path}/DeviceList"))
                            .and_then(|b| DeviceListStream::parse(&b))
                            .and_then(|d| d.entries.into_iter().next())
                            .and_then(|sg| stream(c, &format!("{tpl_path}/{}/DeviceProperties", sg.storage)))
                            .and_then(|b| DevicePropertiesStream::parse(&b))
                            .map(|p| p.scan_rate_ms)
                        {
                            if !rates.contains(&rate) {
                                rates.push(rate);
                            }
                        }
                    }
                    if rates.len() > 1 {
                        warnings.push(format!(
                            "existing equipment in '{}' have differing scan rates ({}); inherited scan rate from '{}' (pass `clone_from`, `scan_mode`/`scan_interval`, or `scan_rate_ms` to override)",
                            drv.name,
                            rates.iter().map(|&r| format_scan_rate(r)).collect::<Vec<_>>().join(", "),
                            pl.entries[0].name
                        ));
                    }
                }
            }
            pl.entries.first()
        }
    };
    let cloned_from = template_entry.map(|t| t.name.clone());

    let (mut pcfg_bytes, dev_list_ver, mut dev_props) = if let Some(tpl) = template_entry {
        if tpl.protocol_id != VERIFIED_MODBUS_TCP_PROTOCOL_ID {
            return Err(VijeoError::Refused(format!(
                "template equipment '{}' uses unverified protocol '{}'",
                tpl.name, tpl.protocol_id
            )));
        }
        let tpl_path = format!("{dpath}/{}", tpl.storage);
        let pcfg = stream(c, &format!("{tpl_path}/ProtocolConfig"))
            .ok_or_else(|| VijeoError::Refused(format!("template equipment '{}' has no ProtocolConfig", tpl.name)))?;
        if versioned_text(&pcfg).filter(|s| !s.is_empty()).is_none() {
            return Err(VijeoError::Refused(format!("unrecognized ProtocolConfig in template '{}'", tpl.name)));
        }
        let tpl_dl = stream(c, &format!("{tpl_path}/DeviceList")).and_then(|b| DeviceListStream::parse(&b));
        let ver = tpl_dl.as_ref().map(|d| d.version).unwrap_or(8);
        let props = tpl_dl
            .as_ref()
            .and_then(|d| d.entries.first())
            .and_then(|sg| stream(c, &format!("{tpl_path}/{}/DeviceProperties", sg.storage)))
            .and_then(|b| DevicePropertiesStream::parse(&b))
            .unwrap_or(DevicePropertiesStream { version: 4, scan_rate_ms: 250, data_sharing: 0 });
        (pcfg, ver, props)
    } else {
        // Defaults verified in VD6.3 (McpCarpetas / EZEIZA_SET3): ver=8, standard Modbus TCP, IEC mode 0 (stored=3).
        let mut pcfg = 8u32.to_le_bytes().to_vec();
        pcfg.extend(lp_encode("[4]T:0:0.0.0.0:502:255:0:0.0.0.0:120:1:6:3:0:0:0"));
        pcfg.extend([3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        (pcfg, 8u32, DevicePropertiesStream { version: 4, scan_rate_ms: 250, data_sharing: 0 })
    };

    if let Some(rate) = req.scan_rate_ms {
        dev_props.scan_rate_ms = rate;
    }

    if ip_override.is_some() || req.port.is_some() || req.unit_id.is_some() {
        let cur_addr = versioned_text(&pcfg_bytes)
            .ok_or_else(|| VijeoError::Refused("failed to read base address from ProtocolConfig".into()))?;
        let new_addr = edit_equipment_address(&cur_addr, true, ip_override.as_deref(), req.port, req.unit_id)
            .map_err(|e| VijeoError::invalid("address", e))?;
        pcfg_bytes = with_protocol_text(&pcfg_bytes, &new_addr)
            .ok_or_else(|| VijeoError::Refused("failed to rewrite ProtocolConfig".into()))?;
    }

    // Register in NameServer (checks for duplicates before mutating the CFB).
    let ns_equipment_id = ns
        .add_entry(drv_list.ns_equipment_group, eq_name)
        .map_err(|e| VijeoError::invalid("name", e))?;
    let ns_scan_group_id = ns
        .add_entry(drv_list.ns_scan_group_group, sg_name)
        .map_err(|e| VijeoError::invalid("scan_group_name", e))?;
    let ns_bytes = ns.encode();
    if parse_name_server(&ns_bytes).is_none() {
        return Err(VijeoError::Internal("NameServer became unreadable after adding equipment".into()));
    }

    // Compute the next collision-free Equipment<J> storage name.
    let max_existing = pl
        .entries
        .iter()
        .filter_map(|e| e.storage.strip_prefix("Equipment")?.parse::<u16>().ok())
        .chain(numbered(c, &dpath, "Equipment").iter().filter_map(|s| s.strip_prefix("Equipment")?.parse::<u16>().ok()))
        .max()
        .unwrap_or(0);
    let next_num = pl.next_equipment_num.max(max_existing.saturating_add(1)).max(1);
    let eq_storage = format!("Equipment{next_num}");
    pl.next_equipment_num = next_num
        .checked_add(1)
        .ok_or_else(|| VijeoError::Refused("Equipment counter overflow in ProtocolList".into()))?;
    pl.entries.push(ProtocolListEntry {
        name: eq_name.to_owned(),
        protocol_id: VERIFIED_MODBUS_TCP_PROTOCOL_ID.to_owned(),
        storage: eq_storage.clone(),
        flags: 0,
    });

    let sg_storage = "ScanGroup1".to_owned();
    let new_dev_list = DeviceListStream {
        version: dev_list_ver,
        next_scan_group_num: 2,
        dialog_table: None,
        entries: vec![DeviceListEntry { name: sg_name.to_owned(), storage: sg_storage.clone(), flags: 0 }],
    };

    let eq_dir = format!("{dpath}/{eq_storage}");
    let sg_dir = format!("{eq_dir}/{sg_storage}");
    c.create_storage_all(&sg_dir)
        .map_err(|e| VijeoError::Internal(format!("failed to create {sg_dir}: {e}")))?;
    write_stream(c, &format!("{eq_dir}/ProtocolConfig"), &pcfg_bytes)?;
    write_stream(c, &format!("{eq_dir}/DeviceList"), &new_dev_list.encode())?;
    write_stream(c, &format!("{sg_dir}/DeviceProperties"), &dev_props.encode())?;
    write_stream(c, &pl_path, &pl.encode())?;
    write_stream(c, "/Services/NameServer", &ns_bytes)?;

    let address = versioned_text(&pcfg_bytes).filter(|s| !s.is_empty());
    let (ip_address, port, unit_id) = address
        .as_deref()
        .map(|a| equipment_address(a, Some(VERIFIED_MODBUS_TCP_PROTOCOL_ID)))
        .unwrap_or_default();

    let sg_info = ScanGroupInfo::from_raw(sg_name.to_owned(), sg_storage.clone(), Some(dev_props.scan_rate_ms), Some(dev_props.data_sharing));
    Ok(OfflineEquipmentAddResult {
        driver: drv.name.clone(),
        driver_storage: drv.storage.clone(),
        equipment: IoEquipmentConfig {
            name: eq_name.to_owned(),
            protocol_id: Some(VERIFIED_MODBUS_TCP_PROTOCOL_ID.to_owned()),
            storage: eq_storage,
            address,
            ip_address,
            port,
            unit_id,
            scan_groups: vec![sg_storage.clone()],
            scan_group_details: vec![sg_info],
        },
        scan_group: ScanGroupConfig {
            name: sg_name.to_owned(),
            storage: sg_storage,
            scan_rate_ms: Some(dev_props.scan_rate_ms),
            data_sharing: Some(dev_props.data_sharing),
        },
        ns_equipment_id,
        ns_scan_group_id,
        cloned_from,
        warnings,
    })
}

/// Removes an equipment device offline from an existing driver: updates `ProtocolList`, deletes the
/// `EquipmentJ` storage (along with all its `ScanGroupK` sub-storages), and removes the equipment and
/// its scan groups from `/Services/NameServer`. Validates all streams before mutating the file.
pub fn remove_equipment_offline(
    c: &mut Cfb,
    target_storage: &str,
    driver_name: &str,
    equipment_name: &str,
) -> VijeoResult<OfflineEquipmentRemoveResult> {
    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let dl_path = format!("{io}/DriverList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("target '{target_storage}' has no DriverList")))?;
    let drv_list = DriverListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dl_path}")))?;

    let drv = drv_list
        .entries
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(driver_name.trim()))
        .ok_or_else(|| {
            let hint = format_suggestions(driver_name.trim(), drv_list.entries.iter().map(|d| d.name.as_str()));
            VijeoError::invalid("driver", format!("driver '{}' does not exist in {target_storage}{hint}", driver_name.trim()))
        })?;

    let dpath = format!("{io}/{}", drv.storage);
    let pl_path = format!("{dpath}/ProtocolList");
    let raw_pl = stream(c, &pl_path).ok_or_else(|| VijeoError::Refused(format!("driver '{}' has no ProtocolList", drv.name)))?;
    let mut pl = ProtocolListStream::parse(&raw_pl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {pl_path}")))?;

    let eq_idx = pl
        .entries
        .iter()
        .position(|e| e.name.eq_ignore_ascii_case(equipment_name.trim()))
        .ok_or_else(|| {
            let hint = format_suggestions(equipment_name.trim(), pl.entries.iter().map(|e| e.name.as_str()));
            VijeoError::invalid("equipment", format!("equipment '{}' does not exist in driver '{}'{hint}", equipment_name.trim(), drv.name))
        })?;

    let eq_entry = pl.entries[eq_idx].clone();
    let eq_dir = format!("{dpath}/{}", eq_entry.storage);

    let sg_names: Vec<String> = match stream(c, &format!("{eq_dir}/DeviceList")) {
        Some(raw) => DeviceListStream::parse(&raw)
            .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {eq_dir}/DeviceList")))?
            .entries
            .into_iter()
            .map(|e| e.name)
            .collect(),
        None => Vec::new(),
    };

    let raw_ns = stream(c, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal(".SwxCF has no /Services/NameServer".into()))?;
    let mut ns = NameServerTree::parse(&raw_ns)
        .ok_or_else(|| VijeoError::Refused("unrecognized format in /Services/NameServer".into()))?;

    ns.remove_entry_by_name(drv_list.ns_equipment_group, &eq_entry.name)
        .map_err(VijeoError::Refused)?;
    let mut removed_scan_group_ns_ids = Vec::new();
    for sg in &sg_names {
        if let Some((ns_id, _)) = ns.remove_entry_by_name(drv_list.ns_scan_group_group, sg).map_err(VijeoError::Refused)? {
            removed_scan_group_ns_ids.push(ns_id);
        }
    }
    let ns_bytes = ns.encode();
    if parse_name_server(&ns_bytes).is_none() {
        return Err(VijeoError::Internal("NameServer became unreadable after removing equipment".into()));
    }

    pl.entries.remove(eq_idx);
    if c.is_storage(&eq_dir) {
        c.remove_storage_all(&eq_dir)
            .map_err(|e| VijeoError::Internal(format!("failed to remove {eq_dir}: {e}")))?;
    }
    write_stream(c, &pl_path, &pl.encode())?;
    write_stream(c, "/Services/NameServer", &ns_bytes)?;

    Ok(OfflineEquipmentRemoveResult {
        driver: drv.name.clone(),
        equipment: eq_entry.name,
        storage: eq_entry.storage,
        removed_scan_groups: sg_names,
        removed_scan_group_ns_ids,
    })
}

/// Prepares validated stream writes for one or more equipment renames within the same target
/// (`<io>/<DriverK>/ProtocolList` + `/Services/NameServer` equipment group).
///
/// Supports batch renames, swaps (`A <-> B`), chains (`A -> B, B -> C`), and case-only renames
/// without false collisions. Validates identifier rules, target-wide uniqueness in `NameServer`,
/// and binary roundtrips before returning any writes.
pub(super) type PreparedEquipmentRenames = (Vec<(String, Vec<u8>)>, Vec<RenamedEquipmentInfo>);

pub(super) fn prepare_equipment_renames(
    c: &mut Cfb,
    io: &str,
    specs: &[EquipmentRenameSpec],
) -> VijeoResult<PreparedEquipmentRenames> {
    if specs.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    for sp in specs {
        crate::validate::identifier(&sp.field, &sp.new_name)?;
    }

    let dl_path = format!("{io}/DriverList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("target has no {dl_path}")))?;
    let drv_list = DriverListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dl_path}")))?;

    let raw_ns = stream(c, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal(".SwxCF has no /Services/NameServer".into()))?;
    let mut ns = NameServerTree::parse(&raw_ns)
        .ok_or_else(|| VijeoError::Refused("unrecognized format in /Services/NameServer".into()))?;

    // Collect scan group NameServer IDs for each equipment before mutating NameServer.
    let mut sg_ns_by_eq: Vec<Vec<u32>> = Vec::with_capacity(specs.len());
    {
        let sg_entries: Vec<(u32, String)> = ns
            .find_group_mut(drv_list.ns_scan_group_group)
            .map(|n| n.entries.clone())
            .unwrap_or_default();
        for sp in specs {
            let dev_path = format!("{io}/{}/{}/DeviceList", sp.driver_storage, sp.storage);
            let mut ids = Vec::new();
            if let Some(raw_dev) = stream(c, &dev_path) {
                if let Some(dev_list) = DeviceListStream::parse(&raw_dev) {
                    for sg in &dev_list.entries {
                        if let Some((id, _)) = sg_entries.iter().find(|(_, n)| n.eq_ignore_ascii_case(&sg.name)) {
                            ids.push(*id);
                        }
                    }
                }
            }
            sg_ns_by_eq.push(ids);
        }
    }

    // Load and update each affected driver's ProtocolList.
    let mut pl_by_driver: std::collections::BTreeMap<String, (String, ProtocolListStream)> = std::collections::BTreeMap::new();
    for sp in specs {
        let pl_path = format!("{io}/{}/ProtocolList", sp.driver_storage);
        if !pl_by_driver.contains_key(&sp.driver_storage) {
            let raw_pl = stream(c, &pl_path)
                .ok_or_else(|| VijeoError::Refused(format!("driver '{}' has no ProtocolList", sp.driver)))?;
            let pl = ProtocolListStream::parse(&raw_pl)
                .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {pl_path}")))?;
            pl_by_driver.insert(sp.driver_storage.clone(), (pl_path, pl));
        }
        let (_, pl) = pl_by_driver.get_mut(&sp.driver_storage).unwrap();
        let entry = pl
            .entries
            .iter_mut()
            .find(|e| e.storage == sp.storage)
            .ok_or_else(|| {
                VijeoError::Refused(format!(
                    "equipment '{}' ({}) not found in ProtocolList of driver '{}'",
                    sp.old_name, sp.storage, sp.driver
                ))
            })?;
        entry.name = sp.new_name.clone();
    }

    // Check post-rename uniqueness inside each affected ProtocolList.
    for (drv_storage, (_, pl)) in &pl_by_driver {
        for (i, a) in pl.entries.iter().enumerate() {
            if let Some(b) = pl.entries[i + 1..].iter().find(|b| a.name.eq_ignore_ascii_case(&b.name)) {
                return Err(VijeoError::invalid(
                    "new_name",
                    format!("equipment '{}' already exists in driver storage '{drv_storage}' (collides with '{}')", a.name, b.name),
                ));
            }
        }
    }

    // Update NameServer equipment group by entry position (handles swaps/chains atomically).
    let eq_node = ns
        .find_group_mut(drv_list.ns_equipment_group)
        .ok_or_else(|| VijeoError::Refused(format!("equipment group {} not found in /Services/NameServer", drv_list.ns_equipment_group)))?;
    let mut ns_updates: Vec<(usize, String, String)> = Vec::with_capacity(specs.len());
    for sp in specs {
        let pos = eq_node
            .entries
            .iter()
            .position(|(_, existing)| existing.eq_ignore_ascii_case(&sp.old_name))
            .ok_or_else(|| {
                VijeoError::Refused(format!(
                    "equipment '{}' not found in /Services/NameServer group {}",
                    sp.old_name, drv_list.ns_equipment_group
                ))
            })?;
        ns_updates.push((pos, sp.new_name.clone(), sp.field.clone()));
    }
    for (pos, new_name, _) in &ns_updates {
        eq_node.entries[*pos].1 = new_name.clone();
    }
    // Check target-wide equipment uniqueness in NameServer after all renames.
    for (i, (_, a)) in eq_node.entries.iter().enumerate() {
        if let Some((_, b)) = eq_node.entries[i + 1..].iter().find(|(_, b)| a.eq_ignore_ascii_case(b)) {
            let field = ns_updates
                .iter()
                .find(|(_, nn, _)| nn.eq_ignore_ascii_case(a))
                .map(|(_, _, f)| f.as_str())
                .unwrap_or("new_name");
            return Err(VijeoError::invalid(
                field,
                format!("equipment '{a}' already exists in this target (collides with '{b}')"),
            ));
        }
    }

    let ns_bytes = ns.encode();
    if parse_name_server(&ns_bytes).is_none() {
        return Err(VijeoError::Internal("NameServer became unreadable after renaming equipment".into()));
    }

    let mut writes: Vec<(String, Vec<u8>)> = Vec::with_capacity(pl_by_driver.len() + 1);
    for (_, (pl_path, pl)) in pl_by_driver {
        let pl_bytes = pl.encode();
        if ProtocolListStream::parse(&pl_bytes).is_none() {
            return Err(VijeoError::Internal(format!("{pl_path} failed roundtrip after renaming equipment")));
        }
        writes.push((pl_path, pl_bytes));
    }
    writes.push(("/Services/NameServer".into(), ns_bytes));

    let infos: Vec<RenamedEquipmentInfo> = specs
        .iter()
        .zip(sg_ns_by_eq)
        .map(|(sp, scan_group_ns_ids)| RenamedEquipmentInfo {
            driver: sp.driver.clone(),
            driver_storage: sp.driver_storage.clone(),
            old_name: sp.old_name.clone(),
            new_name: sp.new_name.clone(),
            storage: sp.storage.clone(),
            scan_group_ns_ids,
        })
        .collect();

    Ok((writes, infos))
}

/// Renames an equipment device offline in `ProtocolList` and `/Services/NameServer`.
///
/// Works for any driver family (Modbus TCP, Modbus RTU, Ethernet/IP, etc.). Callers should also sync
/// `/Services/TagDatabase` block `4010` via [`crate::tagdb::TagDb::rename_equipment_scan_groups`] using
/// the returned `scan_group_ns_ids`.
pub fn rename_equipment_offline(
    c: &mut Cfb,
    target_storage: &str,
    driver_name: Option<&str>,
    equipment_name: &str,
    new_name: &str,
) -> VijeoResult<RenamedEquipmentInfo> {
    let eq_query = equipment_name.trim();
    let new_name = new_name.trim();
    crate::validate::identifier("new_name", new_name)?;

    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let dl_path = format!("{io}/DriverList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("target '{target_storage}' has no DriverList")))?;
    let drv_list = DriverListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dl_path}")))?;

    let drv_filter = driver_name.map(str::trim).filter(|s| !s.is_empty());
    let mut matches: Vec<(String, String, String, String)> = Vec::new();
    let mut all_names: Vec<String> = Vec::new();
    for drv in &drv_list.entries {
        if let Some(df) = drv_filter {
            if !drv.name.eq_ignore_ascii_case(df) {
                continue;
            }
        }
        let pl_path = format!("{io}/{}/ProtocolList", drv.storage);
        let Some(raw_pl) = stream(c, &pl_path) else { continue };
        let Some(pl) = ProtocolListStream::parse(&raw_pl) else { continue };
        for eq in &pl.entries {
            all_names.push(eq.name.clone());
            if eq.name.eq_ignore_ascii_case(eq_query) {
                matches.push((drv.name.clone(), drv.storage.clone(), eq.storage.clone(), eq.name.clone()));
            }
        }
    }
    let (drv_name, drv_storage, eq_storage, old_name) = match matches.len() {
        1 => matches.remove(0),
        0 => {
            if let Some(df) = drv_filter {
                if !drv_list.entries.iter().any(|d| d.name.eq_ignore_ascii_case(df)) {
                    let hint = format_suggestions(df, drv_list.entries.iter().map(|d| d.name.as_str()));
                    return Err(VijeoError::invalid("driver", format!("driver '{df}' does not exist in {target_storage}{hint}")));
                }
            }
            let hint = format_suggestions(eq_query, all_names.iter().map(String::as_str));
            return Err(VijeoError::invalid("equipment", format!("equipment '{eq_query}' does not exist in {target_storage}{hint}")));
        }
        n => {
            let drvs: Vec<&str> = matches.iter().map(|(d, ..)| d.as_str()).collect();
            return Err(VijeoError::invalid(
                "equipment",
                format!("{n} equipment items named '{eq_query}' found (drivers: {}): specify driver", drvs.join(", ")),
            ));
        }
    };

    if old_name == new_name {
        // No-op: return info with current scan group NS IDs without modifying the file.
        let mut sg_ns_ids = Vec::new();
        if let Some(raw_ns) = stream(c, "/Services/NameServer") {
            if let Some(mut ns) = NameServerTree::parse(&raw_ns) {
                if let Some(sg_node) = ns.find_group_mut(drv_list.ns_scan_group_group) {
                    if let Some(raw_dev) = stream(c, &format!("{io}/{drv_storage}/{eq_storage}/DeviceList")) {
                        if let Some(dev_list) = DeviceListStream::parse(&raw_dev) {
                            for sg in &dev_list.entries {
                                if let Some((id, _)) = sg_node.entries.iter().find(|(_, n)| n.eq_ignore_ascii_case(&sg.name)) {
                                    sg_ns_ids.push(*id);
                                }
                            }
                        }
                    }
                }
            }
        }
        return Ok(RenamedEquipmentInfo {
            driver: drv_name,
            driver_storage: drv_storage,
            old_name,
            new_name: new_name.to_owned(),
            storage: eq_storage,
            scan_group_ns_ids: sg_ns_ids,
        });
    }

    let spec = EquipmentRenameSpec {
        field: "new_name".into(),
        driver: drv_name,
        driver_storage: drv_storage,
        storage: eq_storage,
        old_name,
        new_name: new_name.to_owned(),
    };
    let (writes, mut infos) = prepare_equipment_renames(c, &io, &[spec])?;
    for (path, bytes) in writes {
        write_stream(c, &path, &bytes)?;
    }
    Ok(infos.remove(0))
}

/// Scans extracted scripts in `target_index` (global actions, panel actions, switch scripts) for
/// identifier references to an equipment name (`LProtocol`, e.g. `SET1_PM3.openConfig(...)`).
pub fn equipment_script_references(c: &mut Cfb, target_index: usize, equipment_name: &str) -> Vec<String> {
    crate::screens::popup_window_script_references(c, target_index, equipment_name)
}

// ---------- Internal helpers for TagDatabase sync & equipment lookup ----------

fn target_index_of(c: &Cfb, target_storage: &str) -> Option<usize> {
    target_storages(c).iter().position(|s| s == target_storage)
}

/// Checks if any non-system variable in `target_storage` references any of the given scan groups.
fn check_scan_groups_unused_in_tagdb(
    c: &mut Cfb,
    target_storage: &str,
    ns_bytes: &[u8],
    sg_ns_ids: &[u32],
    sg_names: &[String],
    what: &str,
) -> VijeoResult<()> {
    let Some(t_idx) = target_index_of(c, target_storage) else {
        return Ok(());
    };
    let Some(raw_tagdb) = stream(c, "/Services/TagDatabase") else {
        return Ok(());
    };
    let mut db = crate::tagdb::TagDb::parse(raw_tagdb, ns_bytes.to_vec())?;
    db.select(t_idx)?;
    let refs = db.variables_using_scan_groups(sg_ns_ids, sg_names);
    if !refs.is_empty() {
        let preview = if refs.len() <= 8 {
            refs.join(", ")
        } else {
            format!("{}, ... (+{} more)", refs[..8].join(", "), refs.len() - 8)
        };
        return Err(VijeoError::Refused(format!(
            "cannot delete {what}: {} variable(s) still reference it ({preview})",
            refs.len()
        )));
    }
    Ok(())
}

/// Syncs one or more newly added scan groups `(ns_scan_group_id, display_name)` to `/Services/TagDatabase`
/// block `4010` section `0x4F` when `/Services/TagDatabase` exists in `c`.
/// Returns the updated `TagDatabase` bytes and assigned TagDb scan group IDs.
fn prepare_tagdb_add_scan_groups(
    c: &mut Cfb,
    target_storage: &str,
    updated_ns_bytes: &[u8],
    entries: &[(u32, String)],
) -> VijeoResult<(Option<Vec<u8>>, Vec<u32>)> {
    if entries.is_empty() {
        return Ok((None, Vec::new()));
    }
    let Some(t_idx) = target_index_of(c, target_storage) else {
        return Ok((None, Vec::new()));
    };
    let Some(raw_tagdb) = stream(c, "/Services/TagDatabase") else {
        return Ok((None, Vec::new()));
    };
    let mut db = crate::tagdb::TagDb::parse(raw_tagdb, updated_ns_bytes.to_vec())?;
    db.select(t_idx)?;
    let mut ids = Vec::with_capacity(entries.len());
    for (ns_id, name) in entries {
        let id = db
            .add_scan_group(*ns_id, name)
            .map_err(|e| VijeoError::invalid("scan_group_name", format!("TagDatabase sync failed: {e}")))?;
        ids.push(id);
    }
    Ok((Some(db.b), ids))
}

/// Removes scan group entries from `/Services/TagDatabase` block `4010` section `0x4F` when present.
fn prepare_tagdb_remove_scan_groups(
    c: &mut Cfb,
    target_storage: &str,
    updated_ns_bytes: &[u8],
    sg_ns_ids: &[u32],
    sg_names: &[String],
) -> VijeoResult<(Option<Vec<u8>>, Vec<String>)> {
    let Some(t_idx) = target_index_of(c, target_storage) else {
        return Ok((None, Vec::new()));
    };
    let Some(raw_tagdb) = stream(c, "/Services/TagDatabase") else {
        return Ok((None, Vec::new()));
    };
    let mut db = crate::tagdb::TagDb::parse(raw_tagdb, updated_ns_bytes.to_vec())?;
    db.select(t_idx)?;
    let removed = db
        .remove_scan_groups(sg_ns_ids, sg_names)
        .map_err(|e| VijeoError::Internal(format!("TagDatabase scan group removal failed: {e}")))?;
    if removed.is_empty() {
        Ok((None, removed))
    } else {
        Ok((Some(db.b), removed))
    }
}

/// Resolves an equipment's `(driver_name, driver_storage, eq_name, eq_storage, protocol_id)` inside `io`.
fn resolve_equipment_in_io(
    c: &mut Cfb,
    target_storage: &str,
    io: &str,
    drv_list: &DriverListStream,
    driver_name: Option<&str>,
    equipment_name: &str,
) -> VijeoResult<(String, String, String, String, String)> {
    let eq_query = equipment_name.trim();
    let drv_filter = driver_name.map(str::trim).filter(|s| !s.is_empty());
    let mut matches: Vec<(String, String, String, String, String)> = Vec::new();
    let mut all_names: Vec<String> = Vec::new();
    for drv in &drv_list.entries {
        if let Some(df) = drv_filter {
            if !drv.name.eq_ignore_ascii_case(df) {
                continue;
            }
        }
        let pl_path = format!("{io}/{}/ProtocolList", drv.storage);
        let Some(raw_pl) = stream(c, &pl_path) else { continue };
        let Some(pl) = ProtocolListStream::parse(&raw_pl) else { continue };
        for eq in &pl.entries {
            all_names.push(eq.name.clone());
            if eq.name.eq_ignore_ascii_case(eq_query) {
                matches.push((
                    drv.name.clone(),
                    drv.storage.clone(),
                    eq.name.clone(),
                    eq.storage.clone(),
                    eq.protocol_id.clone(),
                ));
            }
        }
    }
    match matches.len() {
        1 => Ok(matches.remove(0)),
        0 => {
            if let Some(df) = drv_filter {
                if !drv_list.entries.iter().any(|d| d.name.eq_ignore_ascii_case(df)) {
                    let hint = format_suggestions(df, drv_list.entries.iter().map(|d| d.name.as_str()));
                    return Err(VijeoError::invalid(
                        "driver",
                        format!("driver '{df}' does not exist in {target_storage}{hint}"),
                    ));
                }
            }
            let hint = format_suggestions(eq_query, all_names.iter().map(String::as_str));
            Err(VijeoError::invalid(
                "equipment",
                format!("equipment '{eq_query}' does not exist in {target_storage}{hint}"),
            ))
        }
        n => {
            let drvs: Vec<&str> = matches.iter().map(|(d, ..)| d.as_str()).collect();
            Err(VijeoError::invalid(
                "equipment",
                format!(
                    "{n} equipment items named '{eq_query}' found (drivers: {}): specify driver",
                    drvs.join(", ")
                ),
            ))
        }
    }
}

fn parse_bool_override(key: &str, raw: &str) -> VijeoResult<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" | "enabled" => Ok(true),
        "0" | "false" | "no" | "off" | "disabled" => Ok(false),
        other => Err(VijeoError::invalid(
            key,
            format!("invalid boolean value '{other}' for '{key}' (expected true/false or 1/0)"),
        )),
    }
}

fn parse_word_order(key: &str, raw: &str) -> VijeoResult<u8> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "highfirst" | "high_first" | "high" => Ok(4),
        "lowfirst" | "low_first" | "low" => Ok(6),
        s => s
            .parse::<u8>()
            .map_err(|_| VijeoError::invalid(key, format!("invalid WordOrder '{raw}' (expected 4/HighFirst or 6/LowFirst)"))),
    }
}

fn parse_byte_order(key: &str, raw: &str) -> VijeoResult<u8> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "highfirst" | "high_first" | "high" => Ok(2),
        "lowfirst" | "low_first" | "low" => Ok(3),
        s => s
            .parse::<u8>()
            .map_err(|_| VijeoError::invalid(key, format!("invalid ByteOrder '{raw}' (expected 2/HighFirst or 3/LowFirst)"))),
    }
}

fn rewrite_protocol_iec_mode_tail(raw: &[u8], mode: i32) -> VijeoResult<Vec<u8>> {
    let len = u32_at(raw, 4)
        .ok_or_else(|| VijeoError::Refused("ProtocolConfig is truncated".into()))? as usize;
    let at = 8 + len;
    if at + 4 > raw.len() {
        return Err(VijeoError::Refused("ProtocolConfig has no IECAddressMode field in binary tail".into()));
    }
    let stored = mode
        .checked_add(3)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| VijeoError::invalid("IECAddressMode", format!("IECAddressMode {mode} out of range")))?;
    let mut out = raw.to_vec();
    out[at..at + 4].copy_from_slice(&stored.to_le_bytes());
    Ok(out)
}

fn encode_builtin_protocol_config(text: &str, tail_mode: u32) -> Vec<u8> {
    let mut out = 8u32.to_le_bytes().to_vec();
    out.extend(lp_encode(text));
    out.extend(tail_mode.to_le_bytes());
    out.extend(lp_encode(""));
    out.extend(0u32.to_le_bytes());
    out
}

fn encode_builtin_driver_config(text: &str) -> Vec<u8> {
    let mut out = 10u32.to_le_bytes().to_vec();
    out.extend(lp_encode(text));
    out.extend(0u16.to_le_bytes());
    out.extend(lp_encode(""));
    out.extend(0u32.to_le_bytes());
    out
}

// ---------- 1. Multi-Driver Equipment Clone & Add ----------

/// Request to add or clone an equipment device offline under ANY driver.
///
/// - **Cloning (`clone_from` or existing equipment in the driver)**: works under ANY driver family
///   (Modbus TCP, Modbus RTU/Serial, SoMachine/OMS Gateway3, Ethernet/IP, Siemens S7, OPC UA, etc.)
///   by cloning `ProtocolConfig` and `DeviceProperties` from the template equipment and applying
///   `config_overrides`.
/// - **Brand-new equipment (0 existing equipment in driver)**: supported for verified built-in families
///   (`Schneider_Modbus_PDL_TCP`, `Schneider_ModBus_PDL_ModBus_SIO`, `Schneider_PDL_OMS_Gateway3`).
/// - Automatically synchronizes `/Services/TagDatabase` block `4010` (section `0x4F`) when present.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiDriverEquipmentAdd {
    /// Name of the existing driver in the target (case-insensitive).
    pub driver: String,
    /// Name of the new equipment (valid Vijeo identifier, unique in `ProtocolList` and `NameServer`).
    pub name: String,
    /// Existing equipment under the same driver to clone `ProtocolConfig` and `DeviceProperties` from.
    #[serde(default)]
    pub clone_from: Option<String>,
    /// Optional protocol ID override when adding a brand-new equipment on an empty built-in driver.
    #[serde(default)]
    pub protocol_id: Option<String>,
    /// Protocol configuration overrides as `Key=Value` pairs (case-insensitive keys), such as:
    /// - Modbus TCP: `IPAddress`, `Port`, `UnitID`, `Transport`, `SecondaryIP`, `FrameLength`,
    ///   `UsesIECSyntax`, `WordOrder`, `ByteOrder`, `IECAddressMode`
    /// - Modbus RTU/Serial: `SlaveAddress`/`Station`, `FrameLength`, `UsesIECSyntax`, `WordOrder`,
    ///   `ByteOrder`, `IECAddressMode`
    /// - SoMachine/OMS Gateway3: `IPAddress`/`Address`, `Port`, `PLCName`/`EquipmentAddress`/`NodeName`,
    ///   `Timeout`, `RetryCount`, `PLCModelNumber`, `ShowPassword`
    /// - Generic cloned drivers (Siemens S7, Ethernet/IP, OPC UA, etc.): `IPAddress`, `Port`, `UnitID`,
    ///   `Rack`, `Slot`, `SlaveAddress`, `RawAddress`/`ConfigString`, `IECAddressMode`
    #[serde(default)]
    pub config_overrides: BTreeMap<String, String>,
    /// Name of the initial scan group (defaults to `<name>SG01`).
    #[serde(default)]
    pub scan_group_name: Option<String>,
    /// Scan rate preset mode (`Fast`, `Medium`, `Slow`, `UserDefined`).
    #[serde(default)]
    pub scan_mode: Option<ScanRateMode>,
    /// User-defined scan interval (`MM:SS`, valid with `scan_mode = UserDefined`).
    #[serde(default)]
    pub scan_interval: Option<String>,
    /// Initial scan rate in ms (defaults to the template's rate or 250 ms).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
}

/// Applies protocol configuration `Key=Value` overrides to a raw `ProtocolConfig` stream,
/// preserving the binary version, null-termination, and binary tail (verified across Modbus TCP,
/// Modbus RTU/SIO, SoMachine OMS Gateway3, Siemens ISOonTCP/TIAEonTCP, Ethernet/IP, and generic drivers).
pub fn apply_protocol_config_overrides(
    raw_pcfg: &[u8],
    protocol_id: &str,
    overrides: &BTreeMap<String, String>,
) -> VijeoResult<Vec<u8>> {
    if overrides.is_empty() {
        return Ok(raw_pcfg.to_vec());
    }
    let mut out = raw_pcfg.to_vec();
    let proto_lower = protocol_id.to_ascii_lowercase();
    let is_mb_tcp = proto_lower.contains("modbus") && proto_lower.contains("tcp");
    let is_mb_rtu = proto_lower.contains("modbus") && (proto_lower.contains("sio") || proto_lower.contains("rtu"));
    let is_oms = proto_lower.contains("oms");

    // 1. Handle RawAddress / ConfigString first if present.
    let mut remaining: Vec<(&str, &str)> = Vec::new();
    let mut iec_mode_override: Option<i32> = None;
    for (k, v) in overrides {
        let kn = k.trim().to_ascii_lowercase().replace(['_', '-', ' '], "");
        match kn.as_str() {
            "rawaddress" | "configstring" | "rawconfig" => {
                let txt = v.trim();
                if txt.is_empty() || txt.chars().any(char::is_control) {
                    return Err(VijeoError::invalid(k, "RawAddress cannot be empty or contain control characters"));
                }
                out = with_protocol_text(&out, txt)
                    .ok_or_else(|| VijeoError::Refused("failed to rewrite ProtocolConfig text".into()))?;
            }
            "iecaddressmode" | "iecmode" => {
                let mode: i32 = v
                    .trim()
                    .parse()
                    .map_err(|_| VijeoError::invalid(k, format!("invalid integer IECAddressMode '{v}'")))?;
                iec_mode_override = Some(mode);
            }
            _ => remaining.push((k.as_str(), v.as_str())),
        }
    }

    if !remaining.is_empty() {
        let cur_text = versioned_text(&out)
            .ok_or_else(|| VijeoError::Refused("failed to read ProtocolConfig text".into()))?;

        // Check if this driver uses Key=Value\r\n format inside ProtocolConfig.
        let is_kv_text = cur_text.contains('=')
            && !cur_text.starts_with('[')
            && !cur_text.starts_with("T:")
            && !cur_text.starts_with("U:")
            && !cur_text.starts_with("S:")
            && !cur_text.starts_with("O:");

        if is_kv_text {
            let kv_map: BTreeMap<String, Option<String>> = remaining
                .iter()
                .map(|(k, v)| (k.trim().to_owned(), Some(v.trim().to_owned())))
                .collect();
            let (updated, _) = edit_driver_config(&out, &kv_map)
                .map_err(|e| VijeoError::invalid("config_overrides", e))?;
            out = updated;
        } else {
            let (prefix, body) = match cur_text.split_once(']') {
                Some((p, rest)) => (&cur_text[..p.len() + 1], rest),
                None => ("", cur_text.as_str()),
            };
            let mut fields: Vec<String> = body.split(':').map(str::to_owned).collect();
            let looks_oms = is_oms || fields.first().is_some_and(|f| f.eq_ignore_ascii_case("O"));
            let looks_serial = is_mb_rtu || fields.first().is_some_and(|f| f.eq_ignore_ascii_case("S"));

            if is_mb_tcp {
                let ip_at = fields
                    .iter()
                    .position(|f| is_ipv4(f.trim()))
                    .ok_or_else(|| VijeoError::Refused(format!("Modbus TCP ProtocolConfig has no IPv4 field: {cur_text}")))?;
                for &(k, v) in &remaining {
                    let kn = k.trim().to_ascii_lowercase().replace(['_', '-', ' '], "");
                    match kn.as_str() {
                        "ipaddress" | "ip" | "address" => {
                            let canon = parse_ipv4(k, v, false)?;
                            if canon == "0.0.0.0" {
                                return Err(VijeoError::invalid(
                                    k,
                                    "0.0.0.0 is not a valid equipment IP (Vijeo-Designer fails to build with Error 1331: requires Equipment Address)",
                                ));
                            }
                            fields[ip_at] = canon;
                        }
                        "port" => {
                            let port: u16 = v
                                .trim()
                                .parse()
                                .map_err(|_| VijeoError::invalid(k, format!("invalid TCP port '{v}'")))?;
                            if port == 0 {
                                return Err(VijeoError::invalid(k, "port cannot be 0"));
                            }
                            let slot = fields.get_mut(ip_at + 1).ok_or_else(|| {
                                VijeoError::Refused(format!("Modbus TCP config has no port field: {cur_text}"))
                            })?;
                            *slot = port.to_string();
                        }
                        "unitid" | "unit" | "station" | "slaveaddress" => {
                            let uid: u8 = v
                                .trim()
                                .parse()
                                .map_err(|_| VijeoError::invalid(k, format!("invalid UnitID '{v}' (expected 0..=255)")))?;
                            let slot = fields.get_mut(ip_at + 2).ok_or_else(|| {
                                VijeoError::Refused(format!("Modbus TCP config has no UnitID field: {cur_text}"))
                            })?;
                            *slot = uid.to_string();
                        }
                        "transport" => {
                            let code = match v.trim().to_ascii_uppercase().as_str() {
                                "T" | "TCP" => "T",
                                "U" | "UDP" => "U",
                                other => {
                                    return Err(VijeoError::invalid(
                                        k,
                                        format!("invalid transport '{other}' (expected TCP/T or UDP/U)"),
                                    ))
                                }
                            };
                            if ip_at < 2 {
                                return Err(VijeoError::Refused(format!(
                                    "Modbus TCP config has no transport field: {cur_text}"
                                )));
                            }
                            fields[ip_at - 2] = code.to_owned();
                        }
                        "secondaryip" | "secondaryipaddress" => {
                            let sec = parse_ipv4(k, v, false)?;
                            let en = if sec == "0.0.0.0" { "0" } else { "1" };
                            if ip_at + 4 >= fields.len() {
                                return Err(VijeoError::Refused(format!(
                                    "Modbus TCP config has no SecondaryIP fields: {cur_text}"
                                )));
                            }
                            fields[ip_at + 3] = en.to_owned();
                            fields[ip_at + 4] = sec;
                        }
                        "framelength" | "preferredframelength" => {
                            let fl: u16 = v
                                .trim()
                                .parse()
                                .map_err(|_| VijeoError::invalid(k, format!("invalid FrameLength '{v}'")))?;
                            if fl == 0 {
                                return Err(VijeoError::invalid(k, "FrameLength cannot be 0"));
                            }
                            let slot = fields.get_mut(ip_at + 5).ok_or_else(|| {
                                VijeoError::Refused(format!("Modbus TCP config has no FrameLength field: {cur_text}"))
                            })?;
                            *slot = fl.to_string();
                        }
                        "usesiecsyntax" | "iecsyntax" => {
                            let b = parse_bool_override(k, v)?;
                            let slot = fields.get_mut(ip_at + 6).ok_or_else(|| {
                                VijeoError::Refused(format!("Modbus TCP config has no UsesIECSyntax field: {cur_text}"))
                            })?;
                            *slot = if b { "1" } else { "0" }.to_owned();
                        }
                        "wordorder" => {
                            let wo = parse_word_order(k, v)?;
                            let slot = fields.get_mut(ip_at + 7).ok_or_else(|| {
                                VijeoError::Refused(format!("Modbus TCP config has no WordOrder field: {cur_text}"))
                            })?;
                            *slot = wo.to_string();
                        }
                        "byteorder" => {
                            let bo = parse_byte_order(k, v)?;
                            let slot = fields.get_mut(ip_at + 8).ok_or_else(|| {
                                VijeoError::Refused(format!("Modbus TCP config has no ByteOrder field: {cur_text}"))
                            })?;
                            *slot = bo.to_string();
                        }
                        _ => {
                            return Err(VijeoError::invalid(
                                "config_overrides",
                                format!(
                                    "unsupported override key '{k}' for Modbus TCP (supported: IPAddress, Port, UnitID, Transport, SecondaryIP, FrameLength, UsesIECSyntax, WordOrder, ByteOrder, IECAddressMode, RawAddress)"
                                ),
                            ));
                        }
                    }
                }
            } else if looks_oms {
                // Schneider_PCL_OMS_Gateway3:
                // [2]O:<PLCModelNumber>:0:1500:0:<Timeout>:<RetryCount>:2:5:<Address>:<Port>:<EquipmentAddress>:<ShowPassword>
                if fields.len() < 12 {
                    return Err(VijeoError::Refused(format!(
                        "unexpected OMS ProtocolConfig layout ({} fields): {cur_text}",
                        fields.len()
                    )));
                }
                for &(k, v) in &remaining {
                    let kn = k.trim().to_ascii_lowercase().replace(['_', '-', ' '], "");
                    match kn.as_str() {
                        "plcmodelnumber" | "modelnumber" => {
                            let n: u32 = v
                                .trim()
                                .parse()
                                .map_err(|_| VijeoError::invalid(k, format!("invalid PLCModelNumber '{v}'")))?;
                            fields[1] = n.to_string();
                        }
                        "timeout" => {
                            let n: u32 = v
                                .trim()
                                .parse()
                                .map_err(|_| VijeoError::invalid(k, format!("invalid Timeout '{v}'")))?;
                            fields[5] = n.to_string();
                        }
                        "retrycount" | "retries" => {
                            let n: u32 = v
                                .trim()
                                .parse()
                                .map_err(|_| VijeoError::invalid(k, format!("invalid RetryCount '{v}'")))?;
                            fields[6] = n.to_string();
                        }
                        "ipaddress" | "ip" | "address" => {
                            fields[9] = parse_ipv4(k, v, false)?;
                        }
                        "port" => {
                            let port: u16 = v
                                .trim()
                                .parse()
                                .map_err(|_| VijeoError::invalid(k, format!("invalid OMS port '{v}'")))?;
                            if port == 0 {
                                return Err(VijeoError::invalid(k, "port cannot be 0"));
                            }
                            fields[10] = port.to_string();
                        }
                        "plcname" | "equipmentaddress" | "nodename" => {
                            let name = v.trim();
                            if name.is_empty() || name.contains(':') || name.chars().any(char::is_control) {
                                return Err(VijeoError::invalid(
                                    k,
                                    format!("invalid OMS PLCName/EquipmentAddress '{v}' (cannot be empty or contain ':')"),
                                ));
                            }
                            fields[11] = name.to_owned();
                        }
                        "showpassword" => {
                            let b = parse_bool_override(k, v)?;
                            if let Some(slot) = fields.get_mut(12) {
                                *slot = if b { "1" } else { "0" }.to_owned();
                            }
                        }
                        _ => {
                            return Err(VijeoError::invalid(
                                "config_overrides",
                                format!(
                                    "unsupported override key '{k}' for SoMachine/OMS (supported: IPAddress, Port, PLCName/EquipmentAddress/NodeName, Timeout, RetryCount, PLCModelNumber, ShowPassword, RawAddress)"
                                ),
                            ));
                        }
                    }
                }
            } else if looks_serial {
                // Real VD6.3 Modbus RTU/SIO: `S:0:<Station>:<FrameLength>:<UsesIECSyntax>:<WordOrder>:<ByteOrder>`
                // Legacy/other serial format: `[N]S:<SlaveAddress>:...`
                let is_s_zero_layout = fields.len() >= 7 && fields[0].eq_ignore_ascii_case("S") && fields[1] == "0";
                let station_idx = if is_s_zero_layout {
                    2
                } else if fields.first().is_some_and(|f| f.eq_ignore_ascii_case("S")) {
                    1
                } else {
                    0
                };
                for &(k, v) in &remaining {
                    let kn = k.trim().to_ascii_lowercase().replace(['_', '-', ' '], "");
                    match kn.as_str() {
                        "slaveaddress" | "station" | "unitid" | "nodeid" => {
                            let slave: u8 = v
                                .trim()
                                .parse()
                                .map_err(|_| VijeoError::invalid(k, format!("invalid SlaveAddress '{v}' (expected 1..=247)")))?;
                            if is_mb_rtu && !(1..=247).contains(&slave) {
                                return Err(VijeoError::invalid(
                                    k,
                                    format!("Modbus RTU SlaveAddress {slave} out of range (expected 1..=247)"),
                                ));
                            }
                            let slot = fields.get_mut(station_idx).ok_or_else(|| {
                                VijeoError::Refused(format!("serial config has no station field: {cur_text}"))
                            })?;
                            *slot = slave.to_string();
                        }
                        "framelength" | "preferredframelength" if is_s_zero_layout => {
                            let fl: u16 = v
                                .trim()
                                .parse()
                                .map_err(|_| VijeoError::invalid(k, format!("invalid FrameLength '{v}'")))?;
                            if fl == 0 {
                                return Err(VijeoError::invalid(k, "FrameLength cannot be 0"));
                            }
                            fields[3] = fl.to_string();
                        }
                        "usesiecsyntax" | "iecsyntax" if is_s_zero_layout => {
                            let b = parse_bool_override(k, v)?;
                            fields[4] = if b { "1" } else { "0" }.to_owned();
                        }
                        "wordorder" if is_s_zero_layout => {
                            fields[5] = parse_word_order(k, v)?.to_string();
                        }
                        "byteorder" if is_s_zero_layout => {
                            fields[6] = parse_byte_order(k, v)?.to_string();
                        }
                        _ => {
                            return Err(VijeoError::invalid(
                                "config_overrides",
                                format!(
                                    "unsupported override key '{k}' for serial protocol '{protocol_id}' (supported: SlaveAddress/Station, FrameLength, UsesIECSyntax, WordOrder, ByteOrder, IECAddressMode, RawAddress)"
                                ),
                            ));
                        }
                    }
                }
            } else {
                // Generic colon-delimited cloned protocol (Siemens S7 ISOonTCP/TIAEonTCP, Ethernet/IP, OPC UA, etc.).
                let ip_at = fields.iter().position(|f| is_ipv4(f.trim()));
                for &(k, v) in &remaining {
                    let kn = k.trim().to_ascii_lowercase().replace(['_', '-', ' '], "");
                    match kn.as_str() {
                        "ipaddress" | "ip" | "address" => {
                            let idx = ip_at.ok_or_else(|| {
                                VijeoError::invalid(k, format!("protocol '{protocol_id}' config has no IPv4 field: {cur_text}"))
                            })?;
                            fields[idx] = parse_ipv4(k, v, false)?;
                        }
                        "port" => {
                            let idx = ip_at.ok_or_else(|| {
                                VijeoError::invalid(k, format!("protocol '{protocol_id}' config has no IPv4/port field: {cur_text}"))
                            })?;
                            let port: u16 = v
                                .trim()
                                .parse()
                                .map_err(|_| VijeoError::invalid(k, format!("invalid port '{v}'")))?;
                            if port == 0 {
                                return Err(VijeoError::invalid(k, "port cannot be 0"));
                            }
                            let slot = fields.get_mut(idx + 1).filter(|f| f.trim().parse::<u16>().is_ok()).ok_or_else(|| {
                                VijeoError::invalid(k, format!("protocol '{protocol_id}' has no numeric port after IP: {cur_text}"))
                            })?;
                            *slot = port.to_string();
                        }
                        "unitid" | "rack" => {
                            let idx = ip_at.ok_or_else(|| {
                                VijeoError::invalid(k, format!("protocol '{protocol_id}' config has no IPv4 field: {cur_text}"))
                            })?;
                            let val: u16 = v
                                .trim()
                                .parse()
                                .map_err(|_| VijeoError::invalid(k, format!("invalid numeric value '{v}' for '{k}'")))?;
                            let slot = fields.get_mut(idx + 2).filter(|f| f.trim().parse::<u16>().is_ok()).ok_or_else(|| {
                                VijeoError::invalid(k, format!("protocol '{protocol_id}' has no field for '{k}': {cur_text}"))
                            })?;
                            *slot = val.to_string();
                        }
                        "slot" => {
                            let idx = ip_at.ok_or_else(|| {
                                VijeoError::invalid(k, format!("protocol '{protocol_id}' config has no IPv4 field: {cur_text}"))
                            })?;
                            let val: u16 = v
                                .trim()
                                .parse()
                                .map_err(|_| VijeoError::invalid(k, format!("invalid Slot '{v}'")))?;
                            // Siemens ISOonTCP: [2]T:0:<ip>:102:<rack>:<slot> (ip_at+3);
                            // Rockwell Ethernet/IP: [1]T:0:<ip>:44818:<slot> (ip_at+2 when len == ip_at+3).
                            let slot_idx = if fields.len() > idx + 3 { idx + 3 } else { idx + 2 };
                            let slot = fields
                                .get_mut(slot_idx)
                                .filter(|f| f.trim().parse::<u16>().is_ok())
                                .ok_or_else(|| {
                                    VijeoError::invalid(k, format!("protocol '{protocol_id}' has no numeric Slot field: {cur_text}"))
                                })?;
                            *slot = val.to_string();
                        }
                        "plcname" | "nodename" | "equipmentaddress" => {
                            let name = v.trim();
                            if name.is_empty() || name.contains(':') || name.chars().any(char::is_control) {
                                return Err(VijeoError::invalid(k, format!("invalid value '{v}' for '{k}'")));
                            }
                            if let Some(last) = fields.last_mut() {
                                *last = name.to_owned();
                            }
                        }
                        _ => {
                            return Err(VijeoError::invalid(
                                "config_overrides",
                                format!(
                                    "unsupported override key '{k}' for protocol '{protocol_id}' (supported: IPAddress, Port, UnitID, Rack, Slot, PLCName, IECAddressMode, RawAddress)"
                                ),
                            ));
                        }
                    }
                }
            }

            let rebuilt = format!("{prefix}{}", fields.join(":"));
            out = with_protocol_text(&out, &rebuilt)
                .ok_or_else(|| VijeoError::Refused("failed to rewrite ProtocolConfig text".into()))?;
        }
    }

    if let Some(mode) = iec_mode_override {
        out = rewrite_protocol_iec_mode_tail(&out, mode)?;
    }

    Ok(out)
}

/// Adds or clones an equipment device offline under ANY driver in `target_storage`.
///
/// - When cloning from an existing equipment (explicit `clone_from`, or implicit when existing
///   equipment share one unambiguous protocol profile), works for **any** driver family
///   (Modbus TCP, Modbus RTU/Serial, SoMachine/OMS Gateway3, Ethernet/IP, Siemens S7, OPC UA, etc.).
/// - When the driver has 0 existing equipment, supports verified built-in families
///   (`Schneider_Modbus_PDL_TCP`, `Schneider_ModBus_PDL_ModBus_SIO`, `Schneider_PDL_OMS_Gateway3`).
/// - Applies `config_overrides` (`Key=Value`), registers equipment and scan group in
///   `/Services/NameServer`, and syncs the scan group into `/Services/TagDatabase` block `4010`
///   when `/Services/TagDatabase` is present.
pub fn add_equipment_multi_driver(
    c: &mut Cfb,
    target_storage: &str,
    req: &MultiDriverEquipmentAdd,
) -> VijeoResult<OfflineEquipmentAddResult> {
    let eq_name = req.name.trim();
    crate::validate::identifier("name", eq_name)?;
    let default_sg = format!("{eq_name}SG01");
    let explicit_sg = req.scan_group_name.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let sg_name = explicit_sg.unwrap_or(&default_sg);
    crate::validate::identifier("scan_group_name", sg_name)?;
    let requested_scan_rate = resolve_scan_rate_ms(req.scan_mode, req.scan_interval.as_deref(), req.scan_rate_ms)?;

    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let dl_path = format!("{io}/DriverList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("target '{target_storage}' has no DriverList")))?;
    let drv_list = DriverListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dl_path}")))?;

    let drv = drv_list
        .entries
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(req.driver.trim()))
        .ok_or_else(|| {
            let hint = format_suggestions(req.driver.trim(), drv_list.entries.iter().map(|d| d.name.as_str()));
            VijeoError::invalid(
                "driver",
                format!("driver '{}' does not exist in {target_storage}{hint}", req.driver.trim()),
            )
        })?;

    let dpath = format!("{io}/{}", drv.storage);
    let pl_path = format!("{dpath}/ProtocolList");
    let raw_pl = stream(c, &pl_path).ok_or_else(|| VijeoError::Refused(format!("driver '{}' has no ProtocolList", drv.name)))?;
    let mut pl = ProtocolListStream::parse(&raw_pl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {pl_path}")))?;

    if pl.entries.iter().any(|e| e.name.eq_ignore_ascii_case(eq_name)) {
        return Err(VijeoError::invalid("name", format!("equipment '{eq_name}' already exists in driver '{}'", drv.name)));
    }

    let raw_ns = stream(c, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal(".SwxCF has no /Services/NameServer".into()))?;
    let mut ns = NameServerTree::parse(&raw_ns)
        .ok_or_else(|| VijeoError::Refused("unrecognized format in /Services/NameServer".into()))?;

    let explicit_clone = req.clone_from.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let mut warnings = Vec::new();
    let template_entry = match explicit_clone {
        Some(src) => Some(
            pl.entries
                .iter()
                .find(|e| e.name.eq_ignore_ascii_case(src))
                .ok_or_else(|| {
                    let hint = format_suggestions(src, pl.entries.iter().map(|e| e.name.as_str()));
                    VijeoError::invalid(
                        "clone_from",
                        format!("template equipment '{src}' does not exist in '{}'{hint}", drv.name),
                    )
                })?,
        ),
        None => {
            if pl.entries.len() > 1 {
                let is_mb_tcp = drv.driver_id.eq_ignore_ascii_case(VERIFIED_MODBUS_TCP_DRIVER_ID);
                if is_mb_tcp {
                    let mut profiles: Vec<(Option<ProtocolProfile>, String, Vec<String>)> = Vec::new();
                    for entry in &pl.entries {
                        let pcfg_path = format!("{dpath}/{}/ProtocolConfig", entry.storage);
                        let prof = stream(c, &pcfg_path).and_then(|b| protocol_config_profile(&b));
                        let desc = prof
                            .as_ref()
                            .map(ProtocolProfile::describe)
                            .unwrap_or_else(|| "<unreadable ProtocolConfig>".to_owned());
                        if let Some((_, _, names)) = profiles.iter_mut().find(|(p, _, _)| *p == prof) {
                            names.push(entry.name.clone());
                        } else {
                            profiles.push((prof, desc, vec![entry.name.clone()]));
                        }
                    }
                    if profiles.len() > 1 {
                        let summary = profiles
                            .iter()
                            .map(|(_, desc, names)| format!("  - {desc}: {}", names.join(", ")))
                            .collect::<Vec<_>>()
                            .join("\n");
                        return Err(VijeoError::invalid(
                            "clone_from",
                            format!(
                                "driver '{}' has existing equipment with {} different protocol configurations; specify `clone_from` to choose which template to copy:\n{summary}",
                                drv.name,
                                profiles.len()
                            ),
                        ));
                    }
                } else {
                    let distinct_protos: Vec<&str> = pl
                        .entries
                        .iter()
                        .map(|e| e.protocol_id.as_str())
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .collect();
                    if distinct_protos.len() > 1 {
                        return Err(VijeoError::invalid(
                            "clone_from",
                            format!(
                                "driver '{}' has equipment using {} different protocols ({}); specify `clone_from` to choose which template to copy",
                                drv.name,
                                distinct_protos.len(),
                                distinct_protos.join(", ")
                            ),
                        ));
                    }
                }
                if requested_scan_rate.is_none() {
                    let mut rates: Vec<u32> = Vec::new();
                    for entry in &pl.entries {
                        let tpl_path = format!("{dpath}/{}", entry.storage);
                        if let Some(rate) = stream(c, &format!("{tpl_path}/DeviceList"))
                            .and_then(|b| DeviceListStream::parse(&b))
                            .and_then(|d| d.entries.into_iter().next())
                            .and_then(|sg| stream(c, &format!("{tpl_path}/{}/DeviceProperties", sg.storage)))
                            .and_then(|b| DevicePropertiesStream::parse(&b))
                            .map(|p| p.scan_rate_ms)
                        {
                            if !rates.contains(&rate) {
                                rates.push(rate);
                            }
                        }
                    }
                    if rates.len() > 1 {
                        warnings.push(format!(
                            "existing equipment in '{}' have differing scan rates ({}); inherited scan rate from '{}' (pass `clone_from`, `scan_mode`/`scan_interval`, or `scan_rate_ms` to override)",
                            drv.name,
                            rates.iter().map(|&r| format_scan_rate(r)).collect::<Vec<_>>().join(", "),
                            pl.entries[0].name
                        ));
                    }
                }
            }
            pl.entries.first()
        }
    };
    let cloned_from = template_entry.map(|t| t.name.clone());

    let (protocol_id, mut pcfg_bytes, dev_list_ver, mut dev_props) = if let Some(tpl) = template_entry {
        let tpl_path = format!("{dpath}/{}", tpl.storage);
        let pcfg = stream(c, &format!("{tpl_path}/ProtocolConfig"))
            .ok_or_else(|| VijeoError::Refused(format!("template equipment '{}' has no ProtocolConfig", tpl.name)))?;
        if versioned_text(&pcfg).filter(|s| !s.is_empty()).is_none() {
            return Err(VijeoError::Refused(format!("unrecognized ProtocolConfig in template '{}'", tpl.name)));
        }
        let tpl_dl = stream(c, &format!("{tpl_path}/DeviceList")).and_then(|b| DeviceListStream::parse(&b));
        let ver = tpl_dl.as_ref().map(|d| d.version).unwrap_or(8);
        let props = tpl_dl
            .as_ref()
            .and_then(|d| d.entries.first())
            .and_then(|sg| stream(c, &format!("{tpl_path}/{}/DeviceProperties", sg.storage)))
            .and_then(|b| DevicePropertiesStream::parse(&b))
            .unwrap_or(DevicePropertiesStream { version: 4, scan_rate_ms: 250, data_sharing: 0 });
        (tpl.protocol_id.clone(), pcfg, ver, props)
    } else if let Some(spec) = crate::drivers::find_driver_family(&drv.driver_id) {
        let pid = req
            .protocol_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(spec.default_protocol_id)
            .to_owned();
        let pcfg = encode_builtin_protocol_config(spec.default_protocol_config, spec.default_protocol_tail_mode);
        (pid, pcfg, 8u32, DevicePropertiesStream { version: 4, scan_rate_ms: 250, data_sharing: 0 })
    } else {
        return Err(VijeoError::Refused(format!(
            "driver '{}' (family '{}') has no existing equipment to clone from and has no built-in offline template; add one equipment in Vijeo-Designer or import a configured driver from a template .vdz",
            drv.name, drv.driver_id
        )));
    };

    if let Some(rate) = requested_scan_rate {
        dev_props.scan_rate_ms = rate;
    }

    if !req.config_overrides.is_empty() {
        pcfg_bytes = apply_protocol_config_overrides(&pcfg_bytes, &protocol_id, &req.config_overrides)?;
    }

    // Register in NameServer before mutating the CFB.
    let ns_equipment_id = ns
        .add_entry(drv_list.ns_equipment_group, eq_name)
        .map_err(|e| VijeoError::invalid("name", e))?;
    let ns_scan_group_id = ns
        .add_entry(drv_list.ns_scan_group_group, sg_name)
        .map_err(|e| VijeoError::invalid("scan_group_name", e))?;
    let ns_bytes = ns.encode();
    if parse_name_server(&ns_bytes).is_none() {
        return Err(VijeoError::Internal("NameServer became unreadable after adding equipment".into()));
    }

    // Prepare TagDatabase block 4010 sync before writing any CFB streams.
    let tagdb_sg_display = explicit_sg.unwrap_or(eq_name).to_owned();
    let (tagdb_bytes, _) =
        prepare_tagdb_add_scan_groups(c, target_storage, &ns_bytes, &[(ns_scan_group_id, tagdb_sg_display)])?;

    let max_existing = pl
        .entries
        .iter()
        .filter_map(|e| e.storage.strip_prefix("Equipment")?.parse::<u16>().ok())
        .chain(numbered(c, &dpath, "Equipment").iter().filter_map(|s| s.strip_prefix("Equipment")?.parse::<u16>().ok()))
        .max()
        .unwrap_or(0);
    let next_num = pl.next_equipment_num.max(max_existing.saturating_add(1)).max(1);
    let eq_storage = format!("Equipment{next_num}");
    pl.next_equipment_num = next_num
        .checked_add(1)
        .ok_or_else(|| VijeoError::Refused("Equipment counter overflow in ProtocolList".into()))?;
    pl.entries.push(ProtocolListEntry {
        name: eq_name.to_owned(),
        protocol_id: protocol_id.clone(),
        storage: eq_storage.clone(),
        flags: 0,
    });

    let sg_storage = "ScanGroup1".to_owned();
    let new_dev_list = DeviceListStream {
        version: dev_list_ver,
        next_scan_group_num: 2,
        dialog_table: None,
        entries: vec![DeviceListEntry { name: sg_name.to_owned(), storage: sg_storage.clone(), flags: 0 }],
    };

    let eq_dir = format!("{dpath}/{eq_storage}");
    let sg_dir = format!("{eq_dir}/{sg_storage}");
    c.create_storage_all(&sg_dir)
        .map_err(|e| VijeoError::Internal(format!("failed to create {sg_dir}: {e}")))?;
    write_stream(c, &format!("{eq_dir}/ProtocolConfig"), &pcfg_bytes)?;
    write_stream(c, &format!("{eq_dir}/DeviceList"), &new_dev_list.encode())?;
    write_stream(c, &format!("{sg_dir}/DeviceProperties"), &dev_props.encode())?;
    write_stream(c, &pl_path, &pl.encode())?;
    write_stream(c, "/Services/NameServer", &ns_bytes)?;
    if let Some(tb) = tagdb_bytes {
        write_stream(c, "/Services/TagDatabase", &tb)?;
    }

    let address = versioned_text(&pcfg_bytes).filter(|s| !s.is_empty());
    let (ip_address, port, unit_id) = address
        .as_deref()
        .map(|a| equipment_address(a, Some(&protocol_id)))
        .unwrap_or_default();

    let sg_info = ScanGroupInfo::from_raw(
        sg_name.to_owned(),
        sg_storage.clone(),
        Some(dev_props.scan_rate_ms),
        Some(dev_props.data_sharing),
    );
    Ok(OfflineEquipmentAddResult {
        driver: drv.name.clone(),
        driver_storage: drv.storage.clone(),
        equipment: IoEquipmentConfig {
            name: eq_name.to_owned(),
            protocol_id: Some(protocol_id),
            storage: eq_storage,
            address,
            ip_address,
            port,
            unit_id,
            scan_groups: vec![sg_storage.clone()],
            scan_group_details: vec![sg_info],
        },
        scan_group: ScanGroupConfig {
            name: sg_name.to_owned(),
            storage: sg_storage,
            scan_rate_ms: Some(dev_props.scan_rate_ms),
            data_sharing: Some(dev_props.data_sharing),
        },
        ns_equipment_id,
        ns_scan_group_id,
        cloned_from,
        warnings,
    })
}

/// Convenience wrapper to clone an existing equipment device under ANY driver with a new name
/// and optional `Key=Value` protocol configuration overrides.
pub fn clone_equipment_offline(
    c: &mut Cfb,
    target_storage: &str,
    driver: &str,
    source_equipment: &str,
    new_name: &str,
    config_overrides: &BTreeMap<String, String>,
) -> VijeoResult<OfflineEquipmentAddResult> {
    add_equipment_multi_driver(
        c,
        target_storage,
        &MultiDriverEquipmentAdd {
            driver: driver.to_owned(),
            name: new_name.to_owned(),
            clone_from: Some(source_equipment.to_owned()),
            config_overrides: config_overrides.clone(),
            ..Default::default()
        },
    )
}

// ---------- 2. ScanGroup CRUD (add_scan_group_offline / delete_scan_group_offline) ----------

/// Request to add a new scan group under an existing equipment device.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineScanGroupAdd {
    /// Driver name (optional if `equipment` is unique in the target).
    #[serde(default)]
    pub driver: Option<String>,
    /// Equipment name (case-insensitive).
    pub equipment: String,
    /// Name of the new scan group (valid Vijeo identifier, unique in `DeviceList` and `NameServer`).
    pub name: String,
    /// Existing scan group on the same equipment to clone `DeviceProperties` from (defaults to the first).
    #[serde(default)]
    pub clone_from: Option<String>,
    /// Scan rate preset mode (`Fast`, `Medium`, `Slow`, `UserDefined`).
    #[serde(default)]
    pub scan_mode: Option<ScanRateMode>,
    /// User-defined scan interval (`MM:SS`, valid with `scan_mode = UserDefined`).
    #[serde(default)]
    pub scan_interval: Option<String>,
    /// Scan rate in milliseconds (`50`, `250`, `1000`, or whole seconds `2000..=3_600_000`).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
}

/// Result of [`add_scan_group_offline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineScanGroupAddResult {
    pub driver: String,
    pub driver_storage: String,
    pub equipment: String,
    pub equipment_storage: String,
    pub scan_group: ScanGroupConfig,
    pub ns_scan_group_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tagdb_scan_group_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloned_from: Option<String>,
}

/// Result of [`delete_scan_group_offline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineScanGroupDeleteResult {
    pub driver: String,
    pub equipment: String,
    pub scan_group: String,
    pub storage: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed_ns_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_tagdb_names: Vec<String>,
}

fn infer_sg_storage_prefix(entries: &[DeviceListEntry]) -> String {
    if let Some(first) = entries.first() {
        let prefix = first.storage.trim_end_matches(|c: char| c.is_ascii_digit());
        if !prefix.is_empty() {
            return prefix.to_owned();
        }
    }
    "ScanGroup".to_owned()
}

/// Adds a new scan group under an existing equipment device, cloning `DeviceProperties` from an
/// existing scan group and applying optional `scan_mode` / `scan_interval` / `scan_rate_ms`.
/// Updates `DeviceList`, creates `<ScanGroupK>/DeviceProperties`, registers in `/Services/NameServer`,
/// and adds the scan group to `/Services/TagDatabase` block `4010` (when present).
pub fn add_scan_group_offline(
    c: &mut Cfb,
    target_storage: &str,
    req: &OfflineScanGroupAdd,
) -> VijeoResult<OfflineScanGroupAddResult> {
    let sg_name = req.name.trim();
    crate::validate::identifier("name", sg_name)?;
    let requested_rate = resolve_scan_rate_ms(req.scan_mode, req.scan_interval.as_deref(), req.scan_rate_ms)?;

    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let drv_list_path = format!("{io}/DriverList");
    let raw_drv_list = stream(c, &drv_list_path)
        .ok_or_else(|| VijeoError::Refused(format!("target '{target_storage}' has no DriverList")))?;
    let drv_list = DriverListStream::parse(&raw_drv_list)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {drv_list_path}")))?;

    let (drv_name, drv_storage, eq_name, eq_storage, _) = resolve_equipment_in_io(
        c,
        target_storage,
        &io,
        &drv_list,
        req.driver.as_deref(),
        &req.equipment,
    )?;

    let eq_dir = format!("{io}/{drv_storage}/{eq_storage}");
    let dev_list_path = format!("{eq_dir}/DeviceList");
    let raw_dev_list = stream(c, &dev_list_path)
        .ok_or_else(|| VijeoError::Refused(format!("equipment '{eq_name}' has no DeviceList")))?;
    let mut dev_list = DeviceListStream::parse(&raw_dev_list)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dev_list_path}")))?;

    if dev_list.entries.iter().any(|e| e.name.eq_ignore_ascii_case(sg_name)) {
        return Err(VijeoError::invalid(
            "name",
            format!("scan group '{sg_name}' already exists in equipment '{eq_name}'"),
        ));
    }

    let tpl_sg = match req.clone_from.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(src) => Some(
            dev_list
                .entries
                .iter()
                .find(|e| e.name.eq_ignore_ascii_case(src))
                .ok_or_else(|| {
                    let hint = format_suggestions(src, dev_list.entries.iter().map(|e| e.name.as_str()));
                    VijeoError::invalid(
                        "clone_from",
                        format!("template scan group '{src}' does not exist in equipment '{eq_name}'{hint}"),
                    )
                })?,
        ),
        None => dev_list.entries.first(),
    };
    let cloned_from = tpl_sg.map(|e| e.name.clone());

    let mut props = tpl_sg
        .and_then(|e| stream(c, &format!("{eq_dir}/{}/DeviceProperties", e.storage)))
        .and_then(|b| DevicePropertiesStream::parse(&b))
        .unwrap_or(DevicePropertiesStream { version: 4, scan_rate_ms: 250, data_sharing: 0 });
    if let Some(rate) = requested_rate {
        props.scan_rate_ms = rate;
    }

    let raw_ns = stream(c, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal(".SwxCF has no /Services/NameServer".into()))?;
    let mut ns = NameServerTree::parse(&raw_ns)
        .ok_or_else(|| VijeoError::Refused("unrecognized format in /Services/NameServer".into()))?;
    let ns_scan_group_id = ns
        .add_entry(drv_list.ns_scan_group_group, sg_name)
        .map_err(|e| VijeoError::invalid("name", e))?;
    let ns_bytes = ns.encode();
    if parse_name_server(&ns_bytes).is_none() {
        return Err(VijeoError::Internal("NameServer became unreadable after adding scan group".into()));
    }

    let (tagdb_bytes, tagdb_ids) =
        prepare_tagdb_add_scan_groups(c, target_storage, &ns_bytes, &[(ns_scan_group_id, sg_name.to_owned())])?;

    let prefix = infer_sg_storage_prefix(&dev_list.entries);
    let max_existing = dev_list
        .entries
        .iter()
        .filter_map(|e| e.storage.strip_prefix(&prefix)?.parse::<u16>().ok())
        .chain(numbered(c, &eq_dir, &prefix).iter().filter_map(|s| s.strip_prefix(&prefix)?.parse::<u16>().ok()))
        .max()
        .unwrap_or(0);
    let next_num = dev_list.next_scan_group_num.max(max_existing.saturating_add(1)).max(1);
    let sg_storage = format!("{prefix}{next_num}");
    dev_list.next_scan_group_num = next_num
        .checked_add(1)
        .ok_or_else(|| VijeoError::Refused("ScanGroup counter overflow in DeviceList".into()))?;
    dev_list.entries.push(DeviceListEntry {
        name: sg_name.to_owned(),
        storage: sg_storage.clone(),
        flags: 0,
    });
    let dev_list_bytes = dev_list.encode();
    if DeviceListStream::parse(&dev_list_bytes).is_none() {
        return Err(VijeoError::Internal("DeviceList failed round-trip verification after adding scan group".into()));
    }

    let sg_dir = format!("{eq_dir}/{sg_storage}");
    c.create_storage_all(&sg_dir)
        .map_err(|e| VijeoError::Internal(format!("failed to create {sg_dir}: {e}")))?;
    write_stream(c, &format!("{sg_dir}/DeviceProperties"), &props.encode())?;
    write_stream(c, &dev_list_path, &dev_list_bytes)?;
    write_stream(c, "/Services/NameServer", &ns_bytes)?;
    if let Some(tb) = tagdb_bytes {
        write_stream(c, "/Services/TagDatabase", &tb)?;
    }

    Ok(OfflineScanGroupAddResult {
        driver: drv_name,
        driver_storage: drv_storage,
        equipment: eq_name,
        equipment_storage: eq_storage,
        scan_group: ScanGroupConfig {
            name: sg_name.to_owned(),
            storage: sg_storage,
            scan_rate_ms: Some(props.scan_rate_ms),
            data_sharing: Some(props.data_sharing),
        },
        ns_scan_group_id,
        tagdb_scan_group_id: tagdb_ids.into_iter().next(),
        cloned_from,
    })
}

/// Removes an unused scan group from an existing equipment device.
///
/// Refuses if:
/// - the scan group is the last remaining scan group on the equipment, OR
/// - any variable in `/Services/TagDatabase` still references the scan group.
pub fn delete_scan_group_offline(
    c: &mut Cfb,
    target_storage: &str,
    driver_name: Option<&str>,
    equipment_name: &str,
    scan_group_name: &str,
) -> VijeoResult<OfflineScanGroupDeleteResult> {
    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let drv_list_path = format!("{io}/DriverList");
    let raw_drv_list = stream(c, &drv_list_path)
        .ok_or_else(|| VijeoError::Refused(format!("target '{target_storage}' has no DriverList")))?;
    let drv_list = DriverListStream::parse(&raw_drv_list)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {drv_list_path}")))?;

    let (drv_name, drv_storage, eq_name, eq_storage, _) = resolve_equipment_in_io(
        c,
        target_storage,
        &io,
        &drv_list,
        driver_name,
        equipment_name,
    )?;

    let eq_dir = format!("{io}/{drv_storage}/{eq_storage}");
    let dev_list_path = format!("{eq_dir}/DeviceList");
    let raw_dev_list = stream(c, &dev_list_path)
        .ok_or_else(|| VijeoError::Refused(format!("equipment '{eq_name}' has no DeviceList")))?;
    let mut dev_list = DeviceListStream::parse(&raw_dev_list)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dev_list_path}")))?;

    let needle = scan_group_name.trim();
    let idx = dev_list
        .entries
        .iter()
        .position(|e| e.name.eq_ignore_ascii_case(needle))
        .ok_or_else(|| {
            let hint = format_suggestions(needle, dev_list.entries.iter().map(|e| e.name.as_str()));
            VijeoError::invalid(
                "scan_group",
                format!("scan group '{needle}' does not exist in equipment '{eq_name}'{hint}"),
            )
        })?;

    if dev_list.entries.len() <= 1 {
        return Err(VijeoError::Refused(format!(
            "cannot delete scan group '{}': it is the last scan group on equipment '{eq_name}'",
            dev_list.entries[idx].name
        )));
    }

    let sg_entry = dev_list.entries[idx].clone();
    let raw_ns = stream(c, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal(".SwxCF has no /Services/NameServer".into()))?;
    let mut ns = NameServerTree::parse(&raw_ns)
        .ok_or_else(|| VijeoError::Refused("unrecognized format in /Services/NameServer".into()))?;

    let sg_ns_id = ns
        .find_group_mut(drv_list.ns_scan_group_group)
        .and_then(|node| {
            node.entries
                .iter()
                .find(|(_, n)| n.eq_ignore_ascii_case(&sg_entry.name))
                .map(|(id, _)| *id)
        });
    let ns_ids: Vec<u32> = sg_ns_id.into_iter().collect();
    let sg_names = vec![sg_entry.name.clone()];

    // Refuse if any variable still references this scan group.
    check_scan_groups_unused_in_tagdb(
        c,
        target_storage,
        &raw_ns,
        &ns_ids,
        &sg_names,
        &format!("scan group '{}' on equipment '{eq_name}'", sg_entry.name),
    )?;

    let removed_ns = ns
        .remove_entry_by_name(drv_list.ns_scan_group_group, &sg_entry.name)
        .map_err(VijeoError::Refused)?
        .map(|(id, _)| id);
    let ns_bytes = ns.encode();
    if parse_name_server(&ns_bytes).is_none() {
        return Err(VijeoError::Internal("NameServer became unreadable after removing scan group".into()));
    }

    let (tagdb_bytes, removed_tagdb_names) =
        prepare_tagdb_remove_scan_groups(c, target_storage, &ns_bytes, &ns_ids, &sg_names)?;

    dev_list.entries.remove(idx);
    let dev_list_bytes = dev_list.encode();
    if DeviceListStream::parse(&dev_list_bytes).is_none() {
        return Err(VijeoError::Internal("DeviceList failed round-trip verification after removing scan group".into()));
    }

    let sg_dir = format!("{eq_dir}/{}", sg_entry.storage);
    if c.is_storage(&sg_dir) {
        c.remove_storage_all(&sg_dir)
            .map_err(|e| VijeoError::Internal(format!("failed to remove {sg_dir}: {e}")))?;
    }
    write_stream(c, &dev_list_path, &dev_list_bytes)?;
    write_stream(c, "/Services/NameServer", &ns_bytes)?;
    if let Some(tb) = tagdb_bytes {
        write_stream(c, "/Services/TagDatabase", &tb)?;
    }

    Ok(OfflineScanGroupDeleteResult {
        driver: drv_name,
        equipment: eq_name,
        scan_group: sg_entry.name,
        storage: sg_entry.storage,
        removed_ns_id: removed_ns,
        removed_tagdb_names,
    })
}

// ---------- 3. Driver CRUD (add_driver_offline / delete_driver_offline / import_driver_from_vdz) ----------

fn default_true() -> bool {
    true
}

/// Request to add a new built-in verified driver (`modbus_tcp`, `modbus_rtu`, `somachine`)
/// offline with byte-verified default `DriverConfig` and empty `ProtocolList`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineDriverAdd {
    /// Driver family alias or `driver_id` (e.g. `"modbus_tcp"`, `"modbus_rtu"`, `"somachine"`,
    /// `"Schneider_Modbus_PDL_TCP"`, `"Schneider_ModBus_PDL_ModBus_SIO"`, `"Schneider_PDL_OMS_Gateway3"`).
    pub family: String,
    /// Optional driver name (defaults to the family's default name, e.g. `"ModbusRTU01"`).
    #[serde(default)]
    pub name: Option<String>,
    /// Optional `DriverConfig` `Key=Value` overrides (`Some(v)` sets/adds, `None` removes).
    #[serde(default)]
    pub driver_config_overrides: BTreeMap<String, Option<String>>,
}

/// Result of [`add_driver_offline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineDriverAddResult {
    pub driver: String,
    pub manufacturer: String,
    pub driver_id: String,
    pub storage: String,
    pub ns_driver_id: u32,
}

/// Result of [`delete_driver_offline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineDriverDeleteResult {
    pub driver: String,
    pub driver_id: String,
    pub storage: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_equipments: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_scan_groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_scan_group_ns_ids: Vec<u32>,
}

/// Request to import a configured driver (and optionally its equipments & scan groups) from
/// a template `.vdz` / `.SwxCF` into a destination target with fresh CFB storages and NameServer IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineDriverImport {
    /// Source target storage in the template `.vdz` (defaults to the first target).
    #[serde(default)]
    pub source_target_storage: Option<String>,
    /// Name of the driver in the source `.vdz` (case-insensitive; defaults to the sole driver if only 1 exists).
    #[serde(default)]
    pub source_driver: Option<String>,
    /// Optional new name for the imported driver in the destination target.
    #[serde(default)]
    pub new_name: Option<String>,
    /// Whether to also import the driver's equipments and scan groups (default `true`).
    #[serde(default = "default_true")]
    pub include_equipments: bool,
    /// Optional prefix prepended to imported equipment and scan group names to avoid collisions.
    #[serde(default)]
    pub equipment_name_prefix: Option<String>,
    /// Optional `DriverConfig` `Key=Value` overrides applied to the imported driver.
    #[serde(default)]
    pub driver_config_overrides: BTreeMap<String, Option<String>>,
}

impl Default for OfflineDriverImport {
    fn default() -> Self {
        Self {
            source_target_storage: None,
            source_driver: None,
            new_name: None,
            include_equipments: true,
            equipment_name_prefix: None,
            driver_config_overrides: BTreeMap::new(),
        }
    }
}

/// Result of [`import_driver_from_cfb`] / [`import_driver_from_vdz`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineDriverImportResult {
    pub driver: String,
    pub manufacturer: String,
    pub driver_id: String,
    pub storage: String,
    pub ns_driver_id: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imported_equipments: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imported_scan_groups: Vec<String>,
}

/// Adds a new built-in verified communication driver (`modbus_tcp`, `modbus_rtu`, `somachine`)
/// offline to `target_storage`, creating `<io>/Driver<N>/DriverConfig`, `ProtocolList`, updating
/// `<io>/DriverList`, and registering the driver in `/Services/NameServer`.
pub fn add_driver_offline(
    c: &mut Cfb,
    target_storage: &str,
    req: &OfflineDriverAdd,
) -> VijeoResult<OfflineDriverAddResult> {
    let spec = crate::drivers::find_driver_family(&req.family).ok_or_else(|| {
        let supported: Vec<&str> = crate::drivers::builtin_driver_families().iter().map(|f| f.alias).collect();
        VijeoError::invalid(
            "family",
            format!(
                "unsupported built-in driver family '{}' (built-in: {}; for other drivers use import_driver_from_vdz)",
                req.family,
                supported.join(", ")
            ),
        )
    })?;
    let drv_name = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(spec.default_driver_name);
    crate::validate::identifier("name", drv_name)?;

    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let dl_path = format!("{io}/DriverList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("target '{target_storage}' has no DriverList")))?;
    let mut dl = DriverListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dl_path}")))?;

    if dl.entries.iter().any(|d| d.name.eq_ignore_ascii_case(drv_name)) {
        return Err(VijeoError::invalid("name", format!("driver '{drv_name}' already exists in {target_storage}")));
    }

    let mut dcfg_bytes = encode_builtin_driver_config(spec.default_driver_config);
    if !req.driver_config_overrides.is_empty() {
        let (updated, _) = edit_driver_config(&dcfg_bytes, &req.driver_config_overrides)
            .map_err(|e| VijeoError::invalid("driver_config_overrides", e))?;
        dcfg_bytes = updated;
    }

    let raw_ns = stream(c, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal(".SwxCF has no /Services/NameServer".into()))?;
    let mut ns = NameServerTree::parse(&raw_ns)
        .ok_or_else(|| VijeoError::Refused("unrecognized format in /Services/NameServer".into()))?;
    let ns_driver_id = ns
        .add_entry(dl.ns_driver_group, drv_name)
        .map_err(|e| VijeoError::invalid("name", e))?;
    let ns_bytes = ns.encode();
    if parse_name_server(&ns_bytes).is_none() {
        return Err(VijeoError::Internal("NameServer became unreadable after adding driver".into()));
    }

    let max_existing = dl
        .entries
        .iter()
        .filter_map(|e| e.storage.strip_prefix("Driver")?.parse::<u16>().ok())
        .chain(numbered(c, &io, "Driver").iter().filter_map(|s| s.strip_prefix("Driver")?.parse::<u16>().ok()))
        .max()
        .unwrap_or(0);
    let next_num = dl.next_driver_num.max(max_existing.saturating_add(1)).max(1);
    let drv_storage = format!("Driver{next_num}");
    dl.next_driver_num = next_num
        .checked_add(1)
        .ok_or_else(|| VijeoError::Refused("Driver counter overflow in DriverList".into()))?;
    dl.entries.push(DriverListEntry {
        name: drv_name.to_owned(),
        manufacturer: spec.manufacturer.to_owned(),
        driver_id: spec.driver_id.to_owned(),
        storage: drv_storage.clone(),
        flags: 0,
    });
    let dl_bytes = dl.encode();
    if DriverListStream::parse(&dl_bytes).is_none() {
        return Err(VijeoError::Internal("DriverList failed round-trip verification after adding driver".into()));
    }

    let empty_pl = ProtocolListStream { version: 10, next_equipment_num: 1, entries: Vec::new() };
    let drv_dir = format!("{io}/{drv_storage}");
    c.create_storage_all(&drv_dir)
        .map_err(|e| VijeoError::Internal(format!("failed to create {drv_dir}: {e}")))?;
    write_stream(c, &format!("{drv_dir}/DriverConfig"), &dcfg_bytes)?;
    write_stream(c, &format!("{drv_dir}/ProtocolList"), &empty_pl.encode())?;
    write_stream(c, &dl_path, &dl_bytes)?;
    write_stream(c, "/Services/NameServer", &ns_bytes)?;

    Ok(OfflineDriverAddResult {
        driver: drv_name.to_owned(),
        manufacturer: spec.manufacturer.to_owned(),
        driver_id: spec.driver_id.to_owned(),
        storage: drv_storage,
        ns_driver_id,
    })
}

/// Removes a communication driver offline from `target_storage`.
///
/// - When `force` is `false`, refuses if the driver still contains any equipment devices.
/// - Always refuses if any variable in `/Services/TagDatabase` still references any of the
///   driver's equipments or scan groups.
/// - Updates `DriverList`, deletes `<io>/<DriverK>`, removes the driver, its equipments, and
///   its scan groups from `/Services/NameServer`, and removes its scan groups from `/Services/TagDatabase`.
pub fn delete_driver_offline(
    c: &mut Cfb,
    target_storage: &str,
    driver_name: &str,
    force: bool,
) -> VijeoResult<OfflineDriverDeleteResult> {
    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let dl_path = format!("{io}/DriverList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("target '{target_storage}' has no DriverList")))?;
    let mut dl = DriverListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dl_path}")))?;

    let needle = driver_name.trim();
    let drv_idx = dl
        .entries
        .iter()
        .position(|d| d.name.eq_ignore_ascii_case(needle))
        .ok_or_else(|| {
            let hint = format_suggestions(needle, dl.entries.iter().map(|d| d.name.as_str()));
            VijeoError::invalid("driver", format!("driver '{needle}' does not exist in {target_storage}{hint}"))
        })?;
    let drv_entry = dl.entries[drv_idx].clone();
    let dpath = format!("{io}/{}", drv_entry.storage);

    let eq_entries = match stream(c, &format!("{dpath}/ProtocolList")) {
        Some(raw_pl) => ProtocolListStream::parse(&raw_pl)
            .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dpath}/ProtocolList")))?
            .entries,
        None => Vec::new(),
    };

    if !force && !eq_entries.is_empty() {
        let eq_names: Vec<&str> = eq_entries.iter().map(|e| e.name.as_str()).collect();
        return Err(VijeoError::Refused(format!(
            "driver '{}' still has {} equipment item(s) ({}); remove them first or pass force=true",
            drv_entry.name,
            eq_entries.len(),
            eq_names.join(", ")
        )));
    }

    let mut eq_names = Vec::with_capacity(eq_entries.len());
    let mut sg_names = Vec::new();
    let mut tagdb_check_names = Vec::new();
    for eq in &eq_entries {
        eq_names.push(eq.name.clone());
        tagdb_check_names.push(eq.name.clone());
        let dev_path = format!("{dpath}/{}/DeviceList", eq.storage);
        if let Some(raw_dev) = stream(c, &dev_path) {
            let dev = DeviceListStream::parse(&raw_dev)
                .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dev_path}")))?;
            for sg in dev.entries {
                sg_names.push(sg.name.clone());
                tagdb_check_names.push(sg.name);
            }
        }
    }

    let raw_ns = stream(c, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal(".SwxCF has no /Services/NameServer".into()))?;
    let mut ns = NameServerTree::parse(&raw_ns)
        .ok_or_else(|| VijeoError::Refused("unrecognized format in /Services/NameServer".into()))?;

    let mut sg_ns_ids = Vec::new();
    if let Some(sg_node) = ns.find_group_mut(dl.ns_scan_group_group) {
        for sg in &sg_names {
            if let Some((id, _)) = sg_node.entries.iter().find(|(_, n)| n.eq_ignore_ascii_case(sg)) {
                sg_ns_ids.push(*id);
            }
        }
    }

    // Refuse if any variable still references any scan group/equipment under this driver.
    if !eq_names.is_empty() || !sg_names.is_empty() {
        check_scan_groups_unused_in_tagdb(
            c,
            target_storage,
            &raw_ns,
            &sg_ns_ids,
            &tagdb_check_names,
            &format!("driver '{}'", drv_entry.name),
        )?;
    }

    // Mutate NameServer in memory and validate roundtrip before touching CFB.
    ns.remove_entry_by_name(dl.ns_driver_group, &drv_entry.name)
        .map_err(VijeoError::Refused)?;
    for eq in &eq_names {
        ns.remove_entry_by_name(dl.ns_equipment_group, eq)
            .map_err(VijeoError::Refused)?;
    }
    let mut removed_scan_group_ns_ids = Vec::new();
    for sg in &sg_names {
        if let Some((id, _)) = ns.remove_entry_by_name(dl.ns_scan_group_group, sg).map_err(VijeoError::Refused)? {
            removed_scan_group_ns_ids.push(id);
        }
    }
    let ns_bytes = ns.encode();
    if parse_name_server(&ns_bytes).is_none() {
        return Err(VijeoError::Internal("NameServer became unreadable after removing driver".into()));
    }

    let (tagdb_bytes, _) = if !sg_ns_ids.is_empty() || !tagdb_check_names.is_empty() {
        prepare_tagdb_remove_scan_groups(c, target_storage, &ns_bytes, &sg_ns_ids, &tagdb_check_names)?
    } else {
        (None, Vec::new())
    };

    dl.entries.remove(drv_idx);
    let dl_bytes = dl.encode();
    if DriverListStream::parse(&dl_bytes).is_none() {
        return Err(VijeoError::Internal("DriverList failed round-trip verification after removing driver".into()));
    }

    if c.is_storage(&dpath) {
        c.remove_storage_all(&dpath)
            .map_err(|e| VijeoError::Internal(format!("failed to remove {dpath}: {e}")))?;
    }
    write_stream(c, &dl_path, &dl_bytes)?;
    write_stream(c, "/Services/NameServer", &ns_bytes)?;
    if let Some(tb) = tagdb_bytes {
        write_stream(c, "/Services/TagDatabase", &tb)?;
    }

    Ok(OfflineDriverDeleteResult {
        driver: drv_entry.name,
        driver_id: drv_entry.driver_id,
        storage: drv_entry.storage,
        removed_equipments: eq_names,
        removed_scan_groups: sg_names,
        removed_scan_group_ns_ids,
    })
}

/// Imports a configured driver (and optionally its equipments & scan groups) from an open source
/// `.SwxCF` (`src`) into `dst` (`dst_target_storage`) with fresh CFB storages, fresh `/Services/NameServer`
/// IDs, and synced `/Services/TagDatabase` block `4010` entries.
pub fn import_driver_from_cfb(
    dst: &mut Cfb,
    dst_target_storage: &str,
    src: &mut Cfb,
    req: &OfflineDriverImport,
) -> VijeoResult<OfflineDriverImportResult> {
    let src_targets = target_storages(src);
    let src_target_storage = match req.source_target_storage.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(ts) => {
            if !src_targets.iter().any(|s| s == ts) {
                return Err(VijeoError::invalid(
                    "source_target_storage",
                    format!("source target storage '{ts}' not found (available: {})", src_targets.join(", ")),
                ));
            }
            ts.to_owned()
        }
        None => src_targets
            .into_iter()
            .next()
            .ok_or_else(|| VijeoError::Refused("source .vdz contains no targets".into()))?,
    };

    let src_io = io_path(src, &format!("/Targets/{src_target_storage}"));
    let src_dl_path = format!("{src_io}/DriverList");
    let raw_src_dl = stream(src, &src_dl_path)
        .ok_or_else(|| VijeoError::Refused(format!("source target '{src_target_storage}' has no DriverList")))?;
    let src_dl = DriverListStream::parse(&raw_src_dl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in source {src_dl_path}")))?;

    let src_drv = match req.source_driver.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => src_dl
            .entries
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| {
                let hint = format_suggestions(name, src_dl.entries.iter().map(|d| d.name.as_str()));
                VijeoError::invalid(
                    "source_driver",
                    format!("driver '{name}' does not exist in source target '{src_target_storage}'{hint}"),
                )
            })?
            .clone(),
        None => match src_dl.entries.len() {
            1 => src_dl.entries[0].clone(),
            0 => return Err(VijeoError::Refused("source target has no configured drivers to import".into())),
            n => {
                let names: Vec<&str> = src_dl.entries.iter().map(|d| d.name.as_str()).collect();
                return Err(VijeoError::invalid(
                    "source_driver",
                    format!("source target has {n} drivers ({}); specify source_driver", names.join(", ")),
                ));
            }
        },
    };

    let new_drv_name = req
        .new_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&src_drv.name);
    crate::validate::identifier("new_name", new_drv_name)?;

    let src_dpath = format!("{src_io}/{}", src_drv.storage);
    let mut dcfg_bytes = stream(src, &format!("{src_dpath}/DriverConfig"))
        .ok_or_else(|| VijeoError::Refused(format!("source driver '{}' has no DriverConfig", src_drv.name)))?;
    if !req.driver_config_overrides.is_empty() {
        let (updated, _) = edit_driver_config(&dcfg_bytes, &req.driver_config_overrides)
            .map_err(|e| VijeoError::invalid("driver_config_overrides", e))?;
        dcfg_bytes = updated;
    }

    // Collect source equipments + scan groups into memory before touching destination.
    struct ClonedSg {
        name: String,
        storage: String,
        props_bytes: Vec<u8>,
    }
    struct ClonedEq {
        name: String,
        protocol_id: String,
        storage: String,
        pcfg_bytes: Vec<u8>,
        dev_list_ver: u32,
        scan_groups: Vec<ClonedSg>,
    }

    let prefix = req.equipment_name_prefix.as_deref().map(str::trim).unwrap_or("");
    let mut cloned_eqs: Vec<ClonedEq> = Vec::new();
    if req.include_equipments {
        if let Some(raw_src_pl) = stream(src, &format!("{src_dpath}/ProtocolList")) {
            let src_pl = ProtocolListStream::parse(&raw_src_pl)
                .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in source {src_dpath}/ProtocolList")))?;
            for (eq_idx, eq) in src_pl.entries.iter().enumerate() {
                let new_eq_name = format!("{prefix}{}", eq.name);
                crate::validate::identifier("equipment", &new_eq_name)?;
                let src_epath = format!("{src_dpath}/{}", eq.storage);
                let pcfg_bytes = stream(src, &format!("{src_epath}/ProtocolConfig")).ok_or_else(|| {
                    VijeoError::Refused(format!("source equipment '{}' has no ProtocolConfig", eq.name))
                })?;
                let mut scan_groups = Vec::new();
                let mut dev_list_ver = 8u32;
                if let Some(raw_dev) = stream(src, &format!("{src_epath}/DeviceList")) {
                    let dev = DeviceListStream::parse(&raw_dev).ok_or_else(|| {
                        VijeoError::Refused(format!("unrecognized binary format in source {src_epath}/DeviceList"))
                    })?;
                    dev_list_ver = dev.version;
                    for (sg_idx, sg) in dev.entries.iter().enumerate() {
                        let new_sg_name = format!("{prefix}{}", sg.name);
                        crate::validate::identifier("scan_group", &new_sg_name)?;
                        let props_bytes = stream(src, &format!("{src_epath}/{}/DeviceProperties", sg.storage))
                            .unwrap_or_else(|| {
                                DevicePropertiesStream { version: 4, scan_rate_ms: 250, data_sharing: 0 }.encode()
                            });
                        scan_groups.push(ClonedSg {
                            name: new_sg_name,
                            storage: format!("ScanGroup{}", sg_idx + 1),
                            props_bytes,
                        });
                    }
                }
                if scan_groups.is_empty() {
                    scan_groups.push(ClonedSg {
                        name: format!("{new_eq_name}SG01"),
                        storage: "ScanGroup1".to_owned(),
                        props_bytes: DevicePropertiesStream { version: 4, scan_rate_ms: 250, data_sharing: 0 }.encode(),
                    });
                }
                cloned_eqs.push(ClonedEq {
                    name: new_eq_name,
                    protocol_id: eq.protocol_id.clone(),
                    storage: format!("Equipment{}", eq_idx + 1),
                    pcfg_bytes,
                    dev_list_ver,
                    scan_groups,
                });
            }
        }
    }

    // Open destination DriverList & NameServer and validate everything before writing.
    let dst_io = io_path(dst, &format!("/Targets/{dst_target_storage}"));
    let dst_dl_path = format!("{dst_io}/DriverList");
    let raw_dst_dl = stream(dst, &dst_dl_path)
        .ok_or_else(|| VijeoError::Refused(format!("destination target '{dst_target_storage}' has no DriverList")))?;
    let mut dst_dl = DriverListStream::parse(&raw_dst_dl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dst_dl_path}")))?;

    if dst_dl.entries.iter().any(|d| d.name.eq_ignore_ascii_case(new_drv_name)) {
        return Err(VijeoError::invalid(
            "new_name",
            format!("driver '{new_drv_name}' already exists in {dst_target_storage}"),
        ));
    }

    let raw_dst_ns = stream(dst, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("destination .SwxCF has no /Services/NameServer".into()))?;
    let mut dst_ns = NameServerTree::parse(&raw_dst_ns)
        .ok_or_else(|| VijeoError::Refused("unrecognized format in destination /Services/NameServer".into()))?;

    let ns_driver_id = dst_ns
        .add_entry(dst_dl.ns_driver_group, new_drv_name)
        .map_err(|e| VijeoError::invalid("new_name", e))?;

    let mut imported_equipments = Vec::with_capacity(cloned_eqs.len());
    let mut imported_scan_groups = Vec::new();
    let mut tagdb_sg_adds: Vec<(u32, String)> = Vec::new();

    for eq in &cloned_eqs {
        dst_ns
            .add_entry(dst_dl.ns_equipment_group, &eq.name)
            .map_err(|e| VijeoError::invalid("equipment", e))?;
        imported_equipments.push(eq.name.clone());
        let single_sg = eq.scan_groups.len() == 1;
        for sg in &eq.scan_groups {
            let sg_ns_id = dst_ns
                .add_entry(dst_dl.ns_scan_group_group, &sg.name)
                .map_err(|e| VijeoError::invalid("scan_group", e))?;
            imported_scan_groups.push(sg.name.clone());
            let tagdb_name = if single_sg { eq.name.clone() } else { sg.name.clone() };
            tagdb_sg_adds.push((sg_ns_id, tagdb_name));
        }
    }

    let dst_ns_bytes = dst_ns.encode();
    if parse_name_server(&dst_ns_bytes).is_none() {
        return Err(VijeoError::Internal("NameServer became unreadable after importing driver".into()));
    }

    let (tagdb_bytes, _) =
        prepare_tagdb_add_scan_groups(dst, dst_target_storage, &dst_ns_bytes, &tagdb_sg_adds)?;

    let max_existing = dst_dl
        .entries
        .iter()
        .filter_map(|e| e.storage.strip_prefix("Driver")?.parse::<u16>().ok())
        .chain(numbered(dst, &dst_io, "Driver").iter().filter_map(|s| s.strip_prefix("Driver")?.parse::<u16>().ok()))
        .max()
        .unwrap_or(0);
    let next_drv_num = dst_dl.next_driver_num.max(max_existing.saturating_add(1)).max(1);
    let drv_storage = format!("Driver{next_drv_num}");
    dst_dl.next_driver_num = next_drv_num
        .checked_add(1)
        .ok_or_else(|| VijeoError::Refused("Driver counter overflow in DriverList".into()))?;
    dst_dl.entries.push(DriverListEntry {
        name: new_drv_name.to_owned(),
        manufacturer: src_drv.manufacturer.clone(),
        driver_id: src_drv.driver_id.clone(),
        storage: drv_storage.clone(),
        flags: 0,
    });
    let dst_dl_bytes = dst_dl.encode();
    if DriverListStream::parse(&dst_dl_bytes).is_none() {
        return Err(VijeoError::Internal("DriverList failed round-trip verification after importing driver".into()));
    }

    // Build ProtocolList and write all storages/streams.
    let dst_drv_dir = format!("{dst_io}/{drv_storage}");
    dst.create_storage_all(&dst_drv_dir)
        .map_err(|e| VijeoError::Internal(format!("failed to create {dst_drv_dir}: {e}")))?;

    let mut dst_pl = ProtocolListStream {
        version: 10,
        next_equipment_num: (cloned_eqs.len() as u16).saturating_add(1).max(1),
        entries: Vec::with_capacity(cloned_eqs.len()),
    };
    for eq in &cloned_eqs {
        dst_pl.entries.push(ProtocolListEntry {
            name: eq.name.clone(),
            protocol_id: eq.protocol_id.clone(),
            storage: eq.storage.clone(),
            flags: 0,
        });
        let dst_eq_dir = format!("{dst_drv_dir}/{}", eq.storage);
        let mut dev_entries = Vec::with_capacity(eq.scan_groups.len());
        for sg in &eq.scan_groups {
            let dst_sg_dir = format!("{dst_eq_dir}/{}", sg.storage);
            dst.create_storage_all(&dst_sg_dir)
                .map_err(|e| VijeoError::Internal(format!("failed to create {dst_sg_dir}: {e}")))?;
            write_stream(dst, &format!("{dst_sg_dir}/DeviceProperties"), &sg.props_bytes)?;
            dev_entries.push(DeviceListEntry {
                name: sg.name.clone(),
                storage: sg.storage.clone(),
                flags: 0,
            });
        }
        let dev_list = DeviceListStream {
            version: eq.dev_list_ver,
            next_scan_group_num: (eq.scan_groups.len() as u16).saturating_add(1).max(2),
            dialog_table: None,
            entries: dev_entries,
        };
        write_stream(dst, &format!("{dst_eq_dir}/ProtocolConfig"), &eq.pcfg_bytes)?;
        write_stream(dst, &format!("{dst_eq_dir}/DeviceList"), &dev_list.encode())?;
    }

    write_stream(dst, &format!("{dst_drv_dir}/DriverConfig"), &dcfg_bytes)?;
    write_stream(dst, &format!("{dst_drv_dir}/ProtocolList"), &dst_pl.encode())?;
    write_stream(dst, &dst_dl_path, &dst_dl_bytes)?;
    write_stream(dst, "/Services/NameServer", &dst_ns_bytes)?;
    if let Some(tb) = tagdb_bytes {
        write_stream(dst, "/Services/TagDatabase", &tb)?;
    }

    Ok(OfflineDriverImportResult {
        driver: new_drv_name.to_owned(),
        manufacturer: src_drv.manufacturer,
        driver_id: src_drv.driver_id,
        storage: drv_storage,
        ns_driver_id,
        imported_equipments,
        imported_scan_groups,
    })
}

/// Imports a configured driver from another `.vdz` archive on disk into `dst` (`dst_target_storage`).
pub fn import_driver_from_vdz(
    dst: &mut Cfb,
    dst_target_storage: &str,
    src_vdz_path: &Path,
    req: &OfflineDriverImport,
) -> VijeoResult<OfflineDriverImportResult> {
    let mut src = super::open_vdz(src_vdz_path)?;
    import_driver_from_cfb(dst, dst_target_storage, &mut src, req)
}

// ---------- 4. PLC Dialog Table (read_plc_dialog_table / edit_plc_dialog_table) ----------

/// Clock time encoding format in `CDialogTableInfo` (`TISIOManagers.dll` `g_timeSetMap` @ `0x63843fc4`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum DialogTimeFormat {
    /// Binary / hexadecimal (`0`).
    #[default]
    Hex,
    /// Binary-coded decimal (`1`).
    Bcd,
}

impl DialogTimeFormat {
    pub fn from_raw(raw: u16) -> Option<Self> {
        match raw {
            0 => Some(Self::Hex),
            1 => Some(Self::Bcd),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u16 {
        match self {
            Self::Hex => 0,
            Self::Bcd => 1,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hex => "HEX",
            Self::Bcd => "BCD",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_uppercase().as_str() {
            "HEX" | "0" => Ok(Self::Hex),
            "BCD" | "1" => Ok(Self::Bcd),
            other => Err(format!("invalid DialogTable time format '{other}' (expected HEX or BCD)")),
        }
    }
}

/// Complete table of all 35 Vijeo-Designer 6.3 PLC Dialog Table functions:
/// `(id, canonical_name, direction, default_words)`.
/// Verified against `TISIOManagers.dll` `g_DTFunctionTypeMap` (`0x63843fd8`) and `DAT_6381b010` / `DAT_6381ebc8`.
const DIALOG_TABLE_FUNCTIONS: &[(u32, &str, &str, u16)] = &[
    (1, "SysFunctionKey", "hmi_to_plc", 1),
    (2, "SysKey", "hmi_to_plc", 1),
    (3, "NumKey", "hmi_to_plc", 1),
    (4, "CommCtrl", "hmi_to_plc", 1),
    (5, "SetPLCClock", "hmi_to_plc", 4),
    (6, "DisPageNum", "hmi_to_plc", 1),
    (7, "LastInputNum", "hmi_to_plc", 1),
    (8, "AlarmAckNum", "hmi_to_plc", 1),
    (9, "GrpAlarmAck", "hmi_to_plc", 1),
    (10, "Report", "hmi_to_plc", 1),
    (11, "LogFileRate", "hmi_to_plc", 1),
    (12, "GraphSplotting", "hmi_to_plc", 1),
    (13, "AppCheckSum", "hmi_to_plc", 1),
    (14, "AdvStateTerminal", "hmi_to_plc", 1),
    (15, "NumRecipeTransferred", "hmi_to_plc", 2),
    (16, "NumPageProcessed", "bidirectional", 1),
    (17, "FieldNumTobeEntered", "bidirectional", 1),
    (18, "PrintCommand", "bidirectional", 1),
    (19, "RecipeTobeTransferred", "bidirectional", 2),
    (20, "ActivatingGraphPlotting", "plc_to_hmi", 1),
    (21, "TableWriteauthorize", "plc_to_hmi", 1),
    (22, "RecipeTransferNotAllowed", "plc_to_hmi", 1),
    (23, "AdvancedFunc", "plc_to_hmi", 1),
    (24, "StaticFuncKLEDsLight", "plc_to_hmi", 1),
    (25, "StaticFuncKLEDsFlash", "plc_to_hmi", 1),
    (26, "DynamicFuncKLEDsLight", "plc_to_hmi", 1),
    (27, "DynamicFuncKLEDsFlash", "plc_to_hmi", 1),
    (28, "StaticFuncKLock", "plc_to_hmi", 1),
    (29, "SysKeyLocking", "plc_to_hmi", 1),
    (30, "NumKeyLocking", "plc_to_hmi", 1),
    (31, "LangOfTerminal", "plc_to_hmi", 1),
    (32, "AlarmTable", "plc_to_hmi", 32),
    (33, "SetTerminalLock", "plc_to_hmi", 4),
    (34, "SetTerminalLockOffset", "plc_to_hmi", 1),
    (35, "FreeFormatPrintable", "plc_to_hmi", 40),
];

/// Returns all 35 PLC Dialog Table function definitions `(id, canonical_name, direction, default_words)`.
pub fn all_dialog_table_functions() -> &'static [(u32, &'static str, &'static str, u16)] {
    DIALOG_TABLE_FUNCTIONS
}

/// Returns the canonical Vijeo-Designer 6.3 name for a PLC Dialog Table function ID (`1..=35`).
pub fn dialog_table_function_name(id: u32) -> Option<&'static str> {
    DIALOG_TABLE_FUNCTIONS
        .iter()
        .find(|&&(fid, ..)| fid == id)
        .map(|&(_, name, ..)| name)
}

/// Parses a PLC Dialog Table function by canonical name, XML alias (`CommunicationControl`),
/// friendly alias (`PanelChange`, `SetTerminalClock`, `DisplayedPanelNumber`, etc.), or numeric ID (`1..=35`).
pub fn parse_dialog_table_function(name_or_id: &str) -> Result<u32, String> {
    let trimmed = name_or_id.trim();
    if let Ok(id) = trimmed.parse::<u32>() {
        if (1..=35).contains(&id) {
            return Ok(id);
        }
        return Err(format!("DialogTable function ID {id} out of range (expected 1..=35)"));
    }
    let norm = trimmed.to_ascii_lowercase().replace(['_', '-', ' '], "");
    if let Some(&(id, ..)) = DIALOG_TABLE_FUNCTIONS
        .iter()
        .find(|&&(_, name, ..)| name.to_ascii_lowercase() == norm)
    {
        return Ok(id);
    }
    match norm.as_str() {
        "communicationcontrol" => Ok(4),
        "setplcrtc" | "plcclock" => Ok(5),
        "displayedpanelnumber" | "currentpanel" | "currentpanelnumber" => Ok(6),
        "panelchange" | "changepanel" | "requestpanelnumber" | "requestpanel" => Ok(16),
        "setterminalclock" | "sethmiclock" | "hmirtc" | "rtc" => Ok(33),
        "setterminalclockoffset" | "sethmiclockoffset" => Ok(34),
        "languageofterminal" | "language" => Ok(31),
        _ => Err(format!(
            "unknown DialogTable function '{trimmed}' (use ID 1..=35 or canonical names like DisPageNum, NumPageProcessed, SetPLCClock, SetTerminalLock, AlarmTable)"
        )),
    }
}

/// Computes `read_address` (first PLC->HMI or bidirectional word address) matching `TISIOManagers.dll` `FUN_637fcecf`.
fn compute_dialog_table_read_address(start_address: &str, functions: &[u32]) -> String {
    let start = start_address.trim();
    if start.is_empty() {
        return String::new();
    }
    let mut hmi_to_plc_words: u64 = 0;
    let mut found_read = false;
    for &fid in functions {
        if let Some(&(_, _, dir, words)) = DIALOG_TABLE_FUNCTIONS.iter().find(|&&(id, ..)| id == fid) {
            if dir == "hmi_to_plc" {
                hmi_to_plc_words += u64::from(words);
            } else {
                found_read = true;
                break;
            }
        }
    }
    if !found_read {
        return String::new();
    }
    if hmi_to_plc_words == 0 {
        return start.to_owned();
    }
    // Advance trailing decimal digits (e.g. `%MW100` + 2 -> `%MW102`, `400001` + 1 -> `400002`).
    let digit_start = start
        .rfind(|c: char| !c.is_ascii_digit())
        .map(|i| i + 1)
        .unwrap_or(0);
    if digit_start < start.len() {
        let prefix = &start[..digit_start];
        let num_str = &start[digit_start..];
        if let Ok(base_num) = num_str.parse::<u64>() {
            if let Some(next_num) = base_num.checked_add(hmi_to_plc_words) {
                return if num_str.starts_with('0') && num_str.len() > 1 {
                    format!("{prefix}{next_num:0width$}", width = num_str.len())
                } else {
                    format!("{prefix}{next_num}")
                };
            }
        }
    }
    String::new()
}

/// Decoded PLC Dialog Table configuration for an equipment device (`DeviceList` stream).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlcDialogTableConfig {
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
    pub plc_time_format: DialogTimeFormat,
    pub hmi_time_format: DialogTimeFormat,
    /// Enabled function IDs (`1..=35`, sorted ascending).
    pub function_ids: Vec<u32>,
    /// Canonical names of enabled functions (1:1 with `function_ids`).
    pub functions: Vec<String>,
    pub alarm_table_size: i16,
    pub free_format_print_table_size: i16,
}

impl PlcDialogTableConfig {
    fn from_device_list(
        driver: String,
        driver_storage: String,
        equipment: String,
        equipment_storage: String,
        dt: Option<&DialogTableBinary>,
    ) -> Self {
        match dt {
            Some(dt) => {
                let functions = dt
                    .functions
                    .iter()
                    .map(|&id| {
                        dialog_table_function_name(id)
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("Function#{id}"))
                    })
                    .collect();
                Self {
                    driver,
                    driver_storage,
                    equipment,
                    equipment_storage,
                    enabled: true,
                    start_address: dt.start_address.clone(),
                    read_address: dt.read_address.clone(),
                    cycle_time_ms: dt.cycle_time_ms,
                    alarm_group_id: dt.alarm_group_id,
                    alarm_group_name: dt.alarm_group_name.clone(),
                    plc_time_format: DialogTimeFormat::from_raw(dt.plc_time_format).unwrap_or(DialogTimeFormat::Hex),
                    hmi_time_format: DialogTimeFormat::from_raw(dt.hmi_time_format).unwrap_or(DialogTimeFormat::Hex),
                    function_ids: dt.functions.clone(),
                    functions,
                    alarm_table_size: dt.alarm_table_size,
                    free_format_print_table_size: dt.free_format_print_table_size,
                }
            }
            None => Self {
                driver,
                driver_storage,
                equipment,
                equipment_storage,
                enabled: false,
                start_address: String::new(),
                read_address: String::new(),
                cycle_time_ms: 1000,
                alarm_group_id: u32::MAX,
                alarm_group_name: String::new(),
                plc_time_format: DialogTimeFormat::Hex,
                hmi_time_format: DialogTimeFormat::Hex,
                function_ids: Vec::new(),
                functions: Vec::new(),
                alarm_table_size: 1,
                free_format_print_table_size: 20,
            },
        }
    }
}

/// Requested edits to an equipment's PLC Dialog Table (`DeviceList` stream).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlcDialogTableChanges {
    /// Enable or disable the PLC Dialog Table on this equipment.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// PLC start address (e.g. `"%MW100"`, `"400001"`). Required when enabling if not already set.
    #[serde(default)]
    pub start_address: Option<String>,
    /// Optional explicit read address override (otherwise auto-computed from `start_address` and `functions`).
    #[serde(default)]
    pub read_address: Option<String>,
    /// Polling cycle time in milliseconds (`100..=65535`, default `1000`).
    #[serde(default)]
    pub cycle_time_ms: Option<u32>,
    /// Alarm group name for `AlarmTable` / `GrpAlarmAck` (`""` clears it).
    #[serde(default)]
    pub alarm_group_name: Option<String>,
    /// Explicit alarm group ID override (`0xFFFFFFFF` = None).
    #[serde(default)]
    pub alarm_group_id: Option<u32>,
    /// PLC clock time format (`HEX` or `BCD`).
    #[serde(default)]
    pub plc_time_format: Option<DialogTimeFormat>,
    /// HMI clock time format (`HEX` or `BCD`).
    #[serde(default)]
    pub hmi_time_format: Option<DialogTimeFormat>,
    /// Replace the full list of enabled functions (names or IDs `1..=35`).
    #[serde(default)]
    pub functions: Option<Vec<String>>,
    /// Add functions to the current enabled set (applied only when `functions` is `None`).
    #[serde(default)]
    pub add_functions: Vec<String>,
    /// Remove functions from the current enabled set (applied only when `functions` is `None`).
    #[serde(default)]
    pub remove_functions: Vec<String>,
    /// Alarm table word size (`1..=1000`, default `1`).
    #[serde(default)]
    pub alarm_table_size: Option<i16>,
    /// Free-format print table word size (`1..=1000`, default `20`).
    #[serde(default)]
    pub free_format_print_table_size: Option<i16>,
}

/// Reads the PLC Dialog Table configuration of a single equipment device in `target_storage`.
pub fn read_plc_dialog_table(
    c: &mut Cfb,
    target_storage: &str,
    driver_name: Option<&str>,
    equipment_name: &str,
) -> VijeoResult<PlcDialogTableConfig> {
    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let dl_path = format!("{io}/DriverList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("target '{target_storage}' has no DriverList")))?;
    let drv_list = DriverListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dl_path}")))?;

    let (drv_name, drv_storage, eq_name, eq_storage, _) =
        resolve_equipment_in_io(c, target_storage, &io, &drv_list, driver_name, equipment_name)?;

    let dev_path = format!("{io}/{drv_storage}/{eq_storage}/DeviceList");
    let raw_dev = stream(c, &dev_path)
        .ok_or_else(|| VijeoError::Refused(format!("equipment '{eq_name}' has no DeviceList")))?;
    let dev = DeviceListStream::parse(&raw_dev)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dev_path}")))?;

    Ok(PlcDialogTableConfig::from_device_list(
        drv_name,
        drv_storage,
        eq_name,
        eq_storage,
        dev.dialog_table.as_ref(),
    ))
}

/// Lists the PLC Dialog Table configuration of every equipment device in `target_storage`.
pub fn list_plc_dialog_tables(c: &mut Cfb, target_storage: &str) -> VijeoResult<Vec<PlcDialogTableConfig>> {
    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let dl_path = format!("{io}/DriverList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("target '{target_storage}' has no DriverList")))?;
    let drv_list = DriverListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dl_path}")))?;

    let mut out = Vec::new();
    for drv in &drv_list.entries {
        let pl_path = format!("{io}/{}/ProtocolList", drv.storage);
        let Some(raw_pl) = stream(c, &pl_path) else { continue };
        let Some(pl) = ProtocolListStream::parse(&raw_pl) else { continue };
        for eq in &pl.entries {
            let dev_path = format!("{io}/{}/{}/DeviceList", drv.storage, eq.storage);
            let Some(raw_dev) = stream(c, &dev_path) else { continue };
            let Some(dev) = DeviceListStream::parse(&raw_dev) else { continue };
            out.push(PlcDialogTableConfig::from_device_list(
                drv.name.clone(),
                drv.storage.clone(),
                eq.name.clone(),
                eq.storage.clone(),
                dev.dialog_table.as_ref(),
            ));
        }
    }
    Ok(out)
}

/// Edits the PLC Dialog Table of an equipment device in `<io>/<DriverK>/<EquipmentJ>/DeviceList`,
/// verifying binary round-trip integrity before writing.
pub fn edit_plc_dialog_table(
    c: &mut Cfb,
    target_storage: &str,
    driver_name: Option<&str>,
    equipment_name: &str,
    changes: &PlcDialogTableChanges,
) -> VijeoResult<(PlcDialogTableConfig, Vec<ConfigChange>)> {
    if changes.enabled.is_none()
        && changes.start_address.is_none()
        && changes.read_address.is_none()
        && changes.cycle_time_ms.is_none()
        && changes.alarm_group_name.is_none()
        && changes.alarm_group_id.is_none()
        && changes.plc_time_format.is_none()
        && changes.hmi_time_format.is_none()
        && changes.functions.is_none()
        && changes.add_functions.is_empty()
        && changes.remove_functions.is_empty()
        && changes.alarm_table_size.is_none()
        && changes.free_format_print_table_size.is_none()
    {
        return Err(VijeoError::invalid("changes", "no PLC Dialog Table changes specified"));
    }

    if let Some(ms) = changes.cycle_time_ms {
        if !(100..=65535).contains(&ms) {
            return Err(VijeoError::invalid(
                "cycle_time_ms",
                format!("cycle_time_ms {ms} out of range (expected 100..=65535)"),
            ));
        }
    }
    if let Some(sz) = changes.alarm_table_size {
        if !(1..=1000).contains(&sz) {
            return Err(VijeoError::invalid(
                "alarm_table_size",
                format!("alarm_table_size {sz} out of range (expected 1..=1000)"),
            ));
        }
    }
    if let Some(sz) = changes.free_format_print_table_size {
        if !(1..=1000).contains(&sz) {
            return Err(VijeoError::invalid(
                "free_format_print_table_size",
                format!("free_format_print_table_size {sz} out of range (expected 1..=1000)"),
            ));
        }
    }

    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let dl_path = format!("{io}/DriverList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("target '{target_storage}' has no DriverList")))?;
    let drv_list = DriverListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dl_path}")))?;

    let (drv_name, drv_storage, eq_name, eq_storage, _) =
        resolve_equipment_in_io(c, target_storage, &io, &drv_list, driver_name, equipment_name)?;

    let dev_path = format!("{io}/{drv_storage}/{eq_storage}/DeviceList");
    let raw_dev = stream(c, &dev_path)
        .ok_or_else(|| VijeoError::Refused(format!("equipment '{eq_name}' has no DeviceList")))?;
    let mut dev = DeviceListStream::parse(&raw_dev)
        .ok_or_else(|| VijeoError::Refused(format!("unrecognized binary format in {dev_path}")))?;

    let before_cfg = PlcDialogTableConfig::from_device_list(
        drv_name.clone(),
        drv_storage.clone(),
        eq_name.clone(),
        eq_storage.clone(),
        dev.dialog_table.as_ref(),
    );

    let target_enabled = changes.enabled.unwrap_or(before_cfg.enabled);
    let mut out_changes = Vec::new();
    let item = format!("{drv_name}/{eq_name}/DialogTable");

    if !target_enabled {
        if dev.dialog_table.is_some() {
            dev.dialog_table = None;
            out_changes.push(ConfigChange {
                item,
                field: "enabled".into(),
                before: Some("true".into()),
                after: "false".into(),
            });
        }
    } else {
        let mut dt = dev.dialog_table.clone().unwrap_or_default();
        if !before_cfg.enabled {
            out_changes.push(ConfigChange {
                item: item.clone(),
                field: "enabled".into(),
                before: Some("false".into()),
                after: "true".into(),
            });
        }

        let mut addr_or_funcs_changed = false;
        if let Some(addr) = &changes.start_address {
            let trimmed = addr.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                return Err(VijeoError::invalid("start_address", "start_address cannot be empty"));
            }
            if dt.start_address != trimmed {
                out_changes.push(ConfigChange {
                    item: item.clone(),
                    field: "start_address".into(),
                    before: Some(dt.start_address.clone()),
                    after: trimmed.to_owned(),
                });
                dt.start_address = trimmed.to_owned();
                addr_or_funcs_changed = true;
            }
        }
        if dt.start_address.is_empty() {
            return Err(VijeoError::invalid(
                "start_address",
                "start_address is required when enabling the PLC Dialog Table (e.g. '%MW0' or '400001')",
            ));
        }

        if let Some(ms) = changes.cycle_time_ms {
            if dt.cycle_time_ms != ms {
                out_changes.push(ConfigChange {
                    item: item.clone(),
                    field: "cycle_time_ms".into(),
                    before: Some(dt.cycle_time_ms.to_string()),
                    after: ms.to_string(),
                });
                dt.cycle_time_ms = ms;
            }
        }
        if let Some(ag_name) = &changes.alarm_group_name {
            let trimmed = ag_name.trim();
            if dt.alarm_group_name != trimmed {
                out_changes.push(ConfigChange {
                    item: item.clone(),
                    field: "alarm_group_name".into(),
                    before: Some(dt.alarm_group_name.clone()),
                    after: trimmed.to_owned(),
                });
                dt.alarm_group_name = trimmed.to_owned();
                if changes.alarm_group_id.is_none() {
                    // Vijeo resolves AlarmGroup ID from name when set to 0xFFFFFFFF (matches XML import).
                    dt.alarm_group_id = u32::MAX;
                }
            }
        }
        if let Some(ag_id) = changes.alarm_group_id {
            if dt.alarm_group_id != ag_id {
                out_changes.push(ConfigChange {
                    item: item.clone(),
                    field: "alarm_group_id".into(),
                    before: Some(dt.alarm_group_id.to_string()),
                    after: ag_id.to_string(),
                });
                dt.alarm_group_id = ag_id;
            }
        }
        if let Some(fmt) = changes.plc_time_format {
            let raw = fmt.to_raw();
            if dt.plc_time_format != raw {
                out_changes.push(ConfigChange {
                    item: item.clone(),
                    field: "plc_time_format".into(),
                    before: Some(DialogTimeFormat::from_raw(dt.plc_time_format).unwrap_or_default().as_str().into()),
                    after: fmt.as_str().into(),
                });
                dt.plc_time_format = raw;
            }
        }
        if let Some(fmt) = changes.hmi_time_format {
            let raw = fmt.to_raw();
            if dt.hmi_time_format != raw {
                out_changes.push(ConfigChange {
                    item: item.clone(),
                    field: "hmi_time_format".into(),
                    before: Some(DialogTimeFormat::from_raw(dt.hmi_time_format).unwrap_or_default().as_str().into()),
                    after: fmt.as_str().into(),
                });
                dt.hmi_time_format = raw;
            }
        }

        let mut next_funcs: std::collections::BTreeSet<u32> = dt.functions.iter().copied().collect();
        if let Some(replace) = &changes.functions {
            next_funcs.clear();
            for f in replace {
                let id = parse_dialog_table_function(f).map_err(|e| VijeoError::invalid("functions", e))?;
                next_funcs.insert(id);
            }
        } else {
            for f in &changes.add_functions {
                let id = parse_dialog_table_function(f).map_err(|e| VijeoError::invalid("add_functions", e))?;
                next_funcs.insert(id);
            }
            for f in &changes.remove_functions {
                let id = parse_dialog_table_function(f).map_err(|e| VijeoError::invalid("remove_functions", e))?;
                next_funcs.remove(&id);
            }
        }
        let sorted_funcs: Vec<u32> = next_funcs.into_iter().collect();
        if dt.functions != sorted_funcs {
            let fmt_list = |ids: &[u32]| {
                ids.iter()
                    .map(|&id| dialog_table_function_name(id).unwrap_or("?"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            out_changes.push(ConfigChange {
                item: item.clone(),
                field: "functions".into(),
                before: Some(fmt_list(&dt.functions)),
                after: fmt_list(&sorted_funcs),
            });
            dt.functions = sorted_funcs;
            addr_or_funcs_changed = true;
        }

        if let Some(sz) = changes.alarm_table_size {
            if dt.alarm_table_size != sz {
                out_changes.push(ConfigChange {
                    item: item.clone(),
                    field: "alarm_table_size".into(),
                    before: Some(dt.alarm_table_size.to_string()),
                    after: sz.to_string(),
                });
                dt.alarm_table_size = sz;
            }
        }
        if let Some(sz) = changes.free_format_print_table_size {
            if dt.free_format_print_table_size != sz {
                out_changes.push(ConfigChange {
                    item: item.clone(),
                    field: "free_format_print_table_size".into(),
                    before: Some(dt.free_format_print_table_size.to_string()),
                    after: sz.to_string(),
                });
                dt.free_format_print_table_size = sz;
            }
        }

        if let Some(ra) = &changes.read_address {
            let trimmed = ra.trim();
            if dt.read_address != trimmed {
                out_changes.push(ConfigChange {
                    item: item.clone(),
                    field: "read_address".into(),
                    before: Some(dt.read_address.clone()),
                    after: trimmed.to_owned(),
                });
                dt.read_address = trimmed.to_owned();
            }
        } else if addr_or_funcs_changed || !before_cfg.enabled {
            let computed = compute_dialog_table_read_address(&dt.start_address, &dt.functions);
            if dt.read_address != computed {
                out_changes.push(ConfigChange {
                    item,
                    field: "read_address".into(),
                    before: Some(dt.read_address.clone()),
                    after: computed.clone(),
                });
                dt.read_address = computed;
            }
        }

        dt.dt_version = 2;
        // Upgrade DeviceList version to 8 (matching Vijeo 6.3 DeviceList::Save) when writing an enabled DialogTable.
        dev.version = 8;
        dev.dialog_table = Some(dt);
    }

    let encoded = dev.encode();
    let reparsed = DeviceListStream::parse(&encoded).ok_or_else(|| {
        VijeoError::Internal("DeviceList failed binary round-trip verification after editing PLC Dialog Table".into())
    })?;
    if reparsed != dev {
        return Err(VijeoError::Internal(
            "DeviceList round-trip mismatch after editing PLC Dialog Table".into(),
        ));
    }

    if !out_changes.is_empty() {
        write_stream(c, &dev_path, &encoded)?;
    }

    let after_cfg = PlcDialogTableConfig::from_device_list(
        drv_name,
        drv_storage,
        eq_name,
        eq_storage,
        dev.dialog_table.as_ref(),
    );
    Ok((after_cfg, out_changes))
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
    fn add_equipment_offline_rejects_zero_ip_and_bad_identifier() {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let bad_name = OfflineEquipmentAdd {
            driver: "ModbusTCPIP01".into(),
            name: "123-Bad Name".into(),
            ip_address: Some("192.168.1.10".into()),
            port: None,
            unit_id: None,
            scan_group_name: None,
            scan_rate_ms: None,
            clone_from: None,
        };
        assert!(add_equipment_offline(&mut cfb, "Target 1", &bad_name).is_err());

        let zero_ip = OfflineEquipmentAdd {
            driver: "ModbusTCPIP01".into(),
            name: "PLC_ValidName".into(),
            ip_address: Some("0.0.0.0".into()),
            port: None,
            unit_id: None,
            scan_group_name: None,
            scan_rate_ms: None,
            clone_from: None,
        };
        let err = add_equipment_offline(&mut cfb, "Target 1", &zero_ip).unwrap_err();
        assert!(err.to_string().contains("1331"), "expected Error 1331 hint, got: {err}");
    }

    #[test]
    fn add_equipment_offline_requires_clone_from_when_modbus_profiles_differ() {
        let p = corpus_vdz("McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let target = crate::swx::read_targets(&mut cfb, None).remove(0);
        let drv_name = target.drivers[0].name.clone();
        let drv_storage = target.drivers[0].storage.clone();
        let first_eq = target.drivers[0].equipment[0].name.clone();

        // Add SET3_PLC_MT and rewrite its ProtocolConfig to the SET3 Modbus profile (`…:1:4:3:1:0:0`).
        let set3 = add_equipment_offline(
            &mut cfb,
            &target.storage,
            &OfflineEquipmentAdd {
                driver: drv_name.clone(),
                name: "SET3_PLC_MT".into(),
                ip_address: Some("10.0.3.10".into()),
                port: Some(502),
                unit_id: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(set3.cloned_from.as_deref(), Some(first_eq.as_str()));

        let io = io_path(&cfb, &format!("/Targets/{}", target.storage));
        let set3_pcfg_path = format!("{io}/{drv_storage}/{}/ProtocolConfig", set3.equipment.storage);
        let set3_raw = stream(&mut cfb, &set3_pcfg_path).unwrap();
        let set3_custom = with_protocol_text(&set3_raw, "[4]T:0:10.0.3.10:502:1:0:0.0.0.0:120:1:4:3:1:0:0").unwrap();
        write_stream(&mut cfb, &set3_pcfg_path, &set3_custom).unwrap();

        // Now driver has 2 distinct Modbus profiles -> omitting `clone_from` must be rejected!
        let err = add_equipment_offline(
            &mut cfb,
            &target.storage,
            &OfflineEquipmentAdd {
                driver: drv_name.clone(),
                name: "SET5_PLC_MT".into(),
                ip_address: Some("10.0.5.10".into()),
                port: Some(502),
                unit_id: Some(2),
                ..Default::default()
            },
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("clone_from"), "expected clone_from guidance, got: {msg}");
        assert!(msg.contains(&first_eq), "expected first equipment name in error, got: {msg}");
        assert!(msg.contains("SET3_PLC_MT"), "expected SET3_PLC_MT in error, got: {msg}");
        assert!(msg.contains(":1:4:3:1:0:0"), "expected SET3 profile in error, got: {msg}");

        // Specifying `clone_from: Some("SET3_PLC_MT")` succeeds and copies SET3's exact Modbus config.
        let set5 = add_equipment_offline(
            &mut cfb,
            &target.storage,
            &OfflineEquipmentAdd {
                driver: drv_name,
                name: "SET5_PLC_MT".into(),
                clone_from: Some("SET3_PLC_MT".into()),
                ip_address: Some("10.0.5.10".into()),
                port: Some(502),
                unit_id: Some(2),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(set5.cloned_from.as_deref(), Some("SET3_PLC_MT"));
        assert_eq!(
            set5.equipment.address.as_deref(),
            Some("[4]T:0:10.0.5.10:502:2:0:0.0.0.0:120:1:4:3:1:0:0")
        );
    }

    #[test]
    fn add_equipment_offline_requires_clone_from_when_iec_mode_differs() {
        let p = corpus_vdz("McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let target = crate::swx::read_targets(&mut cfb, None).remove(0);
        let drv_name = target.drivers[0].name.clone();
        let drv_storage = target.drivers[0].storage.clone();

        let eq2 = add_equipment_offline(
            &mut cfb,
            &target.storage,
            &OfflineEquipmentAdd {
                driver: drv_name.clone(),
                name: "PLC_Iec1".into(),
                ip_address: Some("10.0.3.20".into()),
                ..Default::default()
            },
        )
        .unwrap();

        // Keep identical address text, change only binary `iec_address_mode` tail (+1).
        let io = io_path(&cfb, &format!("/Targets/{}", target.storage));
        let pcfg_path = format!("{io}/{drv_storage}/{}/ProtocolConfig", eq2.equipment.storage);
        let mut raw = stream(&mut cfb, &pcfg_path).unwrap();
        let len = u32_at(&raw, 4).unwrap() as usize;
        let old_stored = u32_at(&raw, 8 + len).unwrap();
        raw[8 + len..8 + len + 4].copy_from_slice(&(old_stored + 1).to_le_bytes());
        write_stream(&mut cfb, &pcfg_path, &raw).unwrap();

        let err = add_equipment_offline(
            &mut cfb,
            &target.storage,
            &OfflineEquipmentAdd {
                driver: drv_name,
                name: "PLC_Ambiguous".into(),
                ip_address: Some("10.0.5.20".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("iec_mode="), "expected iec_mode diff in error, got: {err}");
    }

    #[test]
    fn add_equipment_offline_allows_omitting_clone_from_when_profiles_match_and_warns_on_scan_rate_diff() {
        let p = corpus_vdz("McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let target = crate::swx::read_targets(&mut cfb, None).remove(0);
        let drv_name = target.drivers[0].name.clone();

        // Add a second equipment with same Modbus profile (different IP/port/unit/scan_rate_ms).
        add_equipment_offline(
            &mut cfb,
            &target.storage,
            &OfflineEquipmentAdd {
                driver: drv_name.clone(),
                name: "PLC_Two".into(),
                ip_address: Some("10.0.0.77".into()),
                port: Some(5020),
                unit_id: Some(3),
                scan_rate_ms: Some(1000),
                ..Default::default()
            },
        )
        .unwrap();

        // Adding a third equipment without `clone_from` succeeds because Modbus profiles match,
        // and warns because scan_rate_ms differs and was not explicitly specified.
        let eq3 = add_equipment_offline(
            &mut cfb,
            &target.storage,
            &OfflineEquipmentAdd {
                driver: drv_name,
                name: "PLC_Three".into(),
                ip_address: Some("10.0.0.78".into()),
                port: Some(502),
                unit_id: Some(4),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(eq3.equipment.name, "PLC_Three");
        assert_eq!(eq3.warnings.len(), 1, "expected scan_rate_ms warning, got: {:?}", eq3.warnings);
        assert!(eq3.warnings[0].contains("scan rates"), "{:?}", eq3.warnings);
    }

    #[test]
    fn driver_list_and_builtin_driver_config_match_real_corpus_byte_for_byte() {
        let cases = [
            corpus_vdz("McpAlarmas.vdz"),
            corpus_vdz("McpCarpetas.vdz"),
            corpus_vdz("McpDosTargets.vdz"),
            Path::new(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz").to_path_buf(),
            Path::new(r"C:\Trend\BKs\HMI\881-TGBT.vdz").to_path_buf(),
            Path::new(r"C:\Trend\BKs\HMI\EZEIZA_SET1_VJD6.3_20261028.vdz").to_path_buf(),
        ];
        for path in cases {
            if !path.is_file() {
                continue;
            }
            let mut cfb = crate::swx::open_vdz(&path).unwrap();
            for ts in target_storages(&cfb) {
                let io = io_path(&cfb, &format!("/Targets/{ts}"));
                let raw_dl = stream(&mut cfb, &format!("{io}/DriverList")).unwrap();
                let dl = DriverListStream::parse(&raw_dl).expect("parse DriverList");
                assert_eq!(dl.encode(), raw_dl, "DriverList roundtrip mismatch on {}", path.display());

                for drv in &dl.entries {
                    if let Some(spec) = crate::drivers::find_driver_family(&drv.driver_id) {
                        if let Some(raw_dcfg) = stream(&mut cfb, &format!("{io}/{}/DriverConfig", drv.storage)) {
                            let built = encode_builtin_driver_config(spec.default_driver_config);
                            if versioned_text(&raw_dcfg).as_deref() == Some(spec.default_driver_config) {
                                assert_eq!(
                                    built,
                                    raw_dcfg,
                                    "builtin DriverConfig mismatch for {} in {}",
                                    drv.driver_id,
                                    path.display()
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn multi_driver_clone_modbus_rtu_and_somachine_on_real_corpus() {
        // 1. Modbus RTU cloning on real 881-TGBT.vdz
        let rtu_path = Path::new(r"C:\Trend\BKs\HMI\881-TGBT.vdz");
        if rtu_path.is_file() {
            let mut cfb = crate::swx::open_vdz(rtu_path).unwrap();
            let t = crate::swx::read_targets(&mut cfb, None).remove(0);
            let mut overrides = BTreeMap::new();
            overrides.insert("SlaveAddress".into(), "12".into());
            overrides.insert("FrameLength".into(), "64".into());
            overrides.insert("UsesIECSyntax".into(), "false".into());
            let added = clone_equipment_offline(&mut cfb, &t.storage, "ModbusRTU01", "EquipoModbus01", "VFD_RTU_12", &overrides).unwrap();
            assert_eq!(added.equipment.name, "VFD_RTU_12");
            assert_eq!(added.equipment.protocol_id.as_deref(), Some("Schneider_ModBus_PCL_ModBus_SIO"));
            assert_eq!(added.equipment.address.as_deref(), Some("S:0:12:64:0:4:3"));
            assert_eq!(added.cloned_from.as_deref(), Some("EquipoModbus01"));

            let mut c2 = cfb::CompoundFile::open(std::io::Cursor::new(crate::swx::into_bytes(cfb).unwrap())).unwrap();
            let t2 = crate::swx::read_targets(&mut c2, None).remove(0);
            assert_eq!(t2.drivers[0].equipment.len(), 2);
            let eq2 = t2.drivers[0].equipment.iter().find(|e| e.name == "VFD_RTU_12").unwrap();
            assert_eq!(eq2.address.as_deref(), Some("S:0:12:64:0:4:3"));
            // Verify TagDatabase block 4010 has the new scan group.
            let db = crate::tagdb::TagDb::parse(
                stream(&mut c2, "/Services/TagDatabase").unwrap(),
                stream(&mut c2, "/Services/NameServer").unwrap(),
            )
            .unwrap();
            assert!(db.groups["scan"].values().any(|n| n == "VFD_RTU_12"));
        }

        // 2. SoMachine / OMS Gateway3 cloning on real Compact_Hardwired_M221.vdz
        let oms_path = Path::new(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz");
        if oms_path.is_file() {
            let mut cfb = crate::swx::open_vdz(oms_path).unwrap();
            let t = crate::swx::read_targets(&mut cfb, None).remove(0);
            let mut overrides = BTreeMap::new();
            overrides.insert("IPAddress".into(), "192.168.10.50".into());
            overrides.insert("Port".into(), "1218".into());
            overrides.insert("PLCName".into(), "M221_Line2".into());
            overrides.insert("Timeout".into(), "20".into());
            let added = add_equipment_multi_driver(
                &mut cfb,
                &t.storage,
                &MultiDriverEquipmentAdd {
                    driver: "SoMachineNetwork01".into(),
                    name: "SOM_M221_Line2".into(),
                    clone_from: Some("SOM_HMISTU855".into()),
                    config_overrides: overrides,
                    scan_mode: Some(ScanRateMode::Slow),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(added.equipment.protocol_id.as_deref(), Some("Schneider_PCL_OMS_Gateway3"));
            assert_eq!(
                added.equipment.address.as_deref(),
                Some("[2]O:1:0:1500:0:20:3:2:5:192.168.10.50:1218:M221_Line2:0")
            );
            assert_eq!(added.scan_group.scan_rate_ms, Some(1000));
        }
    }

    #[test]
    fn apply_overrides_on_siemens_eip_and_kv_protocols() {
        // Siemens ISOonTCP: [2]T:0:10.0.0.10:102:0:2
        let mut s7 = encode_builtin_protocol_config("[2]T:0:10.0.0.10:102:0:2", 3);
        let mut ov = BTreeMap::new();
        ov.insert("IPAddress".into(), "192.168.5.20".into());
        ov.insert("Port".into(), "102".into());
        ov.insert("Rack".into(), "1".into());
        ov.insert("Slot".into(), "3".into());
        s7 = apply_protocol_config_overrides(&s7, "Siemens_PCL_ISO_ON_TCP_S7300400", &ov).unwrap();
        assert_eq!(versioned_text(&s7).as_deref(), Some("[2]T:0:192.168.5.20:102:1:3"));

        // Rockwell Ethernet/IP: [1]T:0:10.0.0.20:44818:0
        let mut eip = encode_builtin_protocol_config("[1]T:0:10.0.0.20:44818:0", 3);
        let mut ov2 = BTreeMap::new();
        ov2.insert("IPAddress".into(), "10.1.2.3".into());
        ov2.insert("Slot".into(), "4".into());
        eip = apply_protocol_config_overrides(&eip, "Rockwell_PCL_AB_EIP_ControlLogix_BridgeNative", &ov2).unwrap();
        assert_eq!(versioned_text(&eip).as_deref(), Some("[1]T:0:10.1.2.3:44818:4"));

        // Key=Value ProtocolConfig (e.g. OPC UA / generic driver)
        let mut kv = encode_builtin_protocol_config("EndpointURL=opc.tcp://10.0.0.1:4840\r\nSecurityMode=None\r\n", 0);
        let mut ov3 = BTreeMap::new();
        ov3.insert("EndpointURL".into(), "opc.tcp://10.0.0.99:4840".into());
        kv = apply_protocol_config_overrides(&kv, "Generic_PCL_OPCUA", &ov3).unwrap();
        assert!(versioned_text(&kv).unwrap().contains("EndpointURL=opc.tcp://10.0.0.99:4840"));

        // Invalid override key rejected
        let mut bad = BTreeMap::new();
        bad.insert("BogusKey".into(), "123".into());
        assert!(apply_protocol_config_overrides(&s7, "Siemens_PCL_ISO_ON_TCP_S7300400", &bad).is_err());
    }

    #[test]
    fn add_and_delete_scan_groups_with_usage_and_last_group_guards() {
        let p = corpus_vdz("McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let t = crate::swx::read_targets(&mut cfb, None).remove(0);
        let drv = &t.drivers[0];
        let eq = &drv.equipment[0];
        let first_sg = eq.scan_group_details[0].name.clone();

        // Refuses deleting the sole scan group.
        let err = delete_scan_group_offline(&mut cfb, &t.storage, Some(&drv.name), &eq.name, &first_sg).unwrap_err();
        assert!(err.to_string().contains("last scan group"), "{err}");

        // Add a second scan group (UserDefined 00:10 = 10_000 ms).
        let added = add_scan_group_offline(
            &mut cfb,
            &t.storage,
            &OfflineScanGroupAdd {
                driver: Some(drv.name.clone()),
                equipment: eq.name.clone(),
                name: "SlowTrendsSG".into(),
                clone_from: None,
                scan_mode: Some(ScanRateMode::UserDefined),
                scan_interval: Some("00:10".into()),
                scan_rate_ms: None,
            },
        )
        .unwrap();
        assert_eq!(added.scan_group.name, "SlowTrendsSG");
        assert_eq!(added.scan_group.storage, "ScanGroup2");
        assert_eq!(added.scan_group.scan_rate_ms, Some(10_000));
        assert!(added.tagdb_scan_group_id.is_some());

        // Round-trip through CFB bytes and verify both scan groups exist.
        let mut c2 = cfb::CompoundFile::open(std::io::Cursor::new(crate::swx::into_bytes(cfb).unwrap())).unwrap();
        let sgs = read_scan_groups(&mut c2, &t.storage, &drv.storage, &eq.storage).unwrap();
        assert_eq!(sgs.len(), 2);
        assert_eq!(sgs[1].name, "SlowTrendsSG");
        assert_eq!(sgs[1].scan_rate_ms, Some(10_000));

        // Add an external variable referencing SlowTrendsSG -> deletion must be refused!
        let mut db = crate::tagdb::TagDb::parse(
            stream(&mut c2, "/Services/TagDatabase").unwrap(),
            stream(&mut c2, "/Services/NameServer").unwrap(),
        )
        .unwrap();
        db.add_variable(
            "TestSlowVar",
            "INT",
            &crate::tagdb::Settings {
                source: Some("External".into()),
                address: Some("%MW500".into()),
                scan_group: Some("SlowTrendsSG".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let (tb, nb) = db.into_streams();
        write_stream(&mut c2, "/Services/TagDatabase", &tb).unwrap();
        write_stream(&mut c2, "/Services/NameServer", &nb).unwrap();

        let ref_err = delete_scan_group_offline(&mut c2, &t.storage, Some(&drv.name), &eq.name, "SlowTrendsSG").unwrap_err();
        assert!(ref_err.to_string().contains("TestSlowVar"), "expected referencing var in error, got: {ref_err}");

        // Delete the variable, then delete SlowTrendsSG succeeds cleanly!
        let mut db2 = crate::tagdb::TagDb::parse(
            stream(&mut c2, "/Services/TagDatabase").unwrap(),
            stream(&mut c2, "/Services/NameServer").unwrap(),
        )
        .unwrap();
        db2.delete_variable("TestSlowVar").unwrap();
        let (tb2, nb2) = db2.into_streams();
        write_stream(&mut c2, "/Services/TagDatabase", &tb2).unwrap();
        write_stream(&mut c2, "/Services/NameServer", &nb2).unwrap();

        let del = delete_scan_group_offline(&mut c2, &t.storage, Some(&drv.name), &eq.name, "SlowTrendsSG").unwrap();
        assert_eq!(del.scan_group, "SlowTrendsSG");
        assert_eq!(del.storage, "ScanGroup2");

        let mut c3 = cfb::CompoundFile::open(std::io::Cursor::new(crate::swx::into_bytes(c2).unwrap())).unwrap();
        let sgs_after = read_scan_groups(&mut c3, &t.storage, &drv.storage, &eq.storage).unwrap();
        assert_eq!(sgs_after.len(), 1);
        assert_eq!(sgs_after[0].name, first_sg);
    }

    #[test]
    fn driver_crud_add_import_and_delete_roundtrip() {
        let alarmas = corpus_vdz("McpAlarmas.vdz");
        let carpetas = corpus_vdz("McpCarpetas.vdz");
        if !alarmas.is_file() || !carpetas.is_file() {
            return;
        }
        // 1. Add built-in Modbus RTU + SoMachine drivers into McpAlarmas (starts with 0 drivers),
        //    then add brand-new equipment on each!
        let mut cfb = crate::swx::open_vdz(&alarmas).unwrap();
        let mut drv_ov = BTreeMap::new();
        drv_ov.insert("BaudRate".into(), Some("38400".into()));
        drv_ov.insert("PLCPort".into(), Some("COM2:".into()));
        let added_rtu = add_driver_offline(
            &mut cfb,
            "Target 1",
            &OfflineDriverAdd {
                family: "modbus_rtu".into(),
                name: Some("ModbusRTU_Line1".into()),
                driver_config_overrides: drv_ov,
            },
        )
        .unwrap();
        assert_eq!(added_rtu.driver_id, "Schneider_ModBus_PDL_ModBus_SIO");
        assert_eq!(added_rtu.storage, "Driver1");

        let mut eq_ov = BTreeMap::new();
        eq_ov.insert("SlaveAddress".into(), "5".into());
        let rtu_eq = add_equipment_multi_driver(
            &mut cfb,
            "Target 1",
            &MultiDriverEquipmentAdd {
                driver: "ModbusRTU_Line1".into(),
                name: "M221_Serial".into(),
                config_overrides: eq_ov,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(rtu_eq.equipment.address.as_deref(), Some("S:0:5:120:1:4:3"));

        // Add SoMachine driver + brand-new M221 OMS equipment.
        let added_oms = add_driver_offline(
            &mut cfb,
            "Target 1",
            &OfflineDriverAdd {
                family: "somachine".into(),
                name: Some("SoMachine01".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(added_oms.storage, "Driver2");
        let mut oms_ov = BTreeMap::new();
        oms_ov.insert("IPAddress".into(), "192.168.1.50".into());
        oms_ov.insert("PLCName".into(), "M221_Main".into());
        let oms_eq = add_equipment_multi_driver(
            &mut cfb,
            "Target 1",
            &MultiDriverEquipmentAdd {
                driver: "SoMachine01".into(),
                name: "PLC_M221".into(),
                config_overrides: oms_ov,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            oms_eq.equipment.address.as_deref(),
            Some("[2]O:1:0:1500:0:10:3:2:5:192.168.1.50:1217:M221_Main:0")
        );

        // 2. Import configured ModbusTCP driver from McpCarpetas.vdz into McpAlarmas.vdz!
        let imported = import_driver_from_vdz(
            &mut cfb,
            "Target 1",
            &carpetas,
            &OfflineDriverImport {
                new_name: Some("ImportedModbusTCP".into()),
                include_equipments: true,
                equipment_name_prefix: Some("Imp_".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(imported.driver, "ImportedModbusTCP");
        assert_eq!(imported.storage, "Driver3");
        assert_eq!(imported.imported_equipments, vec!["Imp_M221_Controller"]);

        // Round-trip through CFB bytes and inspect all 3 drivers.
        let mut c2 = cfb::CompoundFile::open(std::io::Cursor::new(crate::swx::into_bytes(cfb).unwrap())).unwrap();
        let t = crate::swx::read_targets(&mut c2, None).remove(0);
        assert_eq!(t.drivers.len(), 3);
        let d_rtu = t.drivers.iter().find(|d| d.name == "ModbusRTU_Line1").unwrap();
        assert_eq!(d_rtu.settings.get("BaudRate").map(String::as_str), Some("38400"));
        assert_eq!(d_rtu.settings.get("PLCPort").map(String::as_str), Some("COM2:"));

        // 3. delete_driver_offline refuses without force when equipments exist.
        assert!(delete_driver_offline(&mut c2, "Target 1", "ImportedModbusTCP", false).is_err());

        // Succeeds with force=true when no variables reference its equipments.
        let del = delete_driver_offline(&mut c2, "Target 1", "ImportedModbusTCP", true).unwrap();
        assert_eq!(del.removed_equipments, vec!["Imp_M221_Controller"]);

        let mut c3 = cfb::CompoundFile::open(std::io::Cursor::new(crate::swx::into_bytes(c2).unwrap())).unwrap();
        let t3 = crate::swx::read_targets(&mut c3, None).remove(0);
        assert_eq!(t3.drivers.len(), 2);

        // 4. delete_driver_offline refuses EVEN with force=true if variables still reference its equipments.
        let modbus_book = Path::new(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz");
        if modbus_book.is_file() {
            let mut cm = crate::swx::open_vdz(modbus_book).unwrap();
            let err = delete_driver_offline(&mut cm, "Target 1", "ModbusTCP", true).unwrap_err();
            assert!(err.to_string().contains("variable(s) still reference it"), "{err}");
        }
    }

    #[test]
    fn plc_dialog_table_read_edit_and_binary_roundtrip() {
        let p = corpus_vdz("McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let t = crate::swx::read_targets(&mut cfb, None).remove(0);
        let drv = &t.drivers[0];
        let eq = &drv.equipment[0];

        // Initially disabled.
        let initial = read_plc_dialog_table(&mut cfb, &t.storage, None, &eq.name).unwrap();
        assert!(!initial.enabled);
        assert_eq!(list_plc_dialog_tables(&mut cfb, &t.storage).unwrap().len(), 1);

        // Enabling without start_address must fail.
        assert!(edit_plc_dialog_table(
            &mut cfb,
            &t.storage,
            None,
            &eq.name,
            &PlcDialogTableChanges { enabled: Some(true), ..Default::default() }
        )
        .is_err());

        // Enable with Panel Change (NumPageProcessed=16), Displayed Panel (DisPageNum=6),
        // SetPLCClock (5), SetTerminalClock (SetTerminalLock=33), and AlarmTable (32).
        let (cfg, changes) = edit_plc_dialog_table(
            &mut cfb,
            &t.storage,
            Some(&drv.name),
            &eq.name,
            &PlcDialogTableChanges {
                enabled: Some(true),
                start_address: Some("%MW100".into()),
                cycle_time_ms: Some(500),
                alarm_group_name: Some("Motor1".into()),
                plc_time_format: Some(DialogTimeFormat::Bcd),
                hmi_time_format: Some(DialogTimeFormat::Hex),
                functions: Some(vec![
                    "PanelChange".into(),
                    "DisPageNum".into(),
                    "SetPLCClock".into(),
                    "SetTerminalClock".into(),
                    "AlarmTable".into(),
                ]),
                alarm_table_size: Some(16),
                free_format_print_table_size: Some(24),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!changes.is_empty());
        assert!(cfg.enabled);
        assert_eq!(cfg.start_address, "%MW100");
        // Preceding hmi_to_plc functions: SetPLCClock (4 words) + DisPageNum (1 word) = 5 words -> %MW105!
        assert_eq!(cfg.read_address, "%MW105");
        assert_eq!(cfg.cycle_time_ms, 500);
        assert_eq!(cfg.alarm_group_name, "Motor1");
        assert_eq!(cfg.plc_time_format, DialogTimeFormat::Bcd);
        assert_eq!(cfg.hmi_time_format, DialogTimeFormat::Hex);
        assert_eq!(cfg.function_ids, vec![5, 6, 16, 32, 33]);
        assert_eq!(
            cfg.functions,
            vec!["SetPLCClock", "DisPageNum", "NumPageProcessed", "AlarmTable", "SetTerminalLock"]
        );
        assert_eq!(cfg.alarm_table_size, 16);
        assert_eq!(cfg.free_format_print_table_size, 24);

        // Roundtrip through CFB bytes: read_plc_dialog_table AND read_scan_groups MUST both succeed!
        let mut c2 = cfb::CompoundFile::open(std::io::Cursor::new(crate::swx::into_bytes(cfb).unwrap())).unwrap();
        let reloaded = read_plc_dialog_table(&mut c2, &t.storage, None, &eq.name).unwrap();
        assert_eq!(reloaded, cfg);
        let sgs = read_scan_groups(&mut c2, &t.storage, &drv.storage, &eq.storage).unwrap();
        assert_eq!(sgs.len(), 1);
        assert_eq!(sgs[0].name, eq.scan_group_details[0].name);

        // Verify add_scan_group_offline preserves the enabled PLC Dialog Table!
        add_scan_group_offline(
            &mut c2,
            &t.storage,
            &OfflineScanGroupAdd {
                driver: Some(drv.name.clone()),
                equipment: eq.name.clone(),
                name: "ExtraSG".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let after_sg = read_plc_dialog_table(&mut c2, &t.storage, None, &eq.name).unwrap();
        assert_eq!(after_sg, cfg);

        // Incremental remove_functions / add_functions updates functions & recomputes read_address.
        let (cfg2, _) = edit_plc_dialog_table(
            &mut c2,
            &t.storage,
            None,
            &eq.name,
            &PlcDialogTableChanges {
                remove_functions: vec!["SetPLCClock".into()],
                add_functions: vec!["CommunicationControl".into()],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(cfg2.function_ids, vec![4, 6, 16, 32, 33]);
        // CommCtrl (1) + DisPageNum (1) = 2 words -> %MW102!
        assert_eq!(cfg2.read_address, "%MW102");

        // Disable PLC Dialog Table and verify clean round-trip.
        let (cfg3, dis_ch) = edit_plc_dialog_table(
            &mut c2,
            &t.storage,
            None,
            &eq.name,
            &PlcDialogTableChanges { enabled: Some(false), ..Default::default() },
        )
        .unwrap();
        assert!(!cfg3.enabled);
        assert_eq!(dis_ch.len(), 1);
        let mut c3 = cfb::CompoundFile::open(std::io::Cursor::new(crate::swx::into_bytes(c2).unwrap())).unwrap();
        assert!(!read_plc_dialog_table(&mut c3, &t.storage, None, &eq.name).unwrap().enabled);
        assert_eq!(read_scan_groups(&mut c3, &t.storage, &drv.storage, &eq.storage).unwrap().len(), 2);
    }
}

