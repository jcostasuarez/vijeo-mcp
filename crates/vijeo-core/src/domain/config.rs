use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ProjectId;

/// Configuración de un proyecto leída de su `.vdz` (drivers, equipos y propiedades de cada target).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ProjectConfig {
    /// Fichero del que se ha leído: el `.vdz`, o el `.SwxCF` de la copia de trabajo de un proyecto abierto
    /// (con los cambios que aún no están en su `.vdz`).
    pub source: PathBuf,
    /// El proyecto abierto tiene cambios sin guardar que este resultado no refleja.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unsaved_changes: bool,
    pub targets: Vec<TargetConfig>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct TargetConfig {
    pub name: String,
    /// Carpeta interna del target en el `.SwxCF` (`Target 1`).
    pub storage: String,
    /// Familia (`Target_HMIGTO`).
    pub family: Option<String>,
    pub description: Option<String>,
    /// Modelo guardado en el fichero (`Model_HMIGTO4310`).
    pub model: Option<String>,
    /// `model` con la pantalla, como en `target_list` (sólo con el proyecto abierto).
    pub hmi_type: Option<String>,
    /// Resolución de pantalla guardada en el fichero (`1024x768`): distingue el display dentro del
    /// modelo (HMIDT642 / HMIDT651).
    pub resolution: Option<String>,
    pub download: TargetDownload,
    /// Imagen de arranque (`StartupOptions/SplashFile`).
    pub splash_file: Option<String>,
    /// Resto de valores de texto de las propiedades del target, sin etiquetar, en el orden en que se guardan.
    pub other_values: Vec<String>,
    pub drivers: Vec<IoDriverConfig>,
}

/// Propiedades de descarga del target (dirección IP del HMI, puerto serie…).
#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct TargetDownload {
    pub ip_address: Option<String>,
    pub subnet_mask: Option<String>,
    pub default_gateway: Option<String>,
    /// Ruta de descarga a memoria USB/CF (`E:\`).
    pub path: Option<String>,
    pub serial_port: Option<String>,
    pub baud_rate: Option<u32>,
}

/// Driver de comunicación configurado en el I/O Manager de un target.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct IoDriverConfig {
    /// Nombre del driver en el proyecto (`ModbusTCPIP01`).
    pub name: String,
    pub manufacturer: Option<String>,
    /// Identificador del driver (`Schneider_Modbus_PDL_TCP`).
    pub driver_id: Option<String>,
    pub storage: String,
    /// Parámetros del driver (`BaudRate`, `TimeoutPeriod`…) tal como los guarda Vijeo.
    pub settings: std::collections::BTreeMap<String, String>,
    pub equipment: Vec<IoEquipmentConfig>,
}

/// Equipo (PLC, variador…) de un driver.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct IoEquipmentConfig {
    pub name: String,
    /// Protocolo (`Schneider_Modbus_PCL_TCP`).
    pub protocol_id: Option<String>,
    pub storage: String,
    /// Configuración del equipo tal como la guarda el driver (`[4]T:0:192.168.1.10:502:255:...`).
    pub address: Option<String>,
    /// Primera dirección IPv4 de `address`.
    pub ip_address: Option<String>,
    /// Número que sigue a la IP en `address`.
    pub port: Option<u16>,
    /// Unit ID (sólo Modbus TCP: el campo que sigue al puerto).
    pub unit_id: Option<u8>,
    pub scan_groups: Vec<String>,
}

/// Equipo nuevo (PLC, variador…) de `equipment_add`, en un target de un proyecto abierto.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct EquipmentAddRequest {
    pub project: ProjectId,
    pub target: String,
    /// Driver: el nombre de uno que ya tiene el target (`ModbusTCP`: el equipo se añade a él) o, para crear uno nuevo,
    /// el driver como lo muestra New Driver de Vijeo (`Modbus TCP`, `Modbus (RTU)`, `XWAY TCP/IP`, `SIMATIC S7 Ethernet`…;
    /// vale una parte única del texto). Un driver que ya está en el target no sale en New Driver. Si no se encuentra, el
    /// error lista los que ofrece Vijeo para ese fabricante.
    pub driver: String,
    /// Fabricante como en New Driver (por defecto `Schneider Electric Industries SAS`). Sólo para un driver nuevo.
    #[serde(default)]
    pub manufacturer: Option<String>,
    /// Tipo de equipo de la lista de Vijeo (`Modbus Equipment`); por defecto, el primero.
    #[serde(default)]
    pub equipment_type: Option<String>,
    /// Nombre del equipo (por defecto el de Vijeo, `ModbusEquipment01`…).
    #[serde(default)]
    pub name: Option<String>,
    /// Nombre del driver nuevo (por defecto el de Vijeo, `ModbusTCPIP01`…). Sólo al crear un driver.
    #[serde(default)]
    pub driver_name: Option<String>,
    /// IPv4 del equipo (equipos de red como Modbus TCP).
    #[serde(default)]
    pub ip_address: Option<String>,
    /// Unit ID (Modbus TCP).
    #[serde(default)]
    pub unit_id: Option<u8>,
}

/// Resultado de `equipment_add`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct EquipmentAddResult {
    pub target: String,
    /// Si se creó el driver (o el equipo se añadió a uno que ya estaba).
    pub created_driver: bool,
    pub equipment: String,
    /// El driver con todos sus equipos, como queda en la copia de trabajo (como en target_config).
    pub driver: IoDriverConfig,
    pub notes: Vec<String>,
}

/// Cambios de `target_config_set`. Lo que no se indica se deja como está.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct TargetConfigChanges {
    /// Dirección del HMI (propiedades de descarga del target).
    #[serde(default)]
    pub download: Option<DownloadChanges>,
    /// Equipos (PLC, medidores…) a cambiar.
    #[serde(default)]
    pub equipment: Vec<EquipmentChanges>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct DownloadChanges {
    /// IPv4 del HMI (`192.168.1.10`).
    #[serde(default)]
    pub ip_address: Option<String>,
    /// Máscara de subred (`255.255.255.0`).
    #[serde(default)]
    pub subnet_mask: Option<String>,
    /// Puerta de enlace (`0.0.0.0` si no hay).
    #[serde(default)]
    pub default_gateway: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct EquipmentChanges {
    /// Nombre del equipo, como en target_config (sin distinguir mayúsculas).
    pub name: String,
    /// Driver del equipo, sólo si hay dos equipos con el mismo nombre.
    #[serde(default)]
    pub driver: Option<String>,
    /// IPv4 del equipo.
    #[serde(default)]
    pub ip_address: Option<String>,
    /// Puerto TCP (sólo Modbus TCP).
    #[serde(default)]
    pub port: Option<u16>,
    /// Unit ID (sólo Modbus TCP, 0-255).
    #[serde(default)]
    pub unit_id: Option<u8>,
}

/// Un valor cambiado por `target_config_set`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ConfigChange {
    /// `download` o `<driver>/<equipo>`.
    pub item: String,
    /// `ip_address`, `subnet_mask`, `default_gateway` o `address` (la cadena completa del equipo).
    pub field: String,
    pub before: Option<String>,
    pub after: String,
}

/// Resultado de `target_config_set`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ConfigEditResult {
    /// `.vdz` escrito (o que se escribiría con `dry_run`).
    pub path: PathBuf,
    /// Se escribió el fichero: `false` con `dry_run` o si no había nada que cambiar.
    pub written: bool,
    pub changes: Vec<ConfigChange>,
    /// Configuración del target tal como queda (releída del fichero escrito).
    pub target: TargetConfig,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- configuración extendida de target

/// Cambios en la segunda Ethernet (ETH2) de modelos dual-Ethernet (HMIG2U, HMIG3U, HMIG3X).
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct Eth2ConfigChanges {
    #[serde(default)]
    pub ip_address: Option<String>,
    #[serde(default)]
    pub subnet_mask: Option<String>,
    #[serde(default)]
    pub default_gateway: Option<String>,
}

/// Cambios en propiedades del target (`PrimaryTarget\Document` y renombrado en `NameServer`).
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
}

/// Cambios en `DriverConfig` (`Clave=Valor`) de un driver: `Some(v)` fija/añade, `None` quita la clave.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct DriverConfigChange {
    pub driver: String,
    pub settings: std::collections::BTreeMap<String, Option<String>>,
}

/// Cambios extendidos en `ProtocolConfig` de un equipo (Modbus TCP extendido, modo IEC y equipos serie).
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

/// Cambios extendidos de `target_config_set`: ETH1, ETH2, propiedades/renombre de target, `DriverConfig` y equipos.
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
