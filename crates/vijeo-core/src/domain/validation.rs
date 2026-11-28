use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{default_true, MessageSeverity};

/// Resultado de validar un XML contra el `public.xsd` de la instalación.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct XmlValidation {
    pub path: PathBuf,
    pub schema: PathBuf,
    /// Sin errores (los warnings no cuentan) y bien formado.
    pub valid: bool,
    pub errors: usize,
    pub warnings: usize,
    /// El XML no está bien formado: la validación se paró en ese punto.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fatal: Option<String>,
    /// Todos los errores y warnings agrupados por mensaje (el mismo fallo se repite en cada objeto).
    pub summary: Vec<XmlIssueGroup>,
    /// Los primeros, en el orden del fichero.
    pub issues: Vec<XmlIssue>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct XmlIssue {
    pub severity: MessageSeverity,
    pub line: u32,
    pub column: u32,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct XmlIssueGroup {
    pub severity: MessageSeverity,
    pub message: String,
    pub count: usize,
    pub first_line: u32,
}

/// Un script revisado por `script_lint`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ScriptLint {
    pub target: String,
    /// Dónde está (`GraphicalPanels › Panel «Start» › Action 1 › Script`), o `script` si es un texto suelto.
    pub location: String,
    /// `ScriptType` del XML (`WindowScript`, `GlobalActionScript`…).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_type: Option<String>,
    pub lines: usize,
    /// Resultado del compilador de scripts de Vijeo: `true` compila, `false` no (sus errores van en `issues`), ausente
    /// si no se pudo comprobar (ver `compiler_note`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compiles: Option<bool>,
    /// Por qué no se comprobó con el compilador (usa objetos que el MCP todavía no le describe, o no se pudo lanzar).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compiler_note: Option<String>,
    pub issues: Vec<ScriptIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ScriptIssue {
    pub severity: MessageSeverity,
    /// Línea y columna dentro del script, desde 1.
    pub line: u32,
    pub column: u32,
    pub message: String,
}

// ---------------------------------------------------------------- validación estática offline (.vdz / .SwxCF)

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ValidationDiagnostic {
    pub severity: DiagnosticSeverity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<u32>,
    pub rule: String,
    pub target: String,
    pub location: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ValidationReport {
    pub valid: bool,
    pub errors: usize,
    pub warnings: usize,
    pub info: usize,
    pub targets_checked: Vec<String>,
    pub diagnostics: Vec<ValidationDiagnostic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ValidateOptions {
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default = "default_true")]
    pub include_unused: bool,
    #[serde(default = "default_true")]
    pub include_scripts: bool,
}

impl Default for ValidateOptions {
    fn default() -> Self {
        Self { target: None, include_unused: true, include_scripts: true }
    }
}
