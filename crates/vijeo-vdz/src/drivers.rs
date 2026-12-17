//! Installed communication drivers: `Vijeo-Frame\HMI IO\<id>_PDL.dll`.
//!
//! Commercial names live in string tables of `<id>_PDL_Lang.<lang>` with different IDs
//! per driver, so manufacturer, protocol, and transport are inferred from the filename.

use std::path::Path;

use vijeo_core::{DriverFilter, DriverInfo, VijeoError, VijeoResult};

/// Filename prefix -> manufacturer. Tried in order: longest first.
const MANUFACTURERS: &[(&str, &str)] = &[
    ("GE_Fanuc_Automation_", "GE Fanuc Automation"),
    ("Rockwell_AB_", "Rockwell Automation (Allen-Bradley)"),
    ("Schneider_", "Schneider Electric"),
    ("Magelis_", "Schneider Electric"),
    ("Siemens_", "Siemens"),
    ("Siemens", "Siemens"),
    ("Mitsubishi_", "Mitsubishi Electric"),
    ("Omron_", "Omron"),
    ("Toyoda_", "Toyoda Machine Works"),
    ("Panasonic_", "Panasonic"),
    ("ABB_", "ABB"),
    ("Emerson_", "Emerson Process Management"),
    ("Generic_", "Generic"),
    ("FieldBus_", "Fieldbus"),
];

/// Physical transport inferred from filename tokens (lowercased).
fn transport(tokens: &[String]) -> Option<&'static str> {
    let any = |set: &[&str]| tokens.iter().any(|t| set.contains(&t.as_str()));
    if tokens.iter().any(|t| t.ends_with("usb")) {
        Some("usb")
    } else if any(&["tcp", "udp", "ethernet", "isoontcp", "tiaeontcp", "xway", "srtp", "ipnative", "ip", "505ethernet"]) {
        Some("ethernet")
    } else if any(&["sio", "df1", "dh485", "rk512", "mpi", "mpid", "unitelway", "jbus", "snpx", "comli"]) {
        Some("serial")
    } else if any(&["fipio", "fipway", "modbusplus", "devicenet", "profibus"]) {
        Some("fieldbus")
    } else {
        None
    }
}

/// Describes a driver from its id (`Schneider_Modbus_TCP`).
pub fn describe(id: &str, file: &str) -> DriverInfo {
    let (manufacturer, rest) = MANUFACTURERS
        .iter()
        .find_map(|(prefix, m)| {
            let head = id.get(..prefix.len())?;
            head.eq_ignore_ascii_case(prefix).then(|| (m.to_string(), &id[prefix.len()..]))
        })
        .unwrap_or_else(|| match id.split_once('_') {
            Some((m, r)) => (m.to_owned(), r),
            None => (id.to_owned(), ""),
        });
    let tokens: Vec<String> = rest.split('_').map(str::to_ascii_lowercase).collect();
    DriverInfo {
        id: id.to_owned(),
        file: file.to_owned(),
        manufacturer,
        protocol: rest.replace('_', " ").trim().to_owned(),
        transport: transport(&tokens).map(str::to_owned),
    }
}

/// Lists all `*_PDL.dll` files in `frame_dir\HMI IO`, sorted by id.
pub fn load(frame_dir: &Path) -> VijeoResult<Vec<DriverInfo>> {
    let dir = frame_dir.join("HMI IO");
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir).map_err(|e| VijeoError::io(&dir, e))? {
        let file = entry.map_err(|e| VijeoError::io(&dir, e))?.file_name().to_string_lossy().into_owned();
        let lower = file.to_ascii_lowercase();
        if let Some(stem) = lower.strip_suffix("_pdl.dll") {
            out.push(describe(&file[..stem.len()], &file));
        }
    }
    out.sort_by_key(|d| d.id.to_ascii_lowercase());
    Ok(out)
}

pub fn filter(drivers: &[DriverInfo], f: &DriverFilter) -> Vec<DriverInfo> {
    let norm = |s: &str| s.trim().to_ascii_lowercase();
    let man = f.manufacturer.as_deref().map(norm);
    let tr = f.transport.as_deref().map(norm);
    let txt = f.text.as_deref().map(norm);
    drivers
        .iter()
        .filter(|d| man.as_ref().is_none_or(|m| norm(&d.manufacturer).contains(m.as_str())))
        .filter(|d| tr.as_ref().is_none_or(|t| d.transport.as_deref() == Some(t.as_str())))
        .filter(|d| {
            txt.as_ref().is_none_or(|t| [&d.id, &d.manufacturer, &d.protocol].iter().any(|s| norm(s).contains(t.as_str())))
        })
        .cloned()
        .collect()
}

/// Verified offline driver family metadata (binary defaults cross-checked against
/// Vijeo-Designer 6.3 `HMI IO\*_PDL.dll` and real `.vdz` corpus projects).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverFamilySpec {
    /// Short alias (e.g. `"modbus_tcp"`, `"modbus_rtu"`, `"somachine"`).
    pub alias: &'static str,
    /// `DriverList` driver identifier (e.g. `"Schneider_Modbus_PDL_TCP"`).
    pub driver_id: &'static str,
    /// Manufacturer string stored in `DriverList`.
    pub manufacturer: &'static str,
    /// Default driver display name when none is specified.
    pub default_driver_name: &'static str,
    /// Primary `ProtocolList` protocol identifier for new equipment under this driver.
    pub default_protocol_id: &'static str,
    /// Default `DriverConfig` `Key=Value\r\n` text (ver=10).
    pub default_driver_config: &'static str,
    /// Default `ProtocolConfig` string (ver=8).
    pub default_protocol_config: &'static str,
    /// Default stored `u32` IEC/mode field in the `ProtocolConfig` binary tail (`3` = Modbus IEC mode 0, `1` = OMS).
    pub default_protocol_tail_mode: u32,
    /// Physical transport (`"ethernet"`, `"serial"`, `"multi"`).
    pub transport: &'static str,
    /// Supported `config_overrides` keys for equipment creation under this family.
    pub override_keys: &'static [&'static str],
}

/// Default `DriverConfig` text for Schneider Modbus TCP and Modbus RTU/SIO drivers
/// (verified byte-for-byte against `McpCarpetas.vdz`, `SerialSample.vdz`, and `SAMPLE_LAB1`).
const MODBUS_DEFAULT_DRIVER_CONFIG: &str = "\
TXWait=3\r\n\
BaudRate=19200\r\n\
ScanTime=1\r\n\
SIOProtocol=3\r\n\
ByteSize=8\r\n\
OfflineFrequency=5\r\n\
StopBits=0\r\n\
DLMName=Modbus.dlm\r\n\
InitFrequency=15\r\n\
TimeoutPeriod=3000\r\n\
PLCPort=COM1:\r\n\
Flow=3\r\n\
SocketConnectionTimeoutPeriod=15\r\n\
TimeoutAttempts=2\r\n\
ReadAfterWrite=0\r\n\
Parity=2\r\n";

/// Default `DriverConfig` text for Schneider SoMachine / Machine Expert OMS Gateway3
/// (verified byte-for-byte against `Compact_Hardwired_M221.vdz` and `MaterialWork_Drill_HW_M221.vdz`).
const SOMACHINE_DEFAULT_DRIVER_CONFIG: &str = "\
ScanTime=1\r\n\
OfflineFrequency=5\r\n\
DLMName=OMS.dlm\r\n\
InitFrequency=15\r\n\
TimeoutPeriod=10000\r\n\
SioConfig=V1:ETH:USB:[COM1-3,3,115200,0,0,8]\r\n\
SocketConnectionTimeoutPeriod=15\r\n\
TimeoutAttempts=2\r\n\
ReadAfterWrite=0\r\n";

const BUILTIN_DRIVER_FAMILIES: &[DriverFamilySpec] = &[
    DriverFamilySpec {
        alias: "modbus_tcp",
        driver_id: "Schneider_Modbus_PDL_TCP",
        manufacturer: "Schneider Electric Industries SAS",
        default_driver_name: "ModbusTCPIP01",
        default_protocol_id: "Schneider_Modbus_PCL_TCP",
        default_driver_config: MODBUS_DEFAULT_DRIVER_CONFIG,
        default_protocol_config: "[4]T:0:0.0.0.0:502:255:0:0.0.0.0:120:1:6:3:0:0:0",
        default_protocol_tail_mode: 3,
        transport: "ethernet",
        override_keys: &[
            "IPAddress",
            "Port",
            "UnitID",
            "Transport",
            "SecondaryIP",
            "FrameLength",
            "UsesIECSyntax",
            "WordOrder",
            "ByteOrder",
            "IECAddressMode",
            "RawAddress",
        ],
    },
    DriverFamilySpec {
        alias: "modbus_rtu",
        driver_id: "Schneider_ModBus_PDL_ModBus_SIO",
        manufacturer: "Schneider Electric Industries SAS",
        default_driver_name: "ModbusRTU01",
        default_protocol_id: "Schneider_ModBus_PCL_ModBus_SIO",
        default_driver_config: MODBUS_DEFAULT_DRIVER_CONFIG,
        default_protocol_config: "S:0:1:120:1:4:3",
        default_protocol_tail_mode: 3,
        transport: "serial",
        override_keys: &[
            "SlaveAddress",
            "Station",
            "FrameLength",
            "UsesIECSyntax",
            "WordOrder",
            "ByteOrder",
            "IECAddressMode",
            "RawAddress",
        ],
    },
    DriverFamilySpec {
        alias: "somachine",
        driver_id: "Schneider_PDL_OMS_Gateway3",
        manufacturer: "Schneider Electric Industries SAS",
        default_driver_name: "SoMachineNetwork01",
        default_protocol_id: "Schneider_PCL_OMS_Gateway3",
        default_driver_config: SOMACHINE_DEFAULT_DRIVER_CONFIG,
        default_protocol_config: "[2]O:1:0:1500:0:10:3:2:5:127.0.0.1:1217:MyController:0",
        default_protocol_tail_mode: 1,
        transport: "ethernet",
        override_keys: &[
            "IPAddress",
            "Address",
            "Port",
            "PLCName",
            "EquipmentAddress",
            "NodeName",
            "Timeout",
            "RetryCount",
            "PLCModelNumber",
            "ShowPassword",
            "RawAddress",
        ],
    },
];

/// Returns all driver families with byte-verified offline creation defaults.
pub fn builtin_driver_families() -> &'static [DriverFamilySpec] {
    BUILTIN_DRIVER_FAMILIES
}

/// Looks up a verified built-in driver family by `driver_id`, `protocol_id`, or common alias
/// (`"modbus_tcp"`, `"modbus_rtu"`, `"modbus_sio"`, `"somachine"`, `"m221"`, `"oms"`).
pub fn find_driver_family(query: &str) -> Option<&'static DriverFamilySpec> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    let norm = q.to_ascii_lowercase().replace(['-', ' '], "_");
    BUILTIN_DRIVER_FAMILIES.iter().find(|f| {
        f.driver_id.eq_ignore_ascii_case(q)
            || f.default_protocol_id.eq_ignore_ascii_case(q)
            || f.alias == norm
            || match f.alias {
                "modbus_tcp" => matches!(norm.as_str(), "modbustcp" | "modbus_tcpip" | "modbustcpip"),
                "modbus_rtu" => matches!(
                    norm.as_str(),
                    "modbusrtu" | "modbus_sio" | "modbussio" | "modbus_serial" | "modbus_sl"
                ),
                "somachine" => matches!(
                    norm.as_str(),
                    "somachine_network" | "oms" | "oms_gateway3" | "m221" | "machine_expert"
                ),
                _ => false,
            }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_names() {
        let d = describe("Schneider_Modbus_TCP", "Schneider_Modbus_TCP_PDL.dll");
        assert_eq!((d.manufacturer.as_str(), d.protocol.as_str(), d.transport.as_deref()), ("Schneider Electric", "Modbus TCP", Some("ethernet")));
        let d = describe("GE_Fanuc_Automation_SNPX_Master", "x");
        assert_eq!((d.manufacturer.as_str(), d.protocol.as_str(), d.transport.as_deref()), ("GE Fanuc Automation", "SNPX Master", Some("serial")));
        let d = describe("Siemens505Ethernet", "x");
        assert_eq!((d.manufacturer.as_str(), d.protocol.as_str(), d.transport.as_deref()), ("Siemens", "505Ethernet", Some("ethernet")));
        assert_eq!(describe("Generic_BarcodeScannerUSB", "x").transport.as_deref(), Some("usb"));
        assert_eq!(describe("Schneider_ModBusPlus_GMU", "x").transport.as_deref(), Some("fieldbus"));
        assert_eq!(describe("Schneider_OMS", "x").transport, None);
        let d = describe("Acme_Thing", "x");
        assert_eq!((d.manufacturer.as_str(), d.protocol.as_str()), ("Acme", "Thing"));
    }

    #[test]
    fn filters() {
        let all = vec![describe("Schneider_Modbus_TCP", "a"), describe("Schneider_ModBus_SIO", "b"), describe("Siemens_TCP", "c")];
        let f = |m: Option<&str>, t: Option<&str>, x: Option<&str>| {
            filter(&all, &DriverFilter { manufacturer: m.map(Into::into), transport: t.map(Into::into), text: x.map(Into::into) }).len()
        };
        assert_eq!(f(Some("schneider"), None, None), 2);
        assert_eq!(f(None, Some("Ethernet"), None), 2);
        assert_eq!(f(None, None, Some("modbus")), 2);
        assert_eq!(f(Some("siemens"), Some("serial"), None), 0);
    }

    #[test]
    fn finds_builtin_driver_families() {
        assert_eq!(builtin_driver_families().len(), 3);
        assert_eq!(
            find_driver_family("modbus_tcp").map(|f| f.driver_id),
            Some("Schneider_Modbus_PDL_TCP")
        );
        assert_eq!(
            find_driver_family("ModbusRTU").map(|f| f.driver_id),
            Some("Schneider_ModBus_PDL_ModBus_SIO")
        );
        assert_eq!(
            find_driver_family("Schneider_ModBus_PCL_ModBus_SIO").map(|f| f.alias),
            Some("modbus_rtu")
        );
        assert_eq!(
            find_driver_family("m221").map(|f| f.driver_id),
            Some("Schneider_PDL_OMS_Gateway3")
        );
        assert_eq!(find_driver_family("nonexistent"), None);
    }
}
