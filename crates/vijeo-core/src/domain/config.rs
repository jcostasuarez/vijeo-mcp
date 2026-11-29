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

/// Grupo de escaneo de un equipo de comunicación (`DeviceList` + `<ScanGroup>/DeviceProperties`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ScanGroupInfo {
    /// Nombre del grupo de escaneo (p. ej. `ModbusEquipment01SG01`).
    pub name: String,
    /// Carpeta OLE del grupo de escaneo (p. ej. `ScanGroup1` o `Grupo de escaneo1`).
    pub storage: String,
    /// Frecuencia de escaneo en milisegundos (`DeviceProperties`; 250 = Medium).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan_rate_ms: Option<u32>,
    /// Campo `DataSharing` (`DeviceProperties`; 0 = Disabled).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_sharing: Option<u32>,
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
    /// Detalle de los grupos de escaneo (`DeviceList` + `DeviceProperties`: nombre, storage, `scan_rate_ms`, `data_sharing`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scan_group_details: Vec<ScanGroupInfo>,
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
    /// Delta de diagnósticos offline (`before` vs `after`) cuando `validate: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_diff: Option<serde_json::Value>,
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
    /// Panel inicial del target (`InitialPanelID` en `PrimaryTarget\Document`).
    #[serde(default)]
    pub initial_panel_id: Option<u32>,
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

// ---------------------------------------------------------------- I/O offline (equipos y grupos de escaneo)

/// Petición de `vdz_equipment_add`: añade/clona un equipo Modbus TCP offline bajo un driver existente en un `.vdz`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzEquipmentAddRequest {
    /// Ruta absoluta del `.vdz` (offline; no puede estar abierto con `project_open`).
    pub path: PathBuf,
    /// Target (opcional si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Nombre del driver existente en el target (sin distinguir mayúsculas; sólo `Schneider_Modbus_PDL_TCP`).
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
    /// Unit ID del nuevo equipo (Modbus TCP, 0–255).
    #[serde(default)]
    pub unit_id: Option<u8>,
    /// Nombre del grupo de escaneo inicial (por defecto `<name>SG01`).
    #[serde(default)]
    pub scan_group_name: Option<String>,
    /// Frecuencia de escaneo inicial en ms (`1..=86_400_000`; por defecto la de la plantilla o 250 ms).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
    /// Guardar en otro `.vdz` (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Sólo validar y calcular el resultado, sin escribir nada.
    #[serde(default)]
    pub dry_run: bool,
}

/// Resultado de `vdz_equipment_add`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzEquipmentAddResult {
    /// `.vdz` escrito (o que se escribiría con `dry_run`).
    pub path: PathBuf,
    /// `false` con `dry_run`.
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

/// Petición de `vdz_equipment_remove`: elimina un equipo offline de un driver en un `.vdz`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzEquipmentRemoveRequest {
    /// Ruta absoluta del `.vdz` (offline; no puede estar abierto con `project_open`).
    pub path: PathBuf,
    /// Target (opcional si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Nombre del driver existente en el target (sin distinguir mayúsculas).
    pub driver: String,
    /// Nombre del equipo a eliminar (sin distinguir mayúsculas).
    pub equipment: String,
    /// Guardar en otro `.vdz` (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Sólo validar y calcular el resultado, sin escribir nada.
    #[serde(default)]
    pub dry_run: bool,
}

/// Resultado de `vdz_equipment_remove`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzEquipmentRemoveResult {
    /// `.vdz` escrito (o que se escribiría con `dry_run`).
    pub path: PathBuf,
    /// `false` con `dry_run`.
    pub written: bool,
    pub target: String,
    pub driver: String,
    pub equipment: String,
    pub storage: String,
    pub removed_scan_groups: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Petición de `vdz_scangroup_edit`: edita `scan_rate_ms` y/o renombra un grupo de escaneo en un `.vdz`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzScanGroupEditRequest {
    /// Ruta absoluta del `.vdz` (offline; no puede estar abierto con `project_open`).
    pub path: PathBuf,
    /// Target (opcional si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Nombre del driver (opcional si el grupo de escaneo o el equipo son únicos en el target).
    #[serde(default)]
    pub driver: Option<String>,
    /// Nombre del equipo (opcional si el grupo de escaneo es único en el target/driver).
    #[serde(default)]
    pub equipment: Option<String>,
    /// Nombre actual del grupo de escaneo (sin distinguir mayúsculas).
    pub scan_group: String,
    /// Nuevo nombre del grupo de escaneo (actualiza `DeviceList` y `/Services/NameServer`).
    #[serde(default)]
    pub new_name: Option<String>,
    /// Nueva frecuencia de escaneo en milisegundos (`1..=86_400_000`; actualiza `DeviceProperties`).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
    /// Guardar en otro `.vdz` (ruta absoluta). Sin él, reescribe `path`.
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Sólo validar y calcular los cambios, sin escribir nada.
    #[serde(default)]
    pub dry_run: bool,
}

/// Resultado de `vdz_scangroup_edit`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzScanGroupEditResult {
    /// `.vdz` escrito (o que se escribiría con `dry_run`).
    pub path: PathBuf,
    /// `false` con `dry_run` o si no había nada que cambiar.
    pub written: bool,
    pub target: String,
    pub driver: String,
    pub equipment: String,
    pub scan_group: ScanGroupInfo,
    pub changes: Vec<ConfigChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}
