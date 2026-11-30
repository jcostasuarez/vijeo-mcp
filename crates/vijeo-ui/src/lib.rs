//! External automation of Vijeo-Designer, mimicking a user without the COM API.
//!
//! - [`ui::UiInstance`]: a `Vijeo-Frame.exe` launched as a standalone executable, driven via menu
//!   commands, dialogs ([`dialog`]), the Navigator tree ([`tree`]), and the Feedback Zone ([`feedback`]).
//! - [`process`]: locate, monitor, and terminate Vijeo processes.
//! - [`discover_installations`]: Vijeo-Designer installations from the Windows registry.

pub mod clipboard;
pub mod dialog;
pub mod feedback;
mod install;
pub mod process;
pub mod text;
pub mod tree;
pub mod ui;

pub use install::{discover_installations, xml_import_export_enabled};
