use serde::Serialize;

use crate::Capability;

/// MCP errors. Each variant carries the context needed for the model to understand what failed.
#[derive(Debug, Clone, thiserror::Error)]
pub enum VijeoError {
    #[error("Vijeo-Designer is not installed or no usable installation was found: {0}")]
    NotInstalled(String),
    #[error("operation {op} timed out after {ms} ms; the project may be in an inconsistent state: inspect it with project_info or close it with discard=true")]
    Timeout { op: String, ms: u64 },
    #[error("Vijeo opened a dialog \"{title}\" that the MCP does not know how to handle: {text}")]
    ModalDialog { title: String, text: String },
    #[error("invalid argument \"{field}\": {reason}")]
    InvalidArgument { field: String, reason: String },
    #[error("capability {capability} is not available in Vijeo-Designer {version}: {reason}")]
    Unsupported { capability: Capability, version: String, reason: String },
    #[error("the Vijeo-Designer process terminated unexpectedly during {op}")]
    ServerCrashed { op: String },
    #[error("no open project with id {0}")]
    ProjectNotFound(u32),
    #[error("target \"{0}\" does not exist in the project")]
    TargetNotFound(String),
    #[error("limit reached: {0}")]
    Limit(String),
    #[error("operation refused: {0}")]
    Refused(String),
    #[error("I/O error at {path}: {message}")]
    Io { path: String, message: String },
    #[error("internal error: {0}")]
    Internal(String),
}

impl VijeoError {
    /// Stable error code seen by the model in the tool result.
    pub fn code(&self) -> &'static str {
        match self {
            VijeoError::NotInstalled(_) => "not_installed",
            VijeoError::Timeout { .. } => "timeout",
            VijeoError::ModalDialog { .. } => "modal_dialog",
            VijeoError::InvalidArgument { .. } => "invalid_argument",
            VijeoError::Unsupported { .. } => "unsupported",
            VijeoError::ServerCrashed { .. } => "server_crashed",
            VijeoError::ProjectNotFound(_) => "project_not_found",
            VijeoError::TargetNotFound(_) => "target_not_found",
            VijeoError::Limit(_) => "limit",
            VijeoError::Refused(_) => "refused",
            VijeoError::Io { .. } => "io",
            VijeoError::Internal(_) => "internal",
        }
    }

    pub fn invalid(field: impl Into<String>, reason: impl Into<String>) -> Self {
        VijeoError::InvalidArgument { field: field.into(), reason: reason.into() }
    }

    pub fn io(path: impl AsRef<std::path::Path>, err: impl std::fmt::Display) -> Self {
        VijeoError::Io { path: path.as_ref().display().to_string(), message: err.to_string() }
    }

    pub fn to_report(&self) -> ErrorReport {
        ErrorReport { code: self.code(), message: self.to_string() }
    }
}

/// Serialized error representation for a tool result (`is_error = true`).
#[derive(Debug, Clone, Serialize)]
pub struct ErrorReport {
    pub code: &'static str,
    pub message: String,
}

pub type VijeoResult<T> = Result<T, VijeoError>;
