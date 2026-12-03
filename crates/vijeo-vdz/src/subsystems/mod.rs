//! Offline decoders and editors for Vijeo-Designer 6.3 Security, Recipes, and Data Logging streams.
//!
//! # Stream layouts (verified against `cosas.SwxCF`, `McpAlarmas.vdz`, `McpCarpetas.vdz`, `McpDosTargets.vdz`)
//!
//! ## 1. Security / Users
//! - **`/Document`** (`PFUtility.dll`, `CUserDatabase::SerializeUserDatabase`):
//!   Project-level user table stored after the document header (16-byte GUID, 6×`u32`, 4×MFC `CString`,
//!   3×`u32`, `f32`, `u32`):
//!   `next_user_id: u32 | user_count: u32 | user_count × (id: u32, name: CString, desc: CString, password_hash: CString) | fp_count: u32 | ...`
//! - **`/Targets/Target N/Component M/SecurityManagerStorage/SecurityManagerStream`** (`HMIManagers.dll`, `CSecurityManager`):
//!   `version: u16 (8..=9) | key_encrypted: BSTR | header_flags: [u8; 25] | group_count: u8 | group_count × (name: BSTR, flags: [u8; 7..=8]) | user_count: u8 | users | tail (38B)`
//!   - `header_flags[21..25]`: `secured_object_display` (`0=Normal, 1=LockIcon, 2=GrayOut, 3=Invisible`), `webgate_security` (`0..=1`), `data_manager_security` (`0=DenyAccess, 1=UseSecurity, 2=Anonymous`), `download_security` (`0..=1`).
//!   - Group `raw_flags`: `[0..2]` `level: u16 LE`, `[2]` `webgate_security` (`0=Denied, 1=Read, 2=ReadWrite`), `[3]` `data_manager_security` (`0=Denied, 1=Read, 2=ReadWrite, 3=ReadWriteDelete`), `[4]` `download_security` (`0=Denied, 1=Allowed`), `[5]` `authentication` (`0=PwdOnly, 1=FpOnly, 2=PwdOrFp, 3=PwdAndFp`, project-level 8B mode only), followed by 2×`u8` (Design'Air / Design'Air Plus).
//!   - `tail`: `u8 usb_media_install | u16 mgr_en | 7×(u16 en, u16 val) password policy | u8 remote_mobile | u8 air_plus | 0x1CED50DA | u8(0)`.
//! - **Password hash** (`PFUtility.dll`, `CPFUtility::GetSecurityHash`):
//!   Empty password is stored as `""`. Non-empty password is hashed with SHA-1 over the low byte of
//!   each UTF-16 code unit using custom IV `(0x59A52301, 0xEFC24989, 0x98EADCF4, 0x703C5413, 0xE3D2EFF0)`,
//!   standard K constants, and a 32-bit length trailer written twice (`BE32(bit_len) || BE32(bit_len)`),
//!   formatted as 40 lowercase hex characters. Verified 100% against `user1`/`user2`/`user3` in `cosas.SwxCF`.
//!
//! ## 2. Recipes
//! - **`/Targets/Target N/Component M/RecipeGroups/RecipeGroupManager`**:
//!   `0xEFEFEFEF` TLV chunk `0x0C1C` containing COM `VARIANT`-typed properties (`u16 prop_id | u8 vt | value`,
//!   where `vt=2` is `u16`, `vt=3` is `u32`, `vt=8` is `u32 byte_len + UTF-16LE` without NUL).
//!   Lists group stream names (`0x0C21`, e.g. `UniqueName0`) and recipe controls (`0x0C26`).
//! - **`/Targets/Target N/Component M/RecipeGroups/<UniqueNameK>`**:
//!   Outer chunk `0x0D34` wrapping:
//!   - `0x0C80`: group metadata (`0x0C82` name, `0x0C83` id, `0x0C86` label LangID, `0x0C8B`/`0x0C8C` parison flags)
//!   - `0x0CB2`: recipes (`0x0CB6` recipe count, `0x0CB7` ingredient count, per-recipe `0x0CB3` name, `0x0CB4` id, `0x0CB9` label LangID, `0x0CB5` × ingredient values)
//!   - `0x0CE4`: ingredients (`0x0CE7` count, per-ingredient `0x0CEA` label LangID)
//!
//! ## 3. Data Logging
//! - **`/Targets/Target N/Component M/DataLogging/DataLoggingStream`**:
//!   `version: u8 (6) | u32 | group_count: u8 | group_count × LoggingGroup | tail(14B)`
//!   Each `LoggingGroup`: `name: BSTR | sampling_type: u8 (0=Periodic, 1=Trigger) | deviation: f32 | [trigger_cond: u8, trigger: CExpression, has_status: u8, [status: CExpression]] | interval_sec: u32 | storage_type: u8 | ram_records: u16 | file_limit: u8 | num_days: u16 | num_files_to_keep: u16 | u8 | 0x1CED50DA`


mod data_logging;
mod recipes;
pub mod resources;
mod security;

use std::io::Cursor;

use cfb::CompoundFile;
use serde::{Deserialize, Serialize};
use vijeo_core::{VijeoError, VijeoResult};

use crate::swx;
use crate::widgets::bin::{Reader, Writer};

pub use crate::tagdb::{
    read_alarm_groups, AlarmBehavior, AlarmDataSharing, AlarmGroupChanges, AlarmGroupDeleted, AlarmGroupInfo,
    AlarmUpdateDynamicText,
};
pub use data_logging::{edit_data_logging_offline, read_data_logging, DataLogEditOp, DataLogEditOutcome};
pub use recipes::{
    add_ingredient, add_recipe_group, delete_recipe_group, edit_ingredient, edit_recipe_group, edit_recipe_manager,
    edit_recipes_offline, read_recipes, read_recipes_detailed, remove_ingredient, AddIngredientSpec,
    IngredientChanges, IngredientSelector, NewRecipeIngredient, RecipeDetails, RecipeDownloadLocation, RecipeEditOp,
    RecipeEditOutcome, RecipeGroupChanges, RecipeGroupDeleted, RecipeGroupDetails, RecipeGroupType,
    RecipeIngredientDetails, RecipeManagerChanges, RecipeSendMode, RecipesDetailedReport,
};
pub use resources::{
    add_color_resource, add_image_resource, add_text_resource, delete_color_resource, delete_image_resource,
    delete_text_resource, edit_color_resource, edit_image_resource, edit_text_resource, list_resources,
    list_resources_vdz, parse_bitmap_manager, parse_resource_manager, serialize_bitmap_manager,
    serialize_resource_manager, ColorResourceEdit, ColorResourceInfo, ColorResourceState, ColorResourceStateOp,
    ColorStateInput, FontResourceInfo, ImageResourceEdit, ImageResourceInfo, ImageResourceState, ImageResourceStateOp,
    ImageSource, ImageStateInput, ManagedBitmapInfo, RawBitmapDerived, RawBitmapManager, RawBitmapOriginal, RawBstr,
    RawColorLibrary, RawImageLibrary, RawImageWidget, RawResourceManager, RawRmRow, RawRmWidget, RawTextLibrary,
    ResourceLibrarySummary, TextResourceEdit, TextResourceInfo, TextResourceState, TextResourceStateOp, TextStateInput,
};
pub use security::{
    add_group, add_group_with_privileges, add_user, decode_group_privileges, read_security,
    read_security_target_flags, remove_group, remove_user, set_group, set_password_policy, set_security_config,
    set_user, vijeo_password_hash, PasswordPolicyChanges, SecurityConfigChanges, SecurityGroupChanges,
    SecurityGroupPrivileges, SecurityTargetFlags,
};

pub(super) type Cfb = CompoundFile<Cursor<Vec<u8>>>;

pub(super) const END_MARK: u32 = 0x1CED_50DA;
pub(super) const CHUNK_MAGIC: u32 = 0xEFEF_EFEF;

// ============================================================================
// Public data structures (re-exported from vijeo-core)
// ============================================================================

pub use vijeo_core::{
    DataLogGroup, DataLoggingReport, PasswordPolicy, Recipe, RecipeControl, RecipeGroup, RecipeIngredient, RecipesReport, SecurityConfig, SecurityGroup, SecurityReport, SecurityUser,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubsystemsReport {
    pub security: SecurityReport,
    pub recipes: RecipesReport,
    pub data_logging: DataLoggingReport,
    pub resources: ResourceLibrarySummary,
}

// ============================================================================
// Internal CFB stream discovery helpers
// ============================================================================

pub(super) fn target_base(cfb: &Cfb, target_index: usize) -> VijeoResult<String> {
    let storage = swx::target_storages(cfb)
        .into_iter()
        .nth(target_index)
        .ok_or_else(|| VijeoError::Internal(format!("target index {target_index} out of range")))?;
    Ok(format!("/Targets/{storage}"))
}

pub(super) fn find_target_stream(cfb: &Cfb, target_index: usize, suffix: &str) -> VijeoResult<Option<String>> {
    let base = target_base(cfb, target_index)?;
    let Ok(entries) = cfb.walk_storage(&base) else {
        return Ok(None);
    };
    Ok(entries
        .filter(|e| e.is_stream())
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .find(|p| p.ends_with(suffix)))
}

pub(super) fn find_target_storage(cfb: &Cfb, target_index: usize, suffix: &str) -> VijeoResult<Option<String>> {
    let base = target_base(cfb, target_index)?;
    let Ok(entries) = cfb.walk_storage(&base) else {
        return Ok(None);
    };
    Ok(entries
        .filter(|e| e.is_storage())
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .find(|p| p.ends_with(suffix)))
}

pub(super) fn write_cstring(w: &mut Writer, s: &str) {
    w.bytes(&[0xFF, 0xFE, 0xFF]);
    let units: Vec<u16> = s.encode_utf16().collect();
    let len = units.len();
    if len < 0xFF {
        w.u8(len as u8);
    } else if len < 0xFFFF {
        w.u8(0xFF);
        w.u16(len as u16);
    } else {
        w.u8(0xFF);
        w.u16(0xFFFF);
        w.u32(len as u32);
    }
    for u in units {
        w.u16(u);
    }
}

/// Reads a Recipe-style BSTR: `u32 byte_len` + UTF-16LE (NO trailing NUL).
pub(super) fn read_recipe_bstr(r: &mut Reader) -> Result<String, String> {
    let at = r.p;
    let n = r.u32()? as usize;
    if n == 0 {
        return Ok(String::new());
    }
    if !n.is_multiple_of(2) || n > 0x10_0000 {
        return Err(format!("Recipe BSTR invalid length {n} at {at:#x}"));
    }
    let raw = r.bytes(n)?;
    let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    // Strip optional trailing NUL if present.
    let trimmed = if units.last() == Some(&0) { &units[..units.len() - 1] } else { &units[..] };
    String::from_utf16(trimmed).map_err(|_| format!("Recipe BSTR invalid UTF-16 at {at:#x}"))
}


// ============================================================================
// 4. Unified helper
// ============================================================================

/// Reads Security, Recipes, Data Logging, and Resource Library subsystems for `target_index` in one call.
pub fn read_subsystems(cfb: &mut Cfb, target_index: usize) -> VijeoResult<SubsystemsReport> {
    Ok(SubsystemsReport {
        security: read_security(cfb, target_index)?,
        recipes: read_recipes(cfb, target_index)?,
        data_logging: read_data_logging(cfb, target_index)?,
        resources: list_resources(cfb, target_index)?,
    })
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::data_logging::{parse_data_logging_raw, serialize_data_logging_raw};
    use super::recipes::{parse_recipe_group_raw, parse_recipe_manager_raw, serialize_recipe_group_raw, serialize_recipe_manager_raw};
    use super::security::{parse_security_manager, parse_user_db, serialize_security_manager, serialize_user_db};
    use super::*;
    use std::path::PathBuf;

    fn corpus(rel: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus").join(rel)
    }

    #[test]
    fn password_hash_matches_vijeo63_ground_truth() {
        assert_eq!(vijeo_password_hash("user1"), "a0cc8c3ee29677dc076af1f85a1fc03e7f29c741");
        assert_eq!(vijeo_password_hash("user3"), "cccdfd33e1d1dc3c7d05e7461025749050b47282");
        assert_eq!(vijeo_password_hash(""), "");
    }

    #[test]
    fn cosas_security_recipes_and_data_logging() {
        let path = corpus("cosas/cosas.SwxCF");
        if !path.exists() {
            return;
        }
        let mut cfb = swx::open_swx(&path).expect("open cosas.SwxCF");
        let report = read_subsystems(&mut cfb, 0).expect("read_subsystems");

        // --- Security ---
        let sec = &report.security;
        assert!(sec.enabled);
        assert_eq!(sec.key_encrypted, "3d782bb67c4c797ea1e023680f7781b3d9331539");
        let group_names: Vec<&str> = sec.groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(group_names, vec!["SecurityGroup01", "SecurityGroup02", "SecurityGroup03", "SecurityGroup04"]);
        assert_eq!(sec.users.len(), 3);

        let u1 = sec.users.iter().find(|u| u.name == "user1").expect("user1");
        assert_eq!(u1.id, 0);
        assert!(u1.has_password);
        assert_eq!(u1.password_hash, vijeo_password_hash("user1"));
        assert_eq!(u1.group.as_deref(), Some("SecurityGroup04"));

        let u2 = sec.users.iter().find(|u| u.name == "user2").expect("user2");
        assert_eq!(u2.id, 1);
        assert!(!u2.has_password);
        assert_eq!(u2.password_hash, "");
        assert_eq!(u2.group.as_deref(), Some("SecurityGroup04"));

        let u3 = sec.users.iter().find(|u| u.name == "user3").expect("user3");
        assert_eq!(u3.id, 2);
        assert!(u3.has_password);
        assert_eq!(u3.password_hash, vijeo_password_hash("user3"));
        assert_eq!(u3.group.as_deref(), Some("SecurityGroup03"));

        let policy = sec.password_policy.as_ref().expect("password policy");
        assert_eq!(policy.expire_after_days, 30);
        assert_eq!(policy.max_attempts, 3);
        assert_eq!(policy.min_length, 6);
        assert_eq!(policy.compare_previous, 3);

        // --- Recipes ---
        let rec = &report.recipes;
        assert_eq!(rec.groups.len(), 3);
        assert_eq!(rec.controls.len(), 2);
        assert!(!rec.controls[0].is_parison);
        assert!(rec.controls[1].is_parison);

        assert_eq!(rec.groups[0].name, "RecipeGroup1");
        assert_eq!(rec.groups[0].recipes.len(), 7);
        assert_eq!(rec.groups[0].ingredients.len(), 5);
        assert_eq!(rec.groups[0].ingredients[0].label.as_deref(), Some("New1"));
        assert_eq!(rec.groups[0].ingredients[4].label.as_deref(), Some("New5"));

        assert_eq!(rec.groups[1].name, "RecipeGroup2");
        assert_eq!(rec.groups[1].recipes.len(), 1);
        assert_eq!(rec.groups[1].ingredients.len(), 1);

        assert_eq!(rec.groups[2].name, "ParisonGroup3");
        assert!(rec.groups[2].is_parison);
        assert_eq!(rec.groups[2].recipes.len(), 4);
        assert_eq!(rec.groups[2].ingredients.len(), 1);
        assert_eq!(rec.groups[2].ingredients[0].label.as_deref(), Some("sdasa"));

        // --- Data Logging ---
        let dl = &report.data_logging;
        assert_eq!(dl.flush_time, "00:00");
        assert_eq!(dl.start_of_day, "00:00");
        assert_eq!(dl.groups.len(), 2);

        assert_eq!(dl.groups[0].name, "LoggingGroup01");
        assert_eq!(dl.groups[0].sampling_type, "Periodic");
        assert_eq!(dl.groups[0].interval_seconds, 180);
        assert_eq!(dl.groups[0].storage_type, "SRAMANDFILE");
        assert_eq!(dl.groups[0].ram_records, 100);
        assert_eq!(dl.groups[0].file_limit, "Days");
        assert_eq!(dl.groups[0].num_days, 7);
        assert_eq!(dl.groups[0].num_files_to_keep, 10);

        assert_eq!(dl.groups[1].name, "LoggingGroup02");
        assert_eq!(dl.groups[1].sampling_type, "Trigger");
        assert_eq!(dl.groups[1].trigger_condition.as_deref(), Some("WhenTrue"));
        assert_eq!(dl.groups[1].trigger_variable.as_deref(), Some("TagDB.sada"));
        assert_eq!(dl.groups[1].status_variable.as_deref(), Some("TagDB.sada"));
        assert_eq!(dl.groups[1].interval_seconds, 60);
    }

    #[test]
    fn security_streams_roundtrip_byte_exact_and_edit_users() {
        let path = corpus("cosas/cosas.SwxCF");
        if !path.exists() {
            return;
        }
        let mut cfb = swx::open_swx(&path).expect("open cosas.SwxCF");

        // Byte-exact roundtrip check on /Document and SecurityManagerStream.
        let orig_doc = swx::stream(&mut cfb, "/Document").unwrap();
        let parsed_doc = parse_user_db(&orig_doc).unwrap();
        assert_eq!(serialize_user_db(&parsed_doc), orig_doc);

        let mgr_path = find_target_stream(&cfb, 0, "/SecurityManagerStorage/SecurityManagerStream").unwrap().unwrap();
        let orig_mgr = swx::stream(&mut cfb, &mgr_path).unwrap();
        let parsed_mgr = parse_security_manager(&orig_mgr).unwrap();
        assert_eq!(serialize_security_manager(&parsed_mgr), orig_mgr);

        // Add user4, update password & group, then remove user4.
        let added = add_user(&mut cfb, 0, "user4", "secret4", "Operator", Some("SecurityGroup01")).unwrap();
        assert_eq!(added.id, 3);
        assert_eq!(added.password_hash, vijeo_password_hash("secret4"));
        assert_eq!(added.group.as_deref(), Some("SecurityGroup01"));

        let sec = read_security(&mut cfb, 0).unwrap();
        assert_eq!(sec.users.len(), 4);

        let updated = set_user(&mut cfb, 0, "user4", Some(""), Some("No pass"), Some(Some("SecurityGroup02"))).unwrap();
        assert!(!updated.has_password);
        assert_eq!(updated.description, "No pass");
        assert_eq!(updated.group.as_deref(), Some("SecurityGroup02"));

        assert!(remove_user(&mut cfb, 0, "user4").unwrap());
        assert!(!remove_user(&mut cfb, 0, "user4").unwrap());
        let sec_after = read_security(&mut cfb, 0).unwrap();
        assert_eq!(sec_after.users.len(), 3);
    }

    #[test]
    fn empty_subsystems_handled_cleanly_across_corpus() {
        for rel in ["McpAlarmas.vdz", "McpCarpetas.vdz", "McpDosTargets.vdz"] {
            let path = corpus(rel);
            if !path.exists() {
                continue;
            }
            let mut cfb = swx::open_vdz(&path).expect("open vdz");
            let report = read_subsystems(&mut cfb, 0).expect("read_subsystems");
            assert!(!report.security.enabled, "{rel} should have security disabled");
            assert!(report.security.users.is_empty());
            assert!(report.recipes.groups.is_empty());
            assert_eq!(report.data_logging.groups.len(), 1);
            assert_eq!(report.data_logging.groups[0].name, "LoggingGroup01");
        }
    }

    #[test]
    fn recipes_roundtrip_byte_exact_and_crud() {
        let path = corpus("cosas/cosas.SwxCF");
        if !path.exists() {
            return;
        }
        let mut cfb = swx::open_swx(&path).expect("open cosas.SwxCF");

        // 1. Byte-exact roundtrip on RecipeGroupManager and every UniqueNameK stream.
        let storage = find_target_storage(&cfb, 0, "/RecipeGroups").unwrap().unwrap();
        let mgr_bytes = swx::stream(&mut cfb, &format!("{storage}/RecipeGroupManager")).unwrap();
        let raw_mgr = parse_recipe_manager_raw(&mgr_bytes).unwrap();
        assert_eq!(serialize_recipe_manager_raw(&raw_mgr), mgr_bytes, "RecipeGroupManager byte-exact roundtrip");

        for sname in ["UniqueName0", "UniqueName1", "UniqueName2"] {
            let bytes = swx::stream(&mut cfb, &format!("{storage}/{sname}")).unwrap();
            let raw_grp = parse_recipe_group_raw(sname, &bytes).unwrap();
            assert_eq!(serialize_recipe_group_raw(&raw_grp), bytes, "{sname} byte-exact roundtrip");
        }

        // 2. Dry-run must not mutate CFB.
        let dry_ops = vec![RecipeEditOp::AddRecipe {
            group: "RecipeGroup1".into(),
            name: "DryRunRecipe".into(),
            label: Some("Dry Label".into()),
            values: vec!["10".into(), "20".into(), "30".into(), "40".into(), "50".into()],
        }];
        let dry_out = edit_recipes_offline(&mut cfb, 0, &dry_ops, true).unwrap();
        assert_eq!(dry_out.changes.len(), 1);
        assert!(dry_out.warnings.is_empty());
        assert_eq!(read_recipes(&mut cfb, 0).unwrap().groups[0].recipes.len(), 7);

        // 3. AddRecipe (with padding warning), SetRecipe (label + values), RenameGroup, DeleteRecipe.
        let ops = vec![
            RecipeEditOp::AddRecipe {
                group: "RecipeGroup1".into(),
                name: "Recipe8".into(),
                label: Some("Receta Ocho".into()),
                values: vec!["1".into(), "2".into()],
            },
            RecipeEditOp::SetRecipe {
                group: "RecipeGroup1".into(),
                name: "Recipe8".into(),
                label: Some("Receta 8 Editada".into()),
                values: Some(vec!["11".into(), "22".into(), "33".into(), "44".into(), "55".into()]),
            },
            RecipeEditOp::RenameGroup {
                group: "RecipeGroup2".into(),
                new_name: "RenamedGroup2".into(),
                label: Some("Grupo 2 Renombrado".into()),
            },
            RecipeEditOp::DeleteRecipe {
                group: "ParisonGroup3".into(),
                name: "Recipe2".into(),
            },
        ];
        let out = edit_recipes_offline(&mut cfb, 0, &ops, false).unwrap();
        assert_eq!(out.changes.len(), 4);
        assert_eq!(out.warnings.len(), 1); // padded 2 -> 5 ingredients

        // Verify readback after mutations.
        let rec = read_recipes(&mut cfb, 0).unwrap();
        assert_eq!(rec.groups[0].recipes.len(), 8);
        let r8 = rec.groups[0].recipes.iter().find(|r| r.name == "Recipe8").expect("Recipe8");
        assert_eq!(r8.id, 8);
        assert_eq!(r8.label.as_deref(), Some("Receta 8 Editada"));
        assert_eq!(r8.values, vec!["11", "22", "33", "44", "55"]);

        assert_eq!(rec.groups[1].name, "RenamedGroup2");
        assert_eq!(rec.groups[1].label.as_deref(), Some("Grupo 2 Renombrado"));

        assert_eq!(rec.groups[2].recipes.len(), 3);
        assert!(rec.groups[2].recipes.iter().all(|r| r.name != "Recipe2"));

        // Re-verify byte-exact roundtrip on mutated streams.
        for sname in ["UniqueName0", "UniqueName1", "UniqueName2"] {
            let bytes = swx::stream(&mut cfb, &format!("{storage}/{sname}")).unwrap();
            let raw_grp = parse_recipe_group_raw(sname, &bytes).unwrap();
            assert_eq!(serialize_recipe_group_raw(&raw_grp), bytes, "{sname} post-edit roundtrip");
        }

        // Delete Recipe8 and verify count returns to 7.
        let del_out = edit_recipes_offline(
            &mut cfb,
            0,
            &[RecipeEditOp::DeleteRecipe { group: "RecipeGroup1".into(), name: "Recipe8".into() }],
            false,
        )
        .unwrap();
        assert_eq!(del_out.changes.len(), 1);
        assert_eq!(read_recipes(&mut cfb, 0).unwrap().groups[0].recipes.len(), 7);
    }

    #[test]
    fn data_logging_roundtrip_byte_exact_and_crud() {
        let path = corpus("cosas/cosas.SwxCF");
        if !path.exists() {
            return;
        }
        let mut cfb = swx::open_swx(&path).expect("open cosas.SwxCF");

        // 1. Byte-exact roundtrip on cosas.SwxCF DataLoggingStream.
        let dl_path = find_target_stream(&cfb, 0, "/DataLogging/DataLoggingStream").unwrap().unwrap();
        let orig_bytes = swx::stream(&mut cfb, &dl_path).unwrap();
        let raw_dl = parse_data_logging_raw(&orig_bytes).unwrap();
        assert_eq!(serialize_data_logging_raw(&raw_dl), orig_bytes, "DataLoggingStream byte-exact roundtrip");

        // Also verify byte-exact roundtrip on other corpus files.
        for rel in ["McpAlarmas.vdz", "McpCarpetas.vdz", "McpDosTargets.vdz"] {
            let p = corpus(rel);
            if !p.exists() {
                continue;
            }
            let mut vdz = swx::open_vdz(&p).expect("open vdz");
            if let Some(sp) = find_target_stream(&vdz, 0, "/DataLogging/DataLoggingStream").unwrap() {
                let b = swx::stream(&mut vdz, &sp).unwrap();
                let parsed = parse_data_logging_raw(&b).unwrap();
                assert_eq!(serialize_data_logging_raw(&parsed), b, "{rel} DataLoggingStream byte-exact roundtrip");
            }
        }

        // 2. Dry-run must not mutate CFB.
        let dry_out = edit_data_logging_offline(
            &mut cfb,
            0,
            &[DataLogEditOp::AddGroup {
                name: "DryGroup".into(),
                sampling_type: None,
                interval_sec: Some(30),
                deviation: None,
                storage_type: None,
                ram_records: None,
                file_limit: None,
                num_days: None,
                num_files_to_keep: None,
            }],
            true,
        )
        .unwrap();
        assert_eq!(dry_out.changes.len(), 1);
        assert_eq!(swx::stream(&mut cfb, &dl_path).unwrap(), orig_bytes);

        // 3. AddGroup, SetGroup (both Periodic and preserving Trigger), SetSchedule, DeleteGroup.
        let ops = vec![
            DataLogEditOp::AddGroup {
                name: "LoggingGroup03".into(),
                sampling_type: Some("Periodic".into()),
                interval_sec: Some(15),
                deviation: Some(1.5),
                storage_type: Some("FILE".into()),
                ram_records: Some(250),
                file_limit: Some("Records".into()),
                num_days: Some(14),
                num_files_to_keep: Some(20),
            },
            DataLogEditOp::SetGroup {
                name: "LoggingGroup02".into(),
                new_name: Some("LoggingGroup02Renamed".into()),
                sampling_type: None, // preserves Trigger + expressions
                interval_sec: Some(120),
                deviation: Some(0.25),
                storage_type: Some("SRAM".into()),
                ram_records: Some(500),
                file_limit: None,
                num_days: None,
                num_files_to_keep: Some(5),
            },
            DataLogEditOp::SetSchedule {
                flush_time: Some("02:30".into()),
                start_of_day: Some("06:00".into()),
            },
        ];
        let out = edit_data_logging_offline(&mut cfb, 0, &ops, false).unwrap();
        assert_eq!(out.changes.len(), 4);
        assert!(out.warnings.is_empty());

        let dl = read_data_logging(&mut cfb, 0).unwrap();
        assert_eq!(dl.flush_time, "02:30");
        assert_eq!(dl.start_of_day, "06:00");
        assert_eq!(dl.groups.len(), 3);

        let g2 = &dl.groups[1];
        assert_eq!(g2.name, "LoggingGroup02Renamed");
        assert_eq!(g2.sampling_type, "Trigger");
        assert_eq!(g2.trigger_variable.as_deref(), Some("TagDB.sada"));
        assert_eq!(g2.status_variable.as_deref(), Some("TagDB.sada"));
        assert_eq!(g2.interval_seconds, 120);
        assert_eq!(g2.deviation, 0.25);
        assert_eq!(g2.storage_type, "SRAM");
        assert_eq!(g2.ram_records, 500);
        assert_eq!(g2.num_files_to_keep, 5);

        let g3 = &dl.groups[2];
        assert_eq!(g3.name, "LoggingGroup03");
        assert_eq!(g3.sampling_type, "Periodic");
        assert_eq!(g3.interval_seconds, 15);
        assert_eq!(g3.deviation, 1.5);
        assert_eq!(g3.storage_type, "FILE");
        assert_eq!(g3.ram_records, 250);
        assert_eq!(g3.file_limit, "Records");
        assert_eq!(g3.num_days, 14);
        assert_eq!(g3.num_files_to_keep, 20);

        // Post-edit byte-exact roundtrip check.
        let mutated_bytes = swx::stream(&mut cfb, &dl_path).unwrap();
        let mutated_parsed = parse_data_logging_raw(&mutated_bytes).unwrap();
        assert_eq!(serialize_data_logging_raw(&mutated_parsed), mutated_bytes);

        // Delete LoggingGroup03.
        let del_out = edit_data_logging_offline(
            &mut cfb,
            0,
            &[DataLogEditOp::DeleteGroup { name: "LoggingGroup03".into() }],
            false,
        )
        .unwrap();
        assert_eq!(del_out.changes.len(), 1);
        let dl_after = read_data_logging(&mut cfb, 0).unwrap();
        assert_eq!(dl_after.groups.len(), 2);
        assert!(dl_after.groups.iter().all(|g| g.name != "LoggingGroup03"));
    }

    #[test]
    fn short_document_without_user_database_handled_gracefully() {
        // Build a synthetic 0x50-byte /Document (matching projects without project-level UserDatabase):
        // 16B GUID + 6×u32 + 4×empty CString (4B each) + 3×u32 + f32(1.0) + u32(0) + u32(1) = 0x50 bytes.
        let mut short_doc = Vec::with_capacity(0x50);
        short_doc.extend_from_slice(&[0x11; 16]);
        for v in [0u32, 0x0e16, 4, 2, 0, 1] {
            short_doc.extend_from_slice(&v.to_le_bytes());
        }
        for _ in 0..4 {
            short_doc.extend_from_slice(&[0xFF, 0xFE, 0xFF, 0x00]);
        }
        short_doc.extend_from_slice(&0u32.to_le_bytes());
        short_doc.extend_from_slice(&1u32.to_le_bytes());
        short_doc.extend_from_slice(&0u32.to_le_bytes());
        short_doc.extend_from_slice(&1.0f32.to_le_bytes());
        short_doc.extend_from_slice(&0u32.to_le_bytes()); // has_user_db = 0
        short_doc.extend_from_slice(&1u32.to_le_bytes()); // trailing u32
        assert_eq!(short_doc.len(), 0x50);

        let parsed = parse_user_db(&short_doc).expect("short 0x50 /Document should parse");
        assert!(!parsed.has_user_db);
        assert!(parsed.users.is_empty());
        assert_eq!(serialize_user_db(&parsed), short_doc, "byte-exact roundtrip for 0x50 /Document");

        // Even if flag at 0x48 is 1 but stream hits EOF at 0x50 (before user_count), treat as empty.
        let mut eof_before_count = short_doc.clone();
        eof_before_count[0x48..0x4C].copy_from_slice(&1u32.to_le_bytes());
        let parsed_eof = parse_user_db(&eof_before_count).expect("EOF before user_count should parse");
        assert!(!parsed_eof.has_user_db);
        assert!(parsed_eof.users.is_empty());

        // Truncated header without users also degrades gracefully.
        let parsed_trunc = parse_user_db(&short_doc[..0x20]).expect("truncated header should parse");
        assert!(!parsed_trunc.has_user_db);
        assert!(parsed_trunc.users.is_empty());

        // End-to-end read_security on an in-memory CFB with 0x50 /Document and no SecurityManagerStream.
        let mut cfb = CompoundFile::create(Cursor::new(Vec::new())).expect("create cfb");
        cfb.create_storage("/Targets").unwrap();
        cfb.create_storage("/Targets/Target 1").unwrap();
        swx::write_stream(&mut cfb, "/Document", &short_doc).unwrap();
        let sec = read_security(&mut cfb, 0).expect("read_security on short /Document");
        assert!(!sec.enabled);
        assert!(sec.users.is_empty());
        assert!(sec.groups.is_empty());
    }

    #[test]
    fn real_ezeiza_set1_subsystems_no_crash() {
        let path = PathBuf::from(r"C:\Users\Operador\Desktop\BK\EZEIZA_SET1_VJD6.3_20261110.vdz");
        if !path.exists() {
            return;
        }
        let mut cfb = swx::open_vdz(&path).expect("open EZEIZA_SET1_VJD6.3_20261110.vdz");
        let doc = swx::stream(&mut cfb, "/Document").expect("/Document stream");
        assert_eq!(doc.len(), 0x50);
        let parsed = parse_user_db(&doc).expect("parse_user_db on EZEIZA_SET1");
        assert!(!parsed.has_user_db);
        assert!(parsed.users.is_empty());
        assert_eq!(serialize_user_db(&parsed), doc);

        let mgr_path = find_target_stream(&cfb, 0, "/SecurityManagerStorage/SecurityManagerStream")
            .unwrap()
            .expect("EZEIZA_SET1 SecurityManagerStream");
        let orig_mgr = swx::stream(&mut cfb, &mgr_path).unwrap();
        let parsed_mgr = parse_security_manager(&orig_mgr).expect("parse EZEIZA_SET1 SecurityManagerStream");
        assert!(parsed_mgr.inline_users_mode);
        assert_eq!(serialize_security_manager(&parsed_mgr), orig_mgr, "byte-exact roundtrip for target-level SecurityManagerStream");

        let report = read_subsystems(&mut cfb, 0).expect("read_subsystems on EZEIZA_SET1");
        assert!(report.security.enabled);
        assert_eq!(report.security.groups.len(), 5);
        assert_eq!(report.security.users.len(), 5);
        assert!(report.security.users.iter().any(|u| u.name == "admin" && u.group.as_deref() == Some("ADMINISTRADOR")));
        assert!(report.security.password_policy.is_some());
        assert!(report.security.config.is_some());
    }

    #[test]
    fn set_security_config_edits_logout_panels_and_timeout_with_validation() {
        let path = corpus("cosas/cosas.SwxCF");
        if !path.exists() {
            return;
        }
        let mut cfb = swx::open_swx(&path).expect("open cosas.SwxCF");
        let base_ids: Vec<u32> = crate::screens::list_screens(&mut cfb, 0, false)
            .into_iter()
            .filter(|s| s.group == crate::screens::BASE)
            .map(|s| s.id)
            .collect();
        let first_base = *base_ids.first().expect("at least one base panel");

        // Reject nonexistent base panel ID.
        let bad = SecurityConfigChanges {
            secured_panel_id: Some(9876),
            ..Default::default()
        };
        assert!(set_security_config(&mut cfb, 0, &bad).is_err());

        // Set logout panels and inactivity timeout.
        let changes = SecurityConfigChanges {
            target_security_enabled: Some(true),
            inactivity_timeout_enabled: Some(true),
            inactivity_timeout_minutes: Some(15),
            secured_panel_id: Some(first_base),
            unsecured_panel_action: Some("no_change".into()),
            secured_object_action: Some("login_panel".into()),
            ..Default::default()
        };
        let (cfg, log) = set_security_config(&mut cfb, 0, &changes).expect("set_security_config");
        assert!(!log.is_empty());
        assert!(cfg.target_security_enabled);
        assert!(cfg.inactivity_timeout_enabled);
        assert_eq!(cfg.inactivity_timeout_minutes, 15);
        assert_eq!(cfg.secured_panel_action, "panel");
        assert_eq!(cfg.secured_panel_id, Some(first_base));
        assert_eq!(cfg.unsecured_panel_action, "no_change");
        assert_eq!(cfg.unsecured_panel_id, None);
        assert_eq!(cfg.secured_object_action, "login_panel");
        assert_eq!(cfg.secured_object_panel_id, None);

        // Round-trip via read_security.
        let rep = read_security(&mut cfb, 0).unwrap();
        assert_eq!(rep.config, Some(cfg));
    }

    #[test]
    fn add_and_remove_security_group_on_existing_project() {
        let path = corpus("cosas/cosas.SwxCF");
        if !path.exists() {
            return;
        }
        let mut cfb = swx::open_swx(&path).expect("open cosas.SwxCF");
        let before = read_security(&mut cfb, 0).unwrap();
        let orig_groups = before.groups.len();

        let g = add_group(&mut cfb, 0, "Maintenance", Some(50)).expect("add_group");
        assert_eq!(g.name, "Maintenance");
        assert_eq!(g.level, 50);

        // Duplicate rejected (case-insensitive).
        assert!(add_group(&mut cfb, 0, "maintenance", Some(10)).is_err());

        // Add user assigned to the new group.
        let u = add_user(&mut cfb, 0, "tech1", "secret", "Tech", Some("Maintenance")).expect("add_user");
        assert_eq!(u.group.as_deref(), Some("Maintenance"));

        let mid = read_security(&mut cfb, 0).unwrap();
        assert_eq!(mid.groups.len(), orig_groups + 1);
        assert!(mid.groups.iter().any(|x| x.name == "Maintenance" && x.level == 50));
        assert!(mid.users.iter().any(|x| x.name == "tech1" && x.group.as_deref() == Some("Maintenance")));

        // Verify SecurityManagerStream parses and roundtrips byte-exactly after mutation.
        let mgr_path = find_target_stream(&cfb, 0, "/SecurityManagerStorage/SecurityManagerStream").unwrap().unwrap();
        let mgr_bytes = swx::stream(&mut cfb, &mgr_path).unwrap();
        let parsed_mgr = parse_security_manager(&mgr_bytes).unwrap();
        assert_eq!(serialize_security_manager(&parsed_mgr), mgr_bytes);

        // Removing the group clears the user's group assignment.
        assert!(remove_group(&mut cfb, 0, "Maintenance").unwrap());
        assert!(!remove_group(&mut cfb, 0, "Maintenance").unwrap());

        let after = read_security(&mut cfb, 0).unwrap();
        assert_eq!(after.groups.len(), orig_groups);
        let tech = after.users.iter().find(|x| x.name == "tech1").expect("tech1 still exists");
        assert_eq!(tech.group, None);
    }

    #[test]
    fn initialize_security_on_short_document_without_security_manager() {
        // Build a synthetic 0x50-byte /Document with has_user_db = 0 and no SecurityManagerStream.
        let mut short_doc = Vec::with_capacity(0x50);
        short_doc.extend_from_slice(&[0x22; 16]);
        for v in [0u32, 0x0e16, 4, 2, 0, 1] {
            short_doc.extend_from_slice(&v.to_le_bytes());
        }
        for _ in 0..4 {
            short_doc.extend_from_slice(&[0xFF, 0xFE, 0xFF, 0x00]);
        }
        short_doc.extend_from_slice(&0u32.to_le_bytes());
        short_doc.extend_from_slice(&1u32.to_le_bytes());
        short_doc.extend_from_slice(&0u32.to_le_bytes());
        short_doc.extend_from_slice(&1.0f32.to_le_bytes());
        short_doc.extend_from_slice(&0u32.to_le_bytes()); // has_user_db = 0
        short_doc.extend_from_slice(&1u32.to_le_bytes()); // trailing u32
        assert_eq!(short_doc.len(), 0x50);

        let mut cfb = CompoundFile::create(Cursor::new(Vec::new())).expect("create cfb");
        cfb.create_storage("/Targets").unwrap();
        cfb.create_storage("/Targets/Target 1").unwrap();
        cfb.create_storage("/Targets/Target 1/Component 1").unwrap();
        swx::write_stream(&mut cfb, "/Document", &short_doc).unwrap();

        let initial = read_security(&mut cfb, 0).unwrap();
        assert!(!initial.enabled);
        assert!(initial.groups.is_empty());
        assert!(initial.users.is_empty());

        // Initialize security by adding a group and a user.
        let grp = add_group(&mut cfb, 0, "Operators", Some(10)).expect("init + add_group");
        assert_eq!(grp.name, "Operators");
        assert_eq!(grp.level, 10);

        let usr = add_user(&mut cfb, 0, "op1", "1234", "Primary operator", Some("Operators")).expect("add_user");
        assert_eq!(usr.id, 1);
        assert_eq!(usr.group.as_deref(), Some("Operators"));
        assert!(usr.has_password);

        let sec = read_security(&mut cfb, 0).expect("read_security after init");
        assert!(sec.enabled);
        assert_eq!(sec.groups.len(), 1);
        assert_eq!(sec.groups[0].name, "Operators");
        assert_eq!(sec.groups[0].level, 10);
        assert_eq!(sec.users.len(), 1);
        assert_eq!(sec.users[0].name, "op1");
        assert_eq!(sec.users[0].description, "Primary operator");
        assert_eq!(sec.users[0].group.as_deref(), Some("Operators"));
        assert_eq!(sec.users[0].password_hash, vijeo_password_hash("1234"));
        assert!(sec.password_policy.is_some());

        // Verify /Document and SecurityManagerStream roundtrip cleanly.
        let doc_after = swx::stream(&mut cfb, "/Document").unwrap();
        let parsed_doc = parse_user_db(&doc_after).unwrap();
        assert!(parsed_doc.has_user_db);
        assert_eq!(serialize_user_db(&parsed_doc), doc_after);

        let mgr_path = find_target_stream(&cfb, 0, "/SecurityManagerStorage/SecurityManagerStream").unwrap().unwrap();
        assert_eq!(mgr_path, "/Targets/Target 1/Component 1/SecurityManagerStorage/SecurityManagerStream");
        let mgr_bytes = swx::stream(&mut cfb, &mgr_path).unwrap();
        let parsed_mgr = parse_security_manager(&mgr_bytes).unwrap();
        assert_eq!(serialize_security_manager(&parsed_mgr), mgr_bytes);
    }

    #[test]
    fn set_group_and_add_group_with_privileges_project_level_cosas() {
        let path = corpus("cosas/cosas.SwxCF");
        if !path.is_file() {
            return;
        }
        let mut cfb = swx::open_swx(&path).expect("open cosas.SwxCF");

        // Verify decoded default privileges in cosas.SwxCF (project-level 8-byte flags).
        let sec_before = read_security(&mut cfb, 0).unwrap();
        let g4 = sec_before.groups.iter().find(|g| g.name == "SecurityGroup04").unwrap();
        let priv4 = decode_group_privileges(g4, false);
        assert_eq!(priv4.level, 1);
        assert_eq!(priv4.webgate_security, "read");
        assert_eq!(priv4.data_manager_security, "denied");
        assert!(priv4.download_security);
        assert_eq!(priv4.authentication.as_deref(), Some("pwd_only"));

        // Edit SecurityGroup04: rename + update all privilege bytes + authentication.
        let (updated, log) = set_group(
            &mut cfb,
            0,
            "securitygroup04",
            &SecurityGroupChanges {
                new_name: Some("Admins".into()),
                level: Some(99),
                download_security: Some(false),
                data_manager_security: Some("ReadWriteDelete".into()),
                webgate_security: Some("ReadWrite".into()),
                authentication: Some("PwdOrFp".into()),
            },
        )
        .expect("set_group");
        assert_eq!(log.len(), 6);
        assert_eq!(updated.name, "Admins");
        assert_eq!(updated.level, 99);
        assert_eq!(updated.raw_flags[0..2], 99u16.to_le_bytes());
        assert_eq!(updated.raw_flags[2], 2); // WebGate ReadWrite
        assert_eq!(updated.raw_flags[3], 3); // DataManager ReadWriteDelete
        assert_eq!(updated.raw_flags[4], 0); // Download Denied
        assert_eq!(updated.raw_flags[5], 2); // Auth PwdOrFp

        // Users previously assigned to SecurityGroup04 must now point to Admins.
        let sec_after = read_security(&mut cfb, 0).unwrap();
        let u1 = sec_after.users.iter().find(|u| u.name == "user1").unwrap();
        let u2 = sec_after.users.iter().find(|u| u.name == "user2").unwrap();
        assert_eq!(u1.group.as_deref(), Some("Admins"));
        assert_eq!(u2.group.as_deref(), Some("Admins"));

        // add_group_with_privileges creates a group with custom flags.
        let added = add_group_with_privileges(
            &mut cfb,
            0,
            "Engineers",
            &SecurityGroupChanges {
                level: Some(42),
                download_security: Some(true),
                data_manager_security: Some("read_write".into()),
                webgate_security: Some("denied".into()),
                authentication: Some("pwd_and_fp".into()),
                ..Default::default()
            },
        )
        .expect("add_group_with_privileges");
        let added_priv = decode_group_privileges(&added, false);
        assert_eq!(added_priv.level, 42);
        assert_eq!(added_priv.webgate_security, "denied");
        assert_eq!(added_priv.data_manager_security, "read_write");
        assert!(added_priv.download_security);
        assert_eq!(added_priv.authentication.as_deref(), Some("pwd_and_fp"));

        // Validation errors.
        assert!(set_group(&mut cfb, 0, "Admins", &SecurityGroupChanges { level: Some(0), ..Default::default() }).is_err());
        assert!(set_group(&mut cfb, 0, "Admins", &SecurityGroupChanges { new_name: Some("Engineers".into()), ..Default::default() }).is_err());
        assert!(set_group(&mut cfb, 0, "Admins", &SecurityGroupChanges { new_name: Some("   ".into()), ..Default::default() }).is_err());
        assert!(set_group(&mut cfb, 0, "Admins", &SecurityGroupChanges { data_manager_security: Some("bogus".into()), ..Default::default() }).is_err());
        assert!(set_group(&mut cfb, 0, "Admins", &SecurityGroupChanges { webgate_security: Some("bogus".into()), ..Default::default() }).is_err());
        assert!(set_group(&mut cfb, 0, "NoSuchGroup", &SecurityGroupChanges { level: Some(5), ..Default::default() }).is_err());

        // Strict binary round-trip verification.
        let mgr_path = find_target_stream(&cfb, 0, "/SecurityManagerStorage/SecurityManagerStream").unwrap().unwrap();
        let mgr_bytes = swx::stream(&mut cfb, &mgr_path).unwrap();
        let parsed = parse_security_manager(&mgr_bytes).unwrap();
        assert_eq!(serialize_security_manager(&parsed), mgr_bytes);
    }

    #[test]
    fn set_security_config_header_flags_21_to_25_and_target_flags_roundtrip() {
        let path = corpus("cosas/cosas.SwxCF");
        if !path.is_file() {
            return;
        }
        let mut cfb = swx::open_swx(&path).expect("open cosas.SwxCF");

        let before = read_security_target_flags(&mut cfb, 0).unwrap().expect("target flags");
        assert_eq!(before.secured_object_display, "normal");
        assert!(!before.webgate_security);
        assert_eq!(before.data_manager_security, "deny_access");
        assert!(!before.download_security);

        let changes = SecurityConfigChanges {
            secured_object_display: Some("gray_out".into()),
            webgate_security: Some(true),
            data_manager_security: Some("use_security".into()),
            download_security: Some(true),
            ..Default::default()
        };
        let (_cfg, log) = set_security_config(&mut cfb, 0, &changes).expect("set_security_config");
        assert_eq!(log.len(), 4);

        let after = read_security_target_flags(&mut cfb, 0).unwrap().expect("target flags after");
        assert_eq!(after.secured_object_display, "gray_out");
        assert!(after.webgate_security);
        assert_eq!(after.data_manager_security, "use_security");
        assert!(after.download_security);

        // Verify all enum variants for secured_object_display and data_manager_security.
        for (input, expected) in [
            ("Normal", "normal"),
            ("LockIcon", "lock_icon"),
            ("GrayOut", "gray_out"),
            ("Invisible", "invisible"),
        ] {
            set_security_config(
                &mut cfb,
                0,
                &SecurityConfigChanges { secured_object_display: Some(input.into()), ..Default::default() },
            )
            .unwrap();
            assert_eq!(read_security_target_flags(&mut cfb, 0).unwrap().unwrap().secured_object_display, expected);
        }
        for (input, expected) in [("DenyAccess", "deny_access"), ("UseSecurity", "use_security"), ("Anonymous", "anonymous")] {
            set_security_config(
                &mut cfb,
                0,
                &SecurityConfigChanges { data_manager_security: Some(input.into()), ..Default::default() },
            )
            .unwrap();
            assert_eq!(read_security_target_flags(&mut cfb, 0).unwrap().unwrap().data_manager_security, expected);
        }

        // Invalid enum values rejected.
        assert!(set_security_config(
            &mut cfb,
            0,
            &SecurityConfigChanges { secured_object_display: Some("blink".into()), ..Default::default() }
        )
        .is_err());
        assert!(set_security_config(
            &mut cfb,
            0,
            &SecurityConfigChanges { data_manager_security: Some("open".into()), ..Default::default() }
        )
        .is_err());
    }

    #[test]
    fn set_password_policy_roundtrip_and_validation() {
        let path = corpus("cosas/cosas.SwxCF");
        if !path.is_file() {
            return;
        }
        let mut cfb = swx::open_swx(&path).expect("open cosas.SwxCF");

        let mgr_path = find_target_stream(&cfb, 0, "/SecurityManagerStorage/SecurityManagerStream").unwrap().unwrap();
        let orig_bytes = swx::stream(&mut cfb, &mgr_path).unwrap();
        let orig_len = orig_bytes.len();

        // Update all 7 password policy fields including enabling password strength & character rules.
        // This specifically verifies that enabling strength/character flags (u16=1) does NOT corrupt
        // max_attempts, min_length, compare_previous, min_uppercase, min_lowercase, or min_digits_or_special.
        let (policy, log) = set_password_policy(
            &mut cfb,
            0,
            &PasswordPolicyChanges {
                expire_after_days: Some(90),
                max_attempts: Some(5),
                min_length: Some(12),
                compare_previous: Some(4),
                min_uppercase: Some(2),
                min_lowercase: Some(3),
                min_digits_or_special: Some(2),
            },
        )
        .expect("set_password_policy");
        assert_eq!(log.len(), 7);
        assert_eq!(policy.expire_after_days, 90);
        assert_eq!(policy.max_attempts, 5);
        assert_eq!(policy.min_length, 12);
        assert_eq!(policy.compare_previous, 4);
        assert_eq!(policy.min_uppercase, 2);
        assert_eq!(policy.min_lowercase, 3);
        assert_eq!(policy.min_digits_or_special, 2);

        // Read back through read_security and verify stream length & END_MARK/trailing bytes preserved.
        let sec = read_security(&mut cfb, 0).unwrap();
        assert_eq!(sec.password_policy, Some(policy));
        let mutated_bytes = swx::stream(&mut cfb, &mgr_path).unwrap();
        assert_eq!(mutated_bytes.len(), orig_len);
        let parsed = parse_security_manager(&mutated_bytes).unwrap();
        assert_eq!(serialize_security_manager(&parsed), mutated_bytes);

        // Disabling individual checks with 0 works and round-trips cleanly.
        let (disabled, _) = set_password_policy(
            &mut cfb,
            0,
            &PasswordPolicyChanges {
                expire_after_days: Some(0),
                max_attempts: Some(0),
                min_length: Some(0),
                compare_previous: Some(0),
                min_uppercase: Some(0),
                min_lowercase: Some(0),
                min_digits_or_special: Some(0),
            },
        )
        .expect("disable all policy checks");
        assert_eq!(disabled.expire_after_days, 0);
        assert_eq!(disabled.max_attempts, 0);
        assert_eq!(disabled.min_length, 0);
        assert_eq!(disabled.compare_previous, 0);
        assert_eq!(disabled.min_uppercase, 0);
        assert_eq!(disabled.min_lowercase, 0);
        assert_eq!(disabled.min_digits_or_special, 0);

        // Validation errors: out-of-range values and strength sum > min_length.
        assert!(set_password_policy(&mut cfb, 0, &PasswordPolicyChanges { expire_after_days: Some(4000), ..Default::default() }).is_err());
        assert!(set_password_policy(&mut cfb, 0, &PasswordPolicyChanges { max_attempts: Some(25), ..Default::default() }).is_err());
        assert!(set_password_policy(&mut cfb, 0, &PasswordPolicyChanges { min_length: Some(2), ..Default::default() }).is_err());
        assert!(set_password_policy(&mut cfb, 0, &PasswordPolicyChanges { min_length: Some(33), ..Default::default() }).is_err());
        assert!(set_password_policy(&mut cfb, 0, &PasswordPolicyChanges { compare_previous: Some(11), ..Default::default() }).is_err());
        assert!(set_password_policy(
            &mut cfb,
            0,
            &PasswordPolicyChanges {
                min_length: Some(4),
                min_uppercase: Some(2),
                min_lowercase: Some(2),
                min_digits_or_special: Some(1),
                ..Default::default()
            }
        )
        .is_err());
    }

    #[test]
    fn real_ezeiza_20261028_target_level_security_decode_and_edit() {
        let path = PathBuf::from(r"C:\Trend\BKs\HMI\EZEIZA_SET1_VJD6.3_20261028.vdz");
        if !path.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&path).expect("open EZEIZA_SET1_VJD6.3_20261028.vdz");

        // Verify target-level flags decoded from real industrial project.
        let flags = read_security_target_flags(&mut cfb, 0).unwrap().expect("target flags");
        assert_eq!(flags.secured_object_display, "lock_icon");
        assert!(!flags.webgate_security);
        assert_eq!(flags.data_manager_security, "use_security");
        assert!(!flags.download_security);

        // Verify 7-byte group privileges on ADMINISTRADOR vs OPERADOR.
        let sec = read_security(&mut cfb, 0).unwrap();
        let admin = sec.groups.iter().find(|g| g.name == "ADMINISTRADOR").unwrap();
        let admin_p = decode_group_privileges(admin, true);
        assert_eq!(admin_p.level, 15);
        assert_eq!(admin_p.webgate_security, "read");
        assert_eq!(admin_p.data_manager_security, "read_write_delete");
        assert!(admin_p.download_security);
        assert_eq!(admin_p.authentication, None);

        let oper = sec.groups.iter().find(|g| g.name == "OPERADOR").unwrap();
        let oper_p = decode_group_privileges(oper, true);
        assert_eq!(oper_p.level, 1);
        assert_eq!(oper_p.webgate_security, "read");
        assert_eq!(oper_p.data_manager_security, "denied");
        assert!(!oper_p.download_security);

        // Authentication is rejected in inline-users (target-level) mode.
        assert!(set_group(
            &mut cfb,
            0,
            "OPERADOR",
            &SecurityGroupChanges { authentication: Some("pwd_or_fp".into()), ..Default::default() }
        )
        .is_err());

        // Rename OPERADOR -> OPERADORES and edit privileges; inline user "oper" must follow.
        let (edited, _) = set_group(
            &mut cfb,
            0,
            "OPERADOR",
            &SecurityGroupChanges {
                new_name: Some("OPERADORES".into()),
                level: Some(2),
                download_security: Some(true),
                data_manager_security: Some("read".into()),
                webgate_security: Some("read_write".into()),
                authentication: None,
            },
        )
        .expect("set_group on inline-users target");
        let edited_p = decode_group_privileges(&edited, true);
        assert_eq!(edited.name, "OPERADORES");
        assert_eq!(edited_p.level, 2);
        assert!(edited_p.download_security);
        assert_eq!(edited_p.data_manager_security, "read");
        assert_eq!(edited_p.webgate_security, "read_write");

        let sec_after = read_security(&mut cfb, 0).unwrap();
        let oper_user = sec_after.users.iter().find(|u| u.name == "oper").unwrap();
        assert_eq!(oper_user.group.as_deref(), Some("OPERADORES"));

        // Edit header_flags[21..25] and password policy on EZEIZA and verify byte-exact round-trip.
        set_security_config(
            &mut cfb,
            0,
            &SecurityConfigChanges {
                secured_object_display: Some("invisible".into()),
                webgate_security: Some(true),
                data_manager_security: Some("anonymous".into()),
                download_security: Some(true),
                ..Default::default()
            },
        )
        .expect("set_security_config on EZEIZA");
        let flags_after = read_security_target_flags(&mut cfb, 0).unwrap().unwrap();
        assert_eq!(flags_after.secured_object_display, "invisible");
        assert!(flags_after.webgate_security);
        assert_eq!(flags_after.data_manager_security, "anonymous");
        assert!(flags_after.download_security);

        let (pol, _) = set_password_policy(
            &mut cfb,
            0,
            &PasswordPolicyChanges {
                expire_after_days: Some(60),
                max_attempts: Some(4),
                min_length: Some(8),
                min_uppercase: Some(1),
                min_lowercase: Some(1),
                min_digits_or_special: Some(1),
                ..Default::default()
            },
        )
        .expect("set_password_policy on EZEIZA");
        assert_eq!(pol.expire_after_days, 60);
        assert_eq!(pol.max_attempts, 4);
        assert_eq!(pol.min_length, 8);

        let mgr_path = find_target_stream(&cfb, 0, "/SecurityManagerStorage/SecurityManagerStream").unwrap().unwrap();
        let mgr_bytes = swx::stream(&mut cfb, &mgr_path).unwrap();
        let parsed = parse_security_manager(&mgr_bytes).unwrap();
        assert!(parsed.inline_users_mode);
        assert_eq!(serialize_security_manager(&parsed), mgr_bytes);
    }

    #[test]
    fn corpus_vdz_security_roundtrip_and_edits() {
        let mut candidates: Vec<PathBuf> = vec![
            corpus("McpAlarmas.vdz"),
            corpus("McpCarpetas.vdz"),
            corpus("McpDosTargets.vdz"),
        ];
        let examples_dir = PathBuf::from(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples");
        if let Ok(rd) = std::fs::read_dir(&examples_dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("vdz")) {
                    candidates.push(p);
                }
            }
        }

        for path in candidates {
            if !path.is_file() {
                continue;
            }
            let mut cfb = swx::open_vdz(&path).expect("open corpus vdz");
            let g = add_group_with_privileges(
                &mut cfb,
                0,
                "AuditGroup",
                &SecurityGroupChanges {
                    level: Some(25),
                    download_security: Some(true),
                    data_manager_security: Some("read".into()),
                    webgate_security: Some("read_write".into()),
                    ..Default::default()
                },
            )
            .expect("add_group_with_privileges");
            assert_eq!(g.level, 25);

            let (pol, _) = set_password_policy(
                &mut cfb,
                0,
                &PasswordPolicyChanges {
                    expire_after_days: Some(45),
                    max_attempts: Some(5),
                    min_length: Some(8),
                    min_uppercase: Some(1),
                    min_digits_or_special: Some(1),
                    ..Default::default()
                },
            )
            .expect("set_password_policy");
            assert_eq!(pol.expire_after_days, 45);
            assert_eq!(pol.max_attempts, 5);
            assert_eq!(pol.min_length, 8);

            let mgr_path = find_target_stream(&cfb, 0, "/SecurityManagerStorage/SecurityManagerStream").unwrap().unwrap();
            let mgr_bytes = swx::stream(&mut cfb, &mgr_path).unwrap();
            let parsed = parse_security_manager(&mgr_bytes).unwrap();
            assert_eq!(serialize_security_manager(&parsed), mgr_bytes, "roundtrip failed for {}", path.display());
        }
    }
}
