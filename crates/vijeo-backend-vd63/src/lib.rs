//! Backend de Vijeo-Designer 6.3.

pub mod actions;
pub mod diff;
pub mod render;
pub mod subsystems;
mod backend;
pub mod catalog;
mod dataconv;
pub mod drivers;
mod feedback;
pub mod objects;
mod panel_ops;
pub mod lint;
pub mod probe;
pub mod reports;
pub mod script;
pub mod toolchest;
pub mod widgets;
pub mod swx;
pub mod screens;
pub mod langdb;
pub mod tagdb;
pub mod usage;
mod ui_project;
mod validate;
pub mod varcsv;
pub mod vdz_validate;
mod vdz;
pub mod vxml;
mod xsd;

pub use backend::{Vd63Backend, Vd63Factory};
