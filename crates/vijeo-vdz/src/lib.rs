//! Motor binario offline puro en Rust para leer, validar, editar y renderizar proyectos
//! de Vijeo-Designer 6.3 (`.vdz` / `.SwxCF`) sin dependencias de UI ni del crate `windows`.

pub mod actions;
pub mod catalog;
pub mod diff;
pub mod drivers;
pub mod langdb;
pub mod lint;
pub mod objects;
pub mod panel_ops;
pub mod probe;
pub mod render;
pub mod render_png;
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
