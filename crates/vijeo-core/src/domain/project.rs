use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ModelRef;

/// Identificador de un proyecto abierto en la sesión del MCP (no lo asigna Vijeo).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct ProjectId(pub u32);

impl std::fmt::Display for ProjectId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ProjectInfo {
    pub id: ProjectId,
    pub name: String,
    /// Ruta del `.vdz` del que se abrió o donde se guardó por última vez.
    pub path: Option<PathBuf>,
    /// Hay cambios hechos con el MCP que no están en el `.vdz` (lo editado a mano en la ventana de Vijeo no se
    /// detecta, pero project_save también lo guarda).
    pub dirty: bool,
    pub targets: Vec<TargetInfo>,
    /// Qué hizo Vijeo con la copia al abrirla (actualizar la versión, convertir un modelo no soportado…) y, al
    /// crear o guardar, dónde quedó el `.vdz`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// `.vdz` abierto en Vijeo para el usuario con `project_show_in_vijeo`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ShownProject {
    pub path: PathBuf,
    /// Nombre con el que aparece en la lista de proyectos de Vijeo.
    pub name: String,
    /// Proceso de Vijeo-Frame lanzado (del usuario: el MCP no lo controla).
    pub pid: u32,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ProjectSummary {
    pub id: ProjectId,
    pub name: String,
    pub path: Option<PathBuf>,
    /// PID del proceso `Vijeo-Frame.exe` que tiene abierto el proyecto.
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct TargetInfo {
    pub name: String,
    /// Modelo guardado y, en los modulares, la pantalla (`Model_HMIG3U:HMIDT351 (800x480)`; sin pantalla si
    /// su resolución la comparten varias).
    pub hmi_type: String,
    /// Modelo del catálogo que corresponde a `hmi_type`, si se reconoce.
    pub model: Option<ModelRef>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BuildResult {
    pub errors: i32,
    pub warnings: i32,
    pub duration_ms: u64,
    /// Errores y warnings con su texto, leídos de la ventana de salida de Vijeo.
    pub messages: Vec<BuildMessage>,
    /// Ventana de salida completa de esta compilación (sin líneas vacías ni separadores).
    pub output: Vec<String>,
    /// Por qué faltan los mensajes, si no se pudieron leer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_note: Option<String>,
    /// Qué hizo Vijeo con la copia al abrirla (actualizar la versión, convertir un modelo no soportado…).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MessageSeverity {
    Error,
    Warning,
}

/// Un error o warning de la ventana de salida (`Error 1331: [Driver] [X] requires Equipment Address.`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct BuildMessage {
    pub severity: MessageSeverity,
    /// Número de mensaje de Vijeo (`1331`).
    pub code: Option<u32>,
    /// Texto tras el código, con las rutas `[Driver] [X]` que indican el objeto afectado.
    pub text: String,
    /// Sección de la salida en la que aparece (`Target - HMI1`, `HMI1 - I/O`…).
    pub context: Option<String>,
}

/// Contenido actual de la ventana de salida de Vijeo.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct FeedbackLog {
    pub messages: Vec<BuildMessage>,
    pub output: Vec<String>,
}

/// Resultado de `vdz_copy`, `vdz_rename` y `vdz_delete`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzFileResult {
    /// El `.vdz` como queda (en `vdz_delete`, el que se mandó a la Papelera).
    pub path: PathBuf,
    /// Nombre del proyecto dentro del `.vdz` (el que se ve en Vijeo al abrirlo).
    pub name: String,
    /// Ruta anterior (renombrar) u origen (copiar).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<PathBuf>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Resultado de Export Project.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct XmlExportResult {
    /// `.vxml` escrito (XML público, `public.xsd`).
    pub path: PathBuf,
    /// Carpeta con las imágenes que referencia el XML (atributos `FileName`/`FilePath` con rutas absolutas).
    pub images_dir: Option<PathBuf>,
    pub images: usize,
    pub targets: usize,
    /// Paneles base de todos los targets.
    pub panels: usize,
}
