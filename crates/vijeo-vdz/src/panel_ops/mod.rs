//! Operaciones de `panel_objects`, `panel_edit` y `panel_insert` tanto sobre objetos en portapapeles
//! ([`crate::objects::Clip`]) como directamente offline sobre `.SwxCF`.

use std::io::Cursor;

use vijeo_core::PanelObject;

use crate::screens::ScreenFile;

mod clip;
mod disk;
mod links;
mod offline_edit;
mod offline_insert;
mod status;

#[cfg(test)]
mod tests;

pub(super) type Cfb = cfb::CompoundFile<Cursor<Vec<u8>>>;

#[allow(unused_imports)]
pub use clip::{
    apply, count, create_insert, differences, edit_property_variables, edit_variables, free_name,
    has_property_edits, insert_property_variables, insert_variables, prepare_insert, realign,
    set_properties, shifted, summary, to_objects,
};
#[allow(unused_imports)]
pub use offline_edit::{edit_panel_offline, edit_panel_offline_with_frame};
pub use offline_insert::insert_panel_offline;

/// Resultado de [`edit_panel_offline`] / [`edit_panel_offline_with_frame`].
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct OfflinePanelEditResult {
    pub screen: ScreenFile,
    /// `true` si se escribieron los cambios en el `.SwxCF` (`false` con `dry_run`).
    pub applied: bool,
    /// Descripción de cada operación aplicada, en orden.
    pub changes: Vec<String>,
    /// Objetos del panel tras los cambios (con `dry_run`, como quedarían).
    pub objects: Vec<PanelObject>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

/// Resultado de [`insert_panel_offline`].
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct OfflinePanelInsertResult {
    pub screen: ScreenFile,
    /// `true` si se escribieron los cambios en el `.SwxCF` (`false` con `dry_run`).
    pub applied: bool,
    /// Descripción de cada inserción aplicada, en orden.
    pub changes: Vec<String>,
    /// Objetos del panel tras las inserciones (con `dry_run`, como quedarían).
    pub objects: Vec<PanelObject>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}
