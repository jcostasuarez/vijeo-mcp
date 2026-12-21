//! Version-specific profiles for the Vijeo-Designer 6.x backend family (`6.2`, `6.3`, `6.4`, …).
//!
//! All `Main.ENU` menu command IDs, dialog/wizard control IDs, Navigator tree node names, and
//! wizard commercial-name overrides live here so adding a new Vijeo 6.x minor version (e.g. `6.2`
//! or `6.4`) only requires defining a [`Vd6xProfile`] overriding the fields that changed and
//! registering a [`crate::Vd6xFactory`] in `vijeo-mcp`.

use vijeo_core::{Support, Version};

/// Win32 menu command IDs (`Main.ENU`), dialog/wizard control IDs, and Navigator labels for a
/// specific Vijeo-Designer 6.x version.
#[derive(Debug, Clone, Copy)]
pub struct UiProfile {
    /// Short version label shown in error messages (e.g. `"6.3"`).
    pub version_label: &'static str,
    /// Product registry key segment for hints (e.g. `"Vijeo-Designer63"`).
    pub registry_product_key: &'static str,

    // Menu command IDs (`WM_COMMAND` to the main frame, from `MENU 1008` / context menus in `Main.ENU`).
    pub cmd_new_project: u16,
    pub cmd_save: u16,
    pub cmd_close_project: u16,
    pub cmd_build_all: u16,
    pub cmd_new_target: u16,
    pub cmd_import_variables: u16,
    pub cmd_export_project: u16,
    pub cmd_cut: u16,
    pub cmd_copy: u16,
    pub cmd_paste: u16,
    pub cmd_select_all: u16,
    pub cmd_new_panel: u16,
    pub cmd_insert: u16,
    pub cmd_equipment_config: u16,

    // Navigator tree and node labels.
    pub navigator_tree: i32,
    pub io_manager_node: &'static str,
    pub base_panels_node: &'static str,
    pub popup_windows_node: &'static str,

    // New Driver / Equipment Selection / Equipment Configuration dialog controls.
    pub new_driver_manufacturer: i32,
    pub new_driver_list: i32,
    pub equipment_list: i32,
    pub equip_ip: i32,
    pub equip_unit_id: i32,

    // Project upgrade and revision-history dialogs.
    pub conversion_checkbox: i32,
    pub revision_comment: i32,
    pub revision_label: i32,

    // File dialogs (`Save As` / `Open` / `Import Variables`).
    pub file_name: i32,
    pub file_type: i32,
    pub import_delimiter: i32,
    pub import_keep_existing: i32,
    pub import_overwrite: i32,

    // Create New Project / Create New Target wizard controls.
    pub wiz_project_name: i32,
    pub wiz_target_name: i32,
    pub wiz_target_type: i32,
    pub wiz_model: i32,
    pub wiz_next: i32,
    pub wiz_finish: i32,
}

/// Complete profile for a Vijeo-Designer 6.x minor release.
#[derive(Debug, Clone, Copy)]
pub struct Vd6xProfile {
    /// Backend identifier reported by `BackendFactory::id` and `BackendInfo::id` (e.g. `"vd63"`).
    pub id: &'static str,
    /// Backend identifier when running in pure offline mode (e.g. `"vd63-offline"`).
    pub offline_id: &'static str,
    /// Major version matched as `Support::Exact` (6).
    pub exact_major: u16,
    /// Minor version matched as `Support::Exact` (e.g. 3 for 6.3, 2 for 6.2, 4 for 6.4).
    pub exact_minor: u16,
    /// Minimum minor version of the same major line accepted as `Support::Compatible` (with unverified
    /// UI and binary-write capabilities gated until a dedicated `Exact` backend is registered).
    pub compatible_min_minor: u16,
    /// Maximum minor version accepted as `Support::Compatible` (`None` = any newer `6.x`).
    pub compatible_max_minor: Option<u16>,
    /// Public project XML schema path, relative to `Vijeo-Frame`.
    pub public_xsd: &'static str,
    /// Models whose New Target wizard label differs from the catalog display name.
    pub wizard_model_names: &'static [(&'static str, &'static str)],
    /// UI automation IDs and labels.
    pub ui: UiProfile,
}

impl Vd6xProfile {
    /// Evaluates how well this profile supports `version`.
    pub const fn support_for(&self, version: Version) -> Support {
        if version.major != self.exact_major {
            return Support::No;
        }
        if version.minor == self.exact_minor {
            return Support::Exact;
        }
        if version.minor >= self.compatible_min_minor {
            match self.compatible_max_minor {
                Some(max) if version.minor > max => Support::No,
                _ => Support::Compatible,
            }
        } else {
            Support::No
        }
    }

    /// Default version reported when running in pure offline mode (without an installation on disk).
    pub const fn offline_version(&self) -> Version {
        Version::new(self.exact_major, self.exact_minor, 0, 0)
    }
}

/// Verified UI profile for Vijeo-Designer 6.3 (`6.3.0.103`, `Main.ENU`).
pub const VD63_UI_PROFILE: UiProfile = UiProfile {
    version_label: "6.3",
    registry_product_key: "Vijeo-Designer63",

    cmd_new_project: 0xC095,
    cmd_save: 0xC098,
    cmd_close_project: 0xC09A,
    cmd_build_all: 0xC09E,
    cmd_new_target: 0xC418,
    cmd_import_variables: 0xC419,
    cmd_export_project: 0xC147,
    cmd_cut: 0xC03C,
    cmd_copy: 0xC03D,
    cmd_paste: 0xC03E,
    cmd_select_all: 0xC043,
    cmd_new_panel: 0xC065,
    cmd_insert: 0xC066,
    cmd_equipment_config: 0xC424,

    navigator_tree: 2001,
    io_manager_node: "IO Manager",
    base_panels_node: "Base Panels",
    popup_windows_node: "Popup Windows",

    new_driver_manufacturer: 4817,
    new_driver_list: 2584,
    equipment_list: 4826,
    equip_ip: 1000,
    equip_unit_id: 1002,

    conversion_checkbox: 10030,
    revision_comment: 11216,
    revision_label: 11217,

    file_name: 1148,
    file_type: 1136,
    import_delimiter: 6092,
    import_keep_existing: 6087,
    import_overwrite: 6088,

    wiz_project_name: 7032,
    wiz_target_name: 7072,
    wiz_target_type: 7061,
    wiz_model: 7062,
    wiz_next: 12324,
    wiz_finish: 12325,
};

/// Verified UI profile for Vijeo-Designer 6.2 (`6.2.9.36` SP9 / `6.2.0.458`, `Main.ENU`).
///
/// Menu command IDs and dialog control IDs match 6.3 except `cmd_export_project` (`0xC0A7` in
/// `Main.ENU` 6.2 Menu 1008/6112 vs `0xC147` in 6.3) and the registry product key (`Vijeo-Designer62B`
/// on SP9 / `Vijeo-Designer62` on base 6.2).
pub const VD62_UI_PROFILE: UiProfile = UiProfile {
    version_label: "6.2",
    registry_product_key: "Vijeo-Designer62B",
    cmd_export_project: 0xC0A7,
    ..VD63_UI_PROFILE
};

/// Verified backend profile for Vijeo-Designer 6.2 (`6.2.9.36` SP9).
///
/// Offers `Support::Exact` for `6.2.x` (`6.2.9.36` verified on `Main.ENU`, `ScriptEngine.dll`,
/// `TargetInfo`, `HMI IO`, `Toolchest`, `XML\public.xsd`, and `DataConverter.exe`).
pub const VD62_PROFILE: Vd6xProfile = Vd6xProfile {
    id: "vd62",
    offline_id: "vd62-offline",
    exact_major: 6,
    exact_minor: 2,
    compatible_min_minor: 2,
    compatible_max_minor: Some(2),
    public_xsd: r"XML\public.xsd",
    wizard_model_names: &[
        ("Model_Tablets", "Android"),
        ("Model_iOS", "iOS"),
    ],
    ui: VD62_UI_PROFILE,
};

/// Verified backend profile for Vijeo-Designer 6.3 (`6.3.0.103`).
///
/// Offers `Support::Exact` for `6.3.x` and `Support::Compatible` (read-only installation catalogs,
/// XSD/DataConverter helpers, and project config inspection; unverified UI/write operations gated)
/// for `6.2.x` and `6.4+` so those versions can be inspected safely until a dedicated exact profile
/// is verified and registered.
pub const VD63_PROFILE: Vd6xProfile = Vd6xProfile {
    id: "vd63",
    offline_id: "vd63-offline",
    exact_major: 6,
    exact_minor: 3,
    compatible_min_minor: 2,
    compatible_max_minor: None,
    public_xsd: r"XML\public.xsd",
    wizard_model_names: &[
        ("Model_Tablets", "Android"),
        ("Model_iOS", "iOS"),
        ("TARGET_HMI_P6", "Harmony P6 Box PN"),
    ],
    ui: VD63_UI_PROFILE,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vd63_profile_support_matrix() {
        assert_eq!(VD63_PROFILE.support_for(Version::new(6, 3, 0, 103)), Support::Exact);
        assert_eq!(VD63_PROFILE.support_for(Version::new(6, 2, 10, 0)), Support::Compatible);
        assert_eq!(VD63_PROFILE.support_for(Version::new(6, 4, 0, 1)), Support::Compatible);
        assert_eq!(VD63_PROFILE.support_for(Version::new(6, 1, 0, 0)), Support::No);
        assert_eq!(VD63_PROFILE.support_for(Version::new(5, 1, 0, 0)), Support::No);
        assert_eq!(VD63_PROFILE.support_for(Version::new(7, 0, 0, 0)), Support::No);
    }

    #[test]
    fn vd62_profile_support_matrix_and_deltas() {
        assert_eq!(VD62_PROFILE.support_for(Version::new(6, 2, 9, 36)), Support::Exact);
        assert_eq!(VD62_PROFILE.support_for(Version::new(6, 2, 0, 458)), Support::Exact);
        assert_eq!(VD62_PROFILE.support_for(Version::new(6, 3, 0, 103)), Support::No);
        assert_eq!(VD62_PROFILE.support_for(Version::new(6, 1, 0, 0)), Support::No);
        assert_eq!(VD62_PROFILE.ui.cmd_build_all, VD63_PROFILE.ui.cmd_build_all);
        assert_eq!(VD62_PROFILE.ui.cmd_export_project, 0xC0A7);
        assert_eq!(VD62_PROFILE.ui.version_label, "6.2");
    }
}
