//! Pure Rust offline binary engine to read, validate, edit, and render
//! Vijeo-Designer 6.3 projects (`.vdz` / `.SwxCF`) without UI dependencies or the `windows` crate.

pub mod actions;
pub mod catalog;
pub mod diff;
pub mod drivers;
pub mod format;
pub mod langdb;
pub mod lint;
pub mod metadata;
pub mod objects;
pub mod panel_ops;
pub mod peripherals;
pub mod probe;
pub mod render;
pub mod render_png;
pub mod repair;
pub mod reports;
pub mod screens;
pub mod script;
pub mod subsystems;
pub mod swx;
pub mod tagdb;
pub mod usage;
pub mod validate;
pub mod validator;
pub mod varcsv;
pub mod vdz;
pub mod vdz_validate;
pub mod vxml;
pub mod widgets;
