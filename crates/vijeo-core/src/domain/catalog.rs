use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ModelRef {
    pub internal_name: String,
    /// Nombre comercial.
    pub name: String,
    pub display: Option<String>,
}

/// Familia de HMI (`Targets.xml`).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct FamilyInfo {
    pub internal_name: String,
    pub name: String,
    pub default_model: Option<String>,
    pub model_count: usize,
}

/// Modelo de HMI del catálogo (`Models_*.xml`).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ModelInfo {
    /// Código interno que usa COM (`Model_HMIS5T`).
    pub internal_name: String,
    /// Nombre comercial (`HMIS5T(HMIS65/S85)`).
    pub name: String,
    /// Valor canónico para crear el target con la pantalla por defecto.
    pub hmi_type: String,
    pub family: String,
    pub family_name: Option<String>,
    /// Pantallas posibles en los modelos modulares (HMIGTU…).
    pub display_units: Vec<String>,
    pub default_display: Option<String>,
    pub screen_width: Option<u32>,
    pub screen_height: Option<u32>,
    pub target_os: Option<String>,
    pub download_types: Vec<String>,
    /// Tiene bloque `<SoMachine>` (se puede usar en proyectos de Machine Expert).
    pub somachine: bool,
    /// Tiene una segunda Ethernet (ETH2) aparte de la de descarga (`DualEthernetSupported`: HMIG2U, HMIG3U, HMIG3X).
    pub dual_ethernet: bool,
    /// Máscara de licencia que exige el modelo.
    pub required_key: u64,
    /// Se puede crear con el asistente de Vijeo: lo que dio `--probe-models` (`probe`) o, si no se probó,
    /// la regla (familia activa y licencia estándar).
    pub creatable: bool,
    /// Resultado de `--probe-models` para este modelo, si se probó.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe: Option<ProbeOutcome>,
}

/// Resultado de crear en vivo un target de un modelo (`vijeo-mcp --probe-models`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProbeOutcome {
    /// Vijeo creó el target con ese modelo y esa pantalla.
    Created,
    /// El asistente no lo ofrece, Vijeo crea otro modelo o lo rechaza con un aviso.
    Rejected,
    /// La prueba falló por otra causa (tiempo, caída de Vijeo): no dice nada del modelo.
    Failed,
}

/// Prueba en vivo de un modelo.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ModelProbe {
    pub internal_name: String,
    /// Lo que se pidió al asistente (pantalla por defecto en los modulares).
    pub hmi_type: String,
    pub outcome: ProbeOutcome,
    /// Motivo del rechazo o del fallo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ModelProbeReport {
    /// Fichero de caché donde quedó el resultado (lo lee el MCP al arrancar).
    pub cache: PathBuf,
    pub probed: Vec<ModelProbe>,
    /// Modelos que no se probaron, con el motivo (familia desactivada: el asistente no la ofrece).
    pub skipped: Vec<String>,
    pub duration_ms: u64,
}

/// Cómo pide el usuario un modelo de HMI.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ModelSelector {
    /// Código interno (`Model_HMIS5T`), nombre comercial (`HMIGTO5310`) o `hmi_type` completo
    /// (`Model_HMIG3U:HMIDT351 (800x480)`). Sin distinguir mayúsculas.
    pub model: String,
    /// Pantalla para modelos modulares (HMIGTU/GTUX): nombre exacto o su prefijo (`HMIDT351`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
}

/// Resultado de resolver un [`ModelSelector`] contra el catálogo.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ResolvedModel {
    pub model: ModelInfo,
    /// Valor exacto a pasar a `NewTarget`.
    pub hmi_type: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ModelFilter {
    /// Familia (nombre interno o comercial, sin distinguir mayúsculas).
    #[serde(default)]
    pub family: Option<String>,
    /// Sólo modelos que se pueden crear.
    #[serde(default)]
    pub creatable: Option<bool>,
    /// Texto a buscar en código, nombre comercial o pantallas.
    #[serde(default)]
    pub text: Option<String>,
}

/// Driver de comunicación instalado (`HMI IO\<id>_PDL.dll`).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct DriverInfo {
    /// Nombre del fichero sin `_PDL.dll` (`Schneider_Modbus_TCP`).
    pub id: String,
    pub file: String,
    /// Fabricante, deducido del prefijo del fichero.
    pub manufacturer: String,
    /// Protocolo, deducido del resto del nombre (`Modbus TCP`).
    pub protocol: String,
    /// `ethernet` / `serial` / `usb` / `fieldbus`, si el nombre lo indica.
    pub transport: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DriverFilter {
    /// Fabricante (subcadena, sin distinguir mayúsculas).
    #[serde(default)]
    pub manufacturer: Option<String>,
    /// ethernet / serial / usb / fieldbus.
    #[serde(default)]
    pub transport: Option<String>,
    /// Texto a buscar en id, fabricante o protocolo.
    #[serde(default)]
    pub text: Option<String>,
}
