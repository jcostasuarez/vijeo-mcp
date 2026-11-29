//! CRUD offline del I/O Manager (Drivers, Equipment y Scan Groups).

use serde::{Deserialize, Serialize};
use vijeo_core::{format_suggestions, ConfigChange, IoEquipmentConfig, VijeoError, VijeoResult};

use super::network::{edit_equipment_address, equipment_address, parse_ipv4, versioned_text, with_protocol_text};
use super::{io_path, lp_at, numbered, parse_name_server, stream, u16_at, u32_at, write_stream, Cfb};

// ---------- Offline I/O Manager CRUD (Drivers / Equipment / Scan Groups) ----------

/// Familia de driver verificada byte a byte en el corpus real para alta offline de equipos.
const VERIFIED_MODBUS_TCP_DRIVER_ID: &str = "Schneider_Modbus_PDL_TCP";
const VERIFIED_MODBUS_TCP_PROTOCOL_ID: &str = "Schneider_Modbus_PCL_TCP";

pub(super) fn lp_encode(s: &str) -> Vec<u8> {
    let body: Vec<u8> = s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let mut out = (body.len() as u32).to_le_bytes().to_vec();
    out.extend(body);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DriverListEntry {
    name: String,
    manufacturer: String,
    driver_id: String,
    pub(super) storage: String,
    flags: u32,
}

/// Stream `<io>/DriverList`: cabecera de 26 bytes (`u32 ver=6, u32 unk=0, u32 n, u32 ns_drv, u32 ns_eq, u32 ns_sg, u16 next_drv`)
/// seguida de `n` registros de 4 cadenas `lp_str` + `u32 flags`. Verificado byte a byte en todo el corpus.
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProtocolListEntry {
    name: String,
    protocol_id: String,
    pub(super) storage: String,
    flags: u32,
}

/// Stream `<io>/<DriverK>/ProtocolList`: cabecera de 10 bytes (`u32 ver=10, u32 n, u16 next_eq`)
/// seguida de `n` registros de 3 cadenas `lp_str` + `u32 flags`. Verificado byte a byte en todo el corpus.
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

/// Stream `<io>/<DriverK>/<EquipmentJ>/DeviceList`: cabecera de 11 bytes (`u32 ver∈{7,8}, u32 n, u16 next_sg, u8 flag`)
/// seguida de `n` registros de 2 cadenas `lp_str` (`name`, `storage`) + `u32 flags`. Verificado byte a byte en todo el corpus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DeviceListStream {
    pub(super) version: u32,
    next_scan_group_num: u16,
    flag: u8,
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
        Some(Self { version, next_scan_group_num, flag, entries })
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(self.version.to_le_bytes());
        out.extend((self.entries.len() as u32).to_le_bytes());
        out.extend(self.next_scan_group_num.to_le_bytes());
        out.push(self.flag);
        for e in &self.entries {
            out.extend(lp_encode(&e.name));
            out.extend(lp_encode(&e.storage));
            out.extend(e.flags.to_le_bytes());
        }
        out
    }
}

/// Stream `<io>/<DriverK>/<EquipmentJ>/<ScanGroupStorage>/DeviceProperties` (12 bytes):
/// `u32 ver=4`, `u32 scan_rate_ms` (p. ej. 250 = Medium), `u32 data_sharing` (0 = None).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DevicePropertiesStream {
    pub(super) version: u32,
    scan_rate_ms: u32,
    data_sharing: u32,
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

/// Árbol completo de `/Services/NameServer` para lectura y mutación estructurada (añadir, renombrar, eliminar entradas).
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
        let node = self.find_group_mut(group).ok_or_else(|| format!("grupo {group} no encontrado en NameServer"))?;
        if node.entries.iter().any(|(_, existing)| existing.eq_ignore_ascii_case(name)) {
            return Err(format!("ya existe «{name}» en el grupo {group} de NameServer"));
        }
        node.entries.push((id, name.to_owned()));
        self.next_free_id = id.checked_add(1).ok_or_else(|| "desbordamiento de next_free_id en NameServer".to_owned())?;
        Ok(id)
    }

    fn remove_entry_by_name(&mut self, group: u32, name: &str) -> Result<Option<(u32, String)>, String> {
        let node = self.find_group_mut(group).ok_or_else(|| format!("grupo {group} no encontrado en NameServer"))?;
        if let Some(pos) = node.entries.iter().position(|(_, existing)| existing.eq_ignore_ascii_case(name)) {
            Ok(Some(node.entries.remove(pos)))
        } else {
            Ok(None)
        }
    }

    fn rename_entry(&mut self, group: u32, old_name: &str, new_name: &str) -> Result<String, String> {
        let node = self.find_group_mut(group).ok_or_else(|| format!("grupo {group} no encontrado en NameServer"))?;
        let Some(pos) = node.entries.iter().position(|(_, existing)| existing.eq_ignore_ascii_case(old_name)) else {
            return Err(format!("«{old_name}» no encontrado en el grupo {group} de NameServer"));
        };
        if node.entries.iter().enumerate().any(|(idx, (_, existing))| idx != pos && existing.eq_ignore_ascii_case(new_name)) {
            return Err(format!("ya existe «{new_name}» en el grupo {group} de NameServer"));
        }
        let before = node.entries[pos].1.clone();
        node.entries[pos].1 = new_name.to_owned();
        Ok(before)
    }
}

/// Configuración de un grupo de escaneo (`DeviceList` + `<ScanGroup>/DeviceProperties`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanGroupConfig {
    /// Nombre del grupo de escaneo (p. ej. `ModbusEquipment01SG01`).
    pub name: String,
    /// Carpeta OLE del grupo de escaneo (p. ej. `ScanGroup1` o `Grupo de escaneo1`).
    pub storage: String,
    /// Frecuencia de escaneo en milisegundos (`DeviceProperties` u32 @ +4; 250 = Medium).
    pub scan_rate_ms: Option<u32>,
    /// Campo `DataSharing` (`DeviceProperties` u32 @ +8; 0 = Disabled).
    pub data_sharing: Option<u32>,
}

/// Cambios offline sobre un grupo de escaneo.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanGroupChanges {
    /// Nuevo nombre del grupo de escaneo (actualiza `DeviceList` y `/Services/NameServer`).
    #[serde(default)]
    pub new_name: Option<String>,
    /// Nueva frecuencia de escaneo en milisegundos (`1..=86_400_000`; actualiza `DeviceProperties`).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
}

/// Petición para añadir/clonar un equipo offline bajo un driver verificado (`Schneider_Modbus_PDL_TCP`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineEquipmentAdd {
    /// Nombre del driver existente en el target (sin distinguir mayúsculas/minúsculas).
    pub driver: String,
    /// Nombre del nuevo equipo (válido y único en `ProtocolList` y `NameServer`).
    pub name: String,
    /// Equipo existente del mismo driver del que clonar `ProtocolConfig` y `DeviceProperties` (por defecto, el primero).
    #[serde(default)]
    pub clone_from: Option<String>,
    /// IPv4 del nuevo equipo (Modbus TCP).
    #[serde(default)]
    pub ip_address: Option<String>,
    /// Puerto TCP del nuevo equipo (Modbus TCP).
    #[serde(default)]
    pub port: Option<u16>,
    /// Unit ID del nuevo equipo (Modbus TCP).
    #[serde(default)]
    pub unit_id: Option<u8>,
    /// Nombre del grupo de escaneo inicial (por defecto `<name>SG01`).
    #[serde(default)]
    pub scan_group_name: Option<String>,
    /// Frecuencia de escaneo inicial en ms (por defecto la de la plantilla o 250 ms).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
}

/// Resultado de [`add_equipment_offline`].
#[derive(Debug, Clone, Serialize)]
pub struct OfflineEquipmentAddResult {
    pub driver: String,
    pub driver_storage: String,
    pub equipment: IoEquipmentConfig,
    pub scan_group: ScanGroupConfig,
    pub ns_equipment_id: u32,
    pub ns_scan_group_id: u32,
}

/// Resultado de [`remove_equipment_offline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineEquipmentRemoveResult {
    pub driver: String,
    pub equipment: String,
    pub storage: String,
    pub removed_scan_groups: Vec<String>,
}

/// Lee los grupos de escaneo de un equipo (`DeviceList` + `<sg>/DeviceProperties`).
pub fn read_scan_groups(c: &mut Cfb, target_storage: &str, driver_storage: &str, equipment_storage: &str) -> VijeoResult<Vec<ScanGroupConfig>> {
    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let epath = format!("{io}/{driver_storage}/{equipment_storage}");
    let raw = stream(c, &format!("{epath}/DeviceList"))
        .ok_or_else(|| VijeoError::Refused(format!("el equipo «{epath}» no tiene DeviceList")))?;
    let dl = DeviceListStream::parse(&raw)
        .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {epath}/DeviceList")))?;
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

/// Edita las propiedades verificadas de un grupo de escaneo (`scan_rate_ms` en `DeviceProperties` y/o
/// renombrado en `DeviceList` + `/Services/NameServer`). Valida todo antes de escribir.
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
        return Err(VijeoError::invalid("changes", "no indica ningún cambio (new_name o scan_rate_ms)"));
    }
    if let Some(n) = new_name {
        crate::validate::name("new_name", n)?;
    }
    if let Some(rate) = changes.scan_rate_ms {
        if !(1..=86_400_000).contains(&rate) {
            return Err(VijeoError::invalid("scan_rate_ms", "scan_rate_ms fuera de rango (1..=86400000)"));
        }
    }

    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let epath = format!("{io}/{driver_storage}/{equipment_storage}");
    let dl_path = format!("{epath}/DeviceList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("el equipo «{epath}» no tiene DeviceList")))?;
    let mut dl = DeviceListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {dl_path}")))?;

    let target_sg = scan_group_name.trim();
    let idx = dl
        .entries
        .iter()
        .position(|e| e.name.eq_ignore_ascii_case(target_sg))
        .ok_or_else(|| {
            let hint = format_suggestions(target_sg, dl.entries.iter().map(|e| e.name.as_str()));
            VijeoError::invalid("scan_group_name", format!("no existe el grupo de escaneo «{target_sg}» en {epath}{hint}"))
        })?;

    let sg_storage = dl.entries[idx].storage.clone();
    let old_name = dl.entries[idx].name.clone();
    let mut writes: Vec<(String, Vec<u8>)> = Vec::new();
    let mut out = Vec::new();

    if let Some(rate) = changes.scan_rate_ms {
        let props_path = format!("{epath}/{sg_storage}/DeviceProperties");
        let raw_props = stream(c, &props_path)
            .ok_or_else(|| VijeoError::Refused(format!("el grupo de escaneo «{old_name}» no tiene DeviceProperties")))?;
        let mut props = DevicePropertiesStream::parse(&raw_props)
            .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {props_path}")))?;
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
            return Err(VijeoError::invalid("new_name", format!("ya existe un grupo de escaneo «{nn}» en {epath}")));
        }
        if old_name != nn {
            let raw_drv_list = stream(c, &format!("{io}/DriverList"))
                .ok_or_else(|| VijeoError::Refused(format!("el target «{target_storage}» no tiene DriverList")))?;
            let drv_list = DriverListStream::parse(&raw_drv_list)
                .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {io}/DriverList")))?;
            let raw_ns = stream(c, "/Services/NameServer")
                .ok_or_else(|| VijeoError::Internal("el .SwxCF no tiene /Services/NameServer".into()))?;
            let mut ns = NameServerTree::parse(&raw_ns)
                .ok_or_else(|| VijeoError::Refused("no se reconoce el formato de /Services/NameServer".into()))?;
            ns.rename_entry(drv_list.ns_scan_group_group, &old_name, nn)
                .map_err(|e| VijeoError::invalid("new_name", e))?;
            let ns_bytes = ns.encode();
            if parse_name_server(&ns_bytes).is_none() {
                return Err(VijeoError::Internal("NameServer quedó ilegible tras renombrar el grupo de escaneo".into()));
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

/// Añade (o clona) un equipo offline bajo un driver existente verificado (`Schneider_Modbus_PDL_TCP`).
/// Actualiza `ProtocolList`, crea la carpeta `EquipmentJ` + `ProtocolConfig` + `DeviceList` +
/// `ScanGroup1/DeviceProperties`, y registra equipo y grupo de escaneo en `/Services/NameServer`.
/// Rechaza de forma limpia cualquier familia de driver no verificada en el corpus.
pub fn add_equipment_offline(c: &mut Cfb, target_storage: &str, req: &OfflineEquipmentAdd) -> VijeoResult<OfflineEquipmentAddResult> {
    let eq_name = req.name.trim();
    crate::validate::identifier("name", eq_name)?;
    let default_sg = format!("{eq_name}SG01");
    let sg_name = req.scan_group_name.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&default_sg);
    crate::validate::identifier("scan_group_name", sg_name)?;
    if let Some(rate) = req.scan_rate_ms {
        if !(1..=86_400_000).contains(&rate) {
            return Err(VijeoError::invalid("scan_rate_ms", "scan_rate_ms fuera de rango (1..=86400000)"));
        }
    }
    if req.port == Some(0) {
        return Err(VijeoError::invalid("port", "el puerto no puede ser 0"));
    }
    let ip_override = req.ip_address.as_deref().map(|v| parse_ipv4("ip_address", v, false)).transpose()?;
    if ip_override.as_deref() == Some("0.0.0.0") {
        return Err(VijeoError::invalid(
            "ip_address",
            "0.0.0.0 no es una IP de equipo válida (Vijeo-Designer falla al compilar con Error 1331: requires Equipment Address)",
        ));
    }

    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let dl_path = format!("{io}/DriverList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("el target «{target_storage}» no tiene DriverList")))?;
    let drv_list = DriverListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {dl_path}")))?;

    let drv = drv_list
        .entries
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(req.driver.trim()))
        .ok_or_else(|| {
            let hint = format_suggestions(req.driver.trim(), drv_list.entries.iter().map(|d| d.name.as_str()));
            VijeoError::invalid("driver", format!("no existe el driver «{}» en {target_storage}{hint}", req.driver.trim()))
        })?;

    if drv.driver_id != VERIFIED_MODBUS_TCP_DRIVER_ID {
        return Err(VijeoError::Refused(format!(
            "el alta offline de equipos sólo está verificada para {VERIFIED_MODBUS_TCP_DRIVER_ID}; se rechaza la familia no verificada «{}» (driver «{}»)",
            drv.driver_id, drv.name
        )));
    }

    let dpath = format!("{io}/{}", drv.storage);
    let pl_path = format!("{dpath}/ProtocolList");
    let raw_pl = stream(c, &pl_path).ok_or_else(|| VijeoError::Refused(format!("el driver «{}» no tiene ProtocolList", drv.name)))?;
    let mut pl = ProtocolListStream::parse(&raw_pl)
        .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {pl_path}")))?;

    if pl.entries.iter().any(|e| e.name.eq_ignore_ascii_case(eq_name)) {
        return Err(VijeoError::invalid("name", format!("ya existe un equipo «{eq_name}» en el driver «{}»", drv.name)));
    }

    let raw_ns = stream(c, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("el .SwxCF no tiene /Services/NameServer".into()))?;
    let mut ns = NameServerTree::parse(&raw_ns)
        .ok_or_else(|| VijeoError::Refused("no se reconoce el formato de /Services/NameServer".into()))?;

    // Resolver plantilla de equipo (clone_from explícito o primero existente; o valores por defecto verificados VD6.3).
    let template_entry = match req.clone_from.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(src) => Some(
            pl.entries
                .iter()
                .find(|e| e.name.eq_ignore_ascii_case(src))
                .ok_or_else(|| {
                    let hint = format_suggestions(src, pl.entries.iter().map(|e| e.name.as_str()));
                    VijeoError::invalid("clone_from", format!("no existe el equipo plantilla «{src}» en «{}»{hint}", drv.name))
                })?,
        ),
        None => pl.entries.first(),
    };

    let (mut pcfg_bytes, dev_list_ver, mut dev_props) = if let Some(tpl) = template_entry {
        if tpl.protocol_id != VERIFIED_MODBUS_TCP_PROTOCOL_ID {
            return Err(VijeoError::Refused(format!(
                "el equipo plantilla «{}» usa un protocolo no verificado «{}»",
                tpl.name, tpl.protocol_id
            )));
        }
        let tpl_path = format!("{dpath}/{}", tpl.storage);
        let pcfg = stream(c, &format!("{tpl_path}/ProtocolConfig"))
            .ok_or_else(|| VijeoError::Refused(format!("el equipo plantilla «{}» no tiene ProtocolConfig", tpl.name)))?;
        if versioned_text(&pcfg).filter(|s| !s.is_empty()).is_none() {
            return Err(VijeoError::Refused(format!("no se reconoce el ProtocolConfig de la plantilla «{}»", tpl.name)));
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
        // Defaults verificados en VD6.3 (McpCarpetas / EZEIZA_SET3): ver=8, Modbus TCP estándar, modo IEC 0 (stored=3).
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
            .ok_or_else(|| VijeoError::Refused("no se pudo leer la dirección base del ProtocolConfig".into()))?;
        let new_addr = edit_equipment_address(&cur_addr, true, ip_override.as_deref(), req.port, req.unit_id)
            .map_err(|e| VijeoError::invalid("address", e))?;
        pcfg_bytes = with_protocol_text(&pcfg_bytes, &new_addr)
            .ok_or_else(|| VijeoError::Refused("no se pudo reescribir ProtocolConfig".into()))?;
    }

    // Registrar en NameServer (valida duplicados antes de tocar el CFB).
    let ns_equipment_id = ns
        .add_entry(drv_list.ns_equipment_group, eq_name)
        .map_err(|e| VijeoError::invalid("name", e))?;
    let ns_scan_group_id = ns
        .add_entry(drv_list.ns_scan_group_group, sg_name)
        .map_err(|e| VijeoError::invalid("scan_group_name", e))?;
    let ns_bytes = ns.encode();
    if parse_name_server(&ns_bytes).is_none() {
        return Err(VijeoError::Internal("NameServer quedó ilegible tras añadir el equipo".into()));
    }

    // Calcular siguiente carpeta Equipment<J> sin colisiones.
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
        .ok_or_else(|| VijeoError::Refused("desbordamiento de contador Equipment en ProtocolList".into()))?;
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
        flag: 0,
        entries: vec![DeviceListEntry { name: sg_name.to_owned(), storage: sg_storage.clone(), flags: 0 }],
    };

    let eq_dir = format!("{dpath}/{eq_storage}");
    let sg_dir = format!("{eq_dir}/{sg_storage}");
    c.create_storage_all(&sg_dir)
        .map_err(|e| VijeoError::Internal(format!("no se pudo crear {sg_dir}: {e}")))?;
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
            scan_group_details: Vec::new(),
        },
        scan_group: ScanGroupConfig {
            name: sg_name.to_owned(),
            storage: sg_storage,
            scan_rate_ms: Some(dev_props.scan_rate_ms),
            data_sharing: Some(dev_props.data_sharing),
        },
        ns_equipment_id,
        ns_scan_group_id,
    })
}

/// Elimina un equipo offline de un driver existente: actualiza `ProtocolList`, borra la carpeta
/// `EquipmentJ` (con todos sus `ScanGroupK`) y quita el equipo y sus grupos de escaneo de `/Services/NameServer`.
/// Valida todos los streams antes de mutar el fichero.
pub fn remove_equipment_offline(
    c: &mut Cfb,
    target_storage: &str,
    driver_name: &str,
    equipment_name: &str,
) -> VijeoResult<OfflineEquipmentRemoveResult> {
    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let dl_path = format!("{io}/DriverList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("el target «{target_storage}» no tiene DriverList")))?;
    let drv_list = DriverListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {dl_path}")))?;

    let drv = drv_list
        .entries
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(driver_name.trim()))
        .ok_or_else(|| {
            let hint = format_suggestions(driver_name.trim(), drv_list.entries.iter().map(|d| d.name.as_str()));
            VijeoError::invalid("driver", format!("no existe el driver «{}» en {target_storage}{hint}", driver_name.trim()))
        })?;

    let dpath = format!("{io}/{}", drv.storage);
    let pl_path = format!("{dpath}/ProtocolList");
    let raw_pl = stream(c, &pl_path).ok_or_else(|| VijeoError::Refused(format!("el driver «{}» no tiene ProtocolList", drv.name)))?;
    let mut pl = ProtocolListStream::parse(&raw_pl)
        .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {pl_path}")))?;

    let eq_idx = pl
        .entries
        .iter()
        .position(|e| e.name.eq_ignore_ascii_case(equipment_name.trim()))
        .ok_or_else(|| {
            let hint = format_suggestions(equipment_name.trim(), pl.entries.iter().map(|e| e.name.as_str()));
            VijeoError::invalid("equipment", format!("no existe el equipo «{}» en el driver «{}»{hint}", equipment_name.trim(), drv.name))
        })?;

    let eq_entry = pl.entries[eq_idx].clone();
    let eq_dir = format!("{dpath}/{}", eq_entry.storage);

    let sg_names: Vec<String> = match stream(c, &format!("{eq_dir}/DeviceList")) {
        Some(raw) => DeviceListStream::parse(&raw)
            .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {eq_dir}/DeviceList")))?
            .entries
            .into_iter()
            .map(|e| e.name)
            .collect(),
        None => Vec::new(),
    };

    let raw_ns = stream(c, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("el .SwxCF no tiene /Services/NameServer".into()))?;
    let mut ns = NameServerTree::parse(&raw_ns)
        .ok_or_else(|| VijeoError::Refused("no se reconoce el formato de /Services/NameServer".into()))?;

    ns.remove_entry_by_name(drv_list.ns_equipment_group, &eq_entry.name)
        .map_err(VijeoError::Refused)?;
    for sg in &sg_names {
        ns.remove_entry_by_name(drv_list.ns_scan_group_group, sg)
            .map_err(VijeoError::Refused)?;
    }
    let ns_bytes = ns.encode();
    if parse_name_server(&ns_bytes).is_none() {
        return Err(VijeoError::Internal("NameServer quedó ilegible tras eliminar el equipo".into()));
    }

    pl.entries.remove(eq_idx);
    if c.is_storage(&eq_dir) {
        c.remove_storage_all(&eq_dir)
            .map_err(|e| VijeoError::Internal(format!("no se pudo borrar {eq_dir}: {e}")))?;
    }
    write_stream(c, &pl_path, &pl.encode())?;
    write_stream(c, "/Services/NameServer", &ns_bytes)?;

    Ok(OfflineEquipmentRemoveResult {
        driver: drv.name.clone(),
        equipment: eq_entry.name,
        storage: eq_entry.storage,
        removed_scan_groups: sg_names,
    })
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
}

