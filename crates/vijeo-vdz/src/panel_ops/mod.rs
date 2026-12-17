//! `panel_objects`, `panel_edit`, and `panel_insert` operations both on clipboard objects
//! ([`crate::objects::Clip`]) and directly offline on `.SwxCF`.

use std::io::Cursor;

use vijeo_core::PanelObject;

use crate::screens::ScreenFile;

mod clip;
pub mod cross_vdz;
mod disk;
mod links;
pub(crate) use links::remap_node_panel_ids;
pub(crate) mod native_parts;
mod offline_edit;
mod offline_insert;
mod status;
pub(crate) use status::{comp_dir_of, max_object_id};
pub mod toolchest;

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
pub use cross_vdz::{
    copy_objects_from_vdz, import_panel_from_vdz, insert_image_offline, CrossVdzCopyOptions,
    CrossVdzPanelImportOptions, CrossVdzPanelImportResult,
};
#[allow(unused_imports)]
pub(crate) use disk::{clone_panel_lang_strings, panel_has_lang_string_ids};
#[cfg(test)]
pub(crate) use disk::collect_panel_string_ids;
#[allow(unused_imports)]
pub use offline_edit::{
    bring_to_front, edit_panel_offline, edit_panel_offline_with_frame, group, group_panel_objects, move_backward,
    move_forward, reorder_panel_object, send_to_back, ungroup, ungroup_panel_object, ZOrderOp, GUID_GROUP,
};
#[allow(unused_imports)]
pub use offline_insert::{insert_native_lists_offline, insert_panel_offline, OfflineNativeListInsert};
#[allow(unused_imports)]
pub use toolchest::{
    default_toolchest_dirs, insert_toolchest_part_offline, inspect_toolchest_part, list_toolchest_parts,
    resolve_toolchest_part_path, ToolchestBindableParam, ToolchestBitmapInfo, ToolchestInsertOptions,
    ToolchestPartEntry, ToolchestPartInfo, ToolchestPartKind, ToolchestSmartObjectInfo, ToolchestWidgetNode,
};

/// Result of [`edit_panel_offline`] / [`edit_panel_offline_with_frame`].
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct OfflinePanelEditResult {
    pub screen: ScreenFile,
    /// `true` if changes were written to `.SwxCF` (`false` on `dry_run`).
    pub applied: bool,
    /// Description of each applied operation, in order.
    pub changes: Vec<String>,
    /// Panel objects after the changes (with `dry_run`, as they would appear).
    pub objects: Vec<PanelObject>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

/// Result of [`insert_panel_offline`].
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct OfflinePanelInsertResult {
    pub screen: ScreenFile,
    /// `true` if changes were written to `.SwxCF` (`false` on `dry_run`).
    pub applied: bool,
    /// Description of each applied insertion, in order.
    pub changes: Vec<String>,
    /// Panel objects after the insertions (with `dry_run`, as they would appear).
    pub objects: Vec<PanelObject>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}
