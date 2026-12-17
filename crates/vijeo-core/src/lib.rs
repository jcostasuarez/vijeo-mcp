//! Version-independent core of the Vijeo-Designer MCP: domain types, capabilities,
//! errors, and the traits implemented by each backend (one per Vijeo version).
//!
//! The MCP layer only knows about this crate; everything version-specific lives in its backend.

mod backend;
mod capability;
mod domain;
mod error;
mod install;
mod suggest;
pub mod validate;

pub use backend::*;
pub use capability::*;
pub use domain::*;
pub use error::*;
pub use install::*;
pub use suggest::*;
