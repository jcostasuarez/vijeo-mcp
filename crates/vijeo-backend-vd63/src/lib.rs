//! Vijeo-Designer 6.x backend (verified for 6.3, parameterized via [`Vd6xProfile`] for future 6.2/6.4 profiles).

mod backend;
mod dataconv;
pub mod feedback;
pub mod profile;
pub mod toolchest;
mod ui_project;
mod xsd;

pub use backend::{Vd62Factory, Vd63Backend, Vd63Factory, Vd6xFactory};
pub use profile::{UiProfile, Vd6xProfile, VD62_PROFILE, VD62_UI_PROFILE, VD63_PROFILE, VD63_UI_PROFILE};
pub use vijeo_vdz::{
    actions, catalog, diff, drivers, format, langdb, lint, objects, panel_ops, peripherals, probe, render, render_png,
    reports, screens, script, subsystems, swx, tagdb, usage, validate, validator, varcsv, vdz, vdz_validate, vxml,
    widgets,
};
