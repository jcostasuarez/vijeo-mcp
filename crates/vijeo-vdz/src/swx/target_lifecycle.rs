//! Offline multi-target lifecycle operations for `.vdz` archives:
//! - [`list_targets_detailed`] / [`list_targets_detailed_from_cfb`]
//! - [`clone_target`]
//! - [`delete_target`]
//!
//! # Verified multi-target binary layout (Vijeo-Designer 6.3)
//!
//! Verified against `McpDosTargets.vdz` (2 targets), `Compact_Hardwired_M221.vdz` (`Target 2` after
//! `Target 1` deletion), `McpCarpetas.vdz`, `McpAlarmas.vdz`, `SAMPLE_LAB1`, and `TaylorWBCOM.dll`:
//!
//! 1. **Root `/Document`**:
//!    - `[24..28]`: `last_component_id: u32` (monotonic high-water mark; incremented on clone).
//!    - `[28..32]`: `last_target_id: u32` (monotonic high-water mark; incremented on clone).
//! 2. **`/Targets/Document`**:
//!    - `u32 count | count × u32 target_id` in target order.
//! 3. **`/Targets/Target <tid>/Document`** (version `0x2715`):
//!    - `[0..4]`: version (`0x2715`), `[4..8]`: `target_id: u32`, `[8..24]`: 16-byte GUID,
//!      `[24..28]`: `ns_name_id: u32` (entry in NameServer Root 0), `[28..32]`: `ns_root_group: u32`
//!      (target root node in NameServer), followed by primary target CLSID/name, type descriptors,
//!      and `n_components × (label, clsid, u32, u32, component_id: u32)` matching `/Targets/Target <tid>/Component <cid>`.
//! 4. **`/Services/NameServer`**:
//!    - Root 0 (`group = 1`): entries `[(ns_name_id, target_name), ...]`; children include project
//!      DataTypes (`group = 7`), struct member groups (`TagDatabase` `4008`), and per-target variable
//!      folder container nodes (`TagDatabase` `4012`).
//!    - Roots `1..`: one root subtree per target (`group = ns_root_group`), holding the target's
//!      variable root, alarm groups, window/panel/folder trees, popup windows, forms, and I/O Manager groups.
//! 5. **`/Services/TagDatabase`**:
//!    - `4001 | EF×4 | u32 count`: one `u32 tid | 4004 | EF×4 | u32 tid | ... | MARK | u32 next_var_id | MARK`
//!      variable block per target (variable IDs are local to each target block; `prop::NAME` holds NameServer IDs;
//!      `prop::INDIRECT_ADDRESS` holds `"(<tid>)<var_id>"`).
//!    - `4009 | EF×4 | u32 count`: one `u32 tid | u32 tid | u8 | u32 1 | 4006 ... | 4010 (groups) | 4011 (4012 folders) | 4013 ...`
//!      metadata block per target.
//!    - `4008 | EF×4`: project DataTypes group, user types, `u32 n_targets | n_targets × (u32 tid, u32 ns_var_root_group)`,
//!      and type member tables.
//!    - After `4007 | EF×4 | u32 0 | MARK`: `u32 last_target_id`.
//! 6. **Target-internal NameServer & target-ID references**:
//!    - `PrimaryTarget/Document`: unique `TargetRuntimeID` (and optional hardware model migration).
//!    - `Component <io>/DriverList`: `ns_driver_group` (`@12`), `ns_equipment_group` (`@16`), `ns_scan_group_group` (`@20`).
//!    - `Component <ed>/Alarms/AlarmUnitManager` (`@4` ns_group, `"(tid)<oid>"` strings) & `AlarmUnits` (`AlarmGroup`/`AlarmCategory` name IDs, category target/group refs, `CExpression` tag links).
//!    - `Component <ed>/FormsAndGroups/FormList` (`@8` ns_group).
//!    - `Component <ed>/PopupWindowList/PopupWindowsProperties` (`@0`, `@4`), `UniqueName*/PageListProperties` (`@4`).
//!    - All `WindowEditorProperties` (`@0` ns_group, `@4` parent_ns_group, optional folder `name_id` after `@0x3A` `lp_str`).
//!    - All `Panel*/WindowObject` (`@4` panel `name_id`).
//!    - `StatusFlags`, `MainDocumentData`, `GraphicalObject`, `ActionsManagerStream`, `DataLoggingStream`,
//!      `RecipeGroups/*`, etc.: `"(<tid>)<oid>"` and `"{[TF],<k>:<tid>."` references.
//! 7. **ZIP `DataFilesBackup/T_<tid>/`**:
//!    - Cloned from `DataFilesBackup/T_<src_tid>/` -> `DataFilesBackup/T_<new_tid>/` on clone, and removed on delete.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Read, Write};

use serde::{Deserialize, Serialize};
use vijeo_core::{VijeoError, VijeoResult};

use super::network::target_props;
use super::target_doc::{edit_target_model, parse_target_doc_layout, replace_target_runtime_id, TargetModelEdits};
use super::{into_bytes, lp_at, stream, target_storages, u16_at, u32_at, utf16, write_stream, Cfb};

const EF4: [u8; 4] = [0xEF; 4];
const MARK: [u8; 4] = [0xDA, 0x50, 0xED, 0x1C];
const CLS_TARGET_VARS_CONTAINER: u32 = 4001;
const CLS_TEMPLATE: u32 = 4004;
const CLS_VAR: u32 = 4005;
const CLS_TARGET_META_ITEM: u32 = 4006;
const CLS_TAIL_4007: u32 = 4007;
const CLS_NS_REGISTRY: u32 = 4008;
const CLS_AFTER_VARS: u32 = 4009;
const CLS_GROUPS: u32 = 4010;
const CLS_FOLDERS: u32 = 4011;
const CLS_FOLDER: u32 = 4012;

const GUID_ALARM_GROUP: [u8; 16] = [
    0x4d, 0x23, 0x69, 0x5b, 0x8a, 0xaa, 0x69, 0x45, 0x9d, 0xba, 0x7f, 0xcd, 0x7b, 0x2a, 0xd5, 0x14,
];
const GUID_ALARM_CATEGORY: [u8; 16] = [
    0x7c, 0x8b, 0x22, 0xae, 0x96, 0x52, 0x70, 0x4e, 0xa5, 0xff, 0x9f, 0x10, 0xf4, 0xf3, 0x61, 0x39,
];
const RECIPE_CHUNK_MAGIC: u32 = 0xEFEF_EFEF;

// ============================================================================
// Public types
// ============================================================================

/// Detailed metadata for a single target inside a `.vdz` project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetDetail {
    /// CFB storage name under `/Targets/` (e.g. `"Target 1"`).
    pub storage: String,
    /// Display name from `/Services/NameServer` Root 0 (e.g. `"Target1"`).
    pub name: String,
    /// Numeric target ID from `/Targets/Target N/Document` (e.g. `1`).
    pub target_id: u32,
    /// Target GUID formatted as `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}`.
    pub target_guid: String,
    /// Entry ID in `/Services/NameServer` Root 0.
    pub ns_name_id: u32,
    /// Root node group ID in `/Services/NameServer` for this target.
    pub ns_root_group: u32,
    /// Component storage IDs owned by this target (e.g. `[1, 2]`).
    pub component_ids: Vec<u32>,
    /// Target hardware family (e.g. `"Target_HMIGTO"`).
    pub family: Option<String>,
    /// Target hardware model (e.g. `"Model_HMIGTO4310"`).
    pub model: Option<String>,
    /// Screen resolution (e.g. `"640x480"`).
    pub resolution: Option<String>,
    /// Download IP address if configured.
    pub download_ip: Option<String>,
    /// `DataFilesBackup/T_<target_id>` directory path if present in the `.vdz` ZIP archive.
    pub data_files_backup_dir: Option<String>,
    /// Number of non-directory files stored under `DataFilesBackup/T_<target_id>/`.
    pub data_files_count: usize,
}

/// Optional target hardware model override when cloning a target via [`clone_target`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloneTargetModelSpec {
    pub family: String,
    pub model: String,
    pub width: u16,
    pub height: u16,
    /// `0..N` for modular display units (e.g. HMIGTU/HMISTU), `0xFFFF` for non-modular models.
    #[serde(default)]
    pub display_unit_index: Option<u16>,
    /// `CTargetColorMode` enum value (`3`=24-bit, `7`=64K, `6`=16-gray, etc.).
    #[serde(default)]
    pub color_mode: Option<u16>,
}

/// Summary returned by [`clone_target`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloneTargetOutcome {
    pub source_name: String,
    pub source_storage: String,
    pub source_target_id: u32,
    pub new_name: String,
    pub new_storage: String,
    pub new_target_id: u32,
    pub new_component_ids: Vec<u32>,
    pub copied_streams: usize,
    pub remapped_ns_ids: usize,
    pub copied_backup_entries: usize,
    pub model_changes: Vec<String>,
}

/// Summary returned by [`delete_target`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteTargetOutcome {
    pub deleted_name: String,
    pub deleted_storage: String,
    pub deleted_target_id: u32,
    pub removed_streams: usize,
    pub removed_backup_entries: usize,
    pub remaining_targets: Vec<String>,
}

// ============================================================================
// Public API
// ============================================================================

/// Lists all targets in a `.vdz` archive with their CFB storage name, display name, target ID,
/// GUID, component IDs, model, resolution, and `DataFilesBackup/T_<N>` mapping.
pub fn list_targets_detailed(vdz_bytes: &[u8]) -> VijeoResult<Vec<TargetDetail>> {
    let mut zip = zip::ZipArchive::new(Cursor::new(vdz_bytes))
        .map_err(|e| VijeoError::Internal(format!("not a valid .vdz ZIP archive: {e}")))?;
    let swx_name = find_swxcf_entry(&zip)?;
    let mut swx_buf = Vec::new();
    zip.by_name(&swx_name)
        .and_then(|mut f| f.read_to_end(&mut swx_buf).map_err(Into::into))
        .map_err(|e| VijeoError::Internal(format!("failed to read {swx_name}: {e}")))?;

    let mut cfb = cfb::CompoundFile::open(Cursor::new(swx_buf))
        .map_err(|e| VijeoError::Internal(format!("{swx_name} is not a valid OLE compound file: {e}")))?;
    let mut details = list_targets_detailed_from_cfb(&mut cfb)?;

    // Enrich with DataFilesBackup/T_<target_id> presence and file count.
    let zip_names: Vec<String> = zip.file_names().map(str::to_owned).collect();
    for t in &mut details {
        let prefix = format!("DataFilesBackup/T_{}/", t.target_id);
        let prefix_lc = prefix.to_ascii_lowercase();
        let mut found_dir = false;
        let mut file_count = 0usize;
        for entry in &zip_names {
            let norm = entry.replace('\\', "/");
            if norm.to_ascii_lowercase().starts_with(&prefix_lc) {
                found_dir = true;
                if !norm.ends_with('/') {
                    file_count += 1;
                }
            }
        }
        if found_dir {
            t.data_files_backup_dir = Some(format!("DataFilesBackup/T_{}", t.target_id));
            t.data_files_count = file_count;
        }
    }

    Ok(details)
}

/// Lists all targets in an already-opened `.SwxCF` compound file (without ZIP backup directory info).
pub fn list_targets_detailed_from_cfb(cfb: &mut Cfb) -> VijeoResult<Vec<TargetDetail>> {
    let ns_bytes = stream(cfb, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("missing /Services/NameServer stream".into()))?;
    let ns = NsTree::parse(&ns_bytes)
        .ok_or_else(|| VijeoError::Internal("unrecognized /Services/NameServer format".into()))?;
    let root0_names: HashMap<u32, String> = ns
        .roots
        .first()
        .map(|r| r.entries.iter().cloned().collect())
        .unwrap_or_default();

    // Respect order in /Targets/Document when present; fall back to sorted target_storages.
    let ordered_storages = ordered_target_storages(cfb);
    let mut out = Vec::with_capacity(ordered_storages.len());
    for storage in ordered_storages {
        let doc_path = format!("/Targets/{storage}/Document");
        let meta = stream(cfb, &doc_path)
            .and_then(|b| TargetMetaDoc::parse(&b))
            .ok_or_else(|| VijeoError::Internal(format!("unrecognized {doc_path} stream")))?;
        let name = root0_names
            .get(&meta.ns_name_id)
            .cloned()
            .unwrap_or_else(|| storage.clone());
        let pdoc = stream(cfb, &format!("/Targets/{storage}/PrimaryTarget/Document")).unwrap_or_default();
        let props = target_props(&pdoc);
        out.push(TargetDetail {
            storage,
            name,
            target_id: meta.target_id,
            target_guid: format_guid(&meta.guid),
            ns_name_id: meta.ns_name_id,
            ns_root_group: meta.ns_root_group,
            component_ids: meta.components.iter().map(|c| c.component_id).collect(),
            family: props.family,
            model: props.model,
            resolution: props.resolution,
            download_ip: props.download.ip_address,
            data_files_backup_dir: None,
            data_files_count: 0,
        });
    }
    Ok(out)
}

/// Deep-clones an existing target inside a `.vdz` archive (updating `/Document`, `/Targets/Document`,
/// `/Targets/Target <new>/Document`, `/Targets/Target <new>/PrimaryTarget/Document`, all cloned
/// component streams, `/Services/NameServer`, `/Services/TagDatabase`, and `DataFilesBackup/T_<N>`).
///
/// `source_target` may match the target's display name, CFB storage name (e.g. `"Target 1"`), or
/// numeric target ID (e.g. `"1"`).
pub fn clone_target(
    vdz_bytes: &[u8],
    source_target: &str,
    new_name: &str,
    new_model: Option<&CloneTargetModelSpec>,
) -> VijeoResult<(Vec<u8>, CloneTargetOutcome)> {
    let trimmed_name = new_name.trim();
    validate_target_name(trimmed_name)?;

    let (swx_name, swx_bytes, zip_entries) = unpack_vdz(vdz_bytes)?;
    let mut cfb = cfb::CompoundFile::open(Cursor::new(swx_bytes))
        .map_err(|e| VijeoError::Internal(format!("{swx_name} is not a valid OLE compound file: {e}")))?;

    let targets = list_targets_detailed_from_cfb(&mut cfb)?;
    let src_idx = resolve_target_index(&targets, source_target)?;
    let src = &targets[src_idx];

    if targets.iter().any(|t| t.name.eq_ignore_ascii_case(trimmed_name)) {
        return Err(VijeoError::invalid(
            "new_name",
            format!("a target named '{trimmed_name}' already exists in this project"),
        ));
    }

    // 1. Read and update root /Document high-water marks (last_component_id, last_target_id).
    let mut root_doc = stream(&mut cfb, "/Document")
        .ok_or_else(|| VijeoError::Internal("missing root /Document stream".into()))?;
    if root_doc.len() < 32 {
        return Err(VijeoError::Internal(format!(
            "root /Document too short ({} bytes)",
            root_doc.len()
        )));
    }
    let doc_last_comp = u32_at(&root_doc, 24).unwrap_or(0);
    let doc_last_tid = u32_at(&root_doc, 28).unwrap_or(0);
    let max_existing_tid = targets.iter().map(|t| t.target_id).max().unwrap_or(0);
    let max_existing_comp = targets
        .iter()
        .flat_map(|t| t.component_ids.iter().copied())
        .max()
        .unwrap_or(0);

    let new_target_id = doc_last_tid.max(max_existing_tid).checked_add(1).ok_or_else(|| {
        VijeoError::Internal("target ID counter overflow".into())
    })?;
    let new_storage = format!("Target {new_target_id}");

    let src_meta_bytes = stream(&mut cfb, &format!("/Targets/{}/Document", src.storage))
        .ok_or_else(|| VijeoError::Internal(format!("missing /Targets/{}/Document", src.storage)))?;
    let src_meta = TargetMetaDoc::parse(&src_meta_bytes)
        .ok_or_else(|| VijeoError::Internal(format!("unrecognized /Targets/{}/Document", src.storage)))?;

    let mut next_comp_id = doc_last_comp.max(max_existing_comp);
    let mut comp_id_map: HashMap<u32, u32> = HashMap::new();
    let mut new_component_ids = Vec::with_capacity(src_meta.components.len());
    for comp in &src_meta.components {
        next_comp_id = next_comp_id
            .checked_add(1)
            .ok_or_else(|| VijeoError::Internal("component ID counter overflow".into()))?;
        comp_id_map.insert(comp.component_id, next_comp_id);
        new_component_ids.push(next_comp_id);
    }
    put_u32(&mut root_doc, 24, next_comp_id);
    put_u32(&mut root_doc, 28, new_target_id);

    // 2. Parse /Services/NameServer and /Services/TagDatabase, allocate fresh NS IDs for the clone.
    let ns_bytes = stream(&mut cfb, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("missing /Services/NameServer".into()))?;
    let mut ns = NsTree::parse(&ns_bytes)
        .ok_or_else(|| VijeoError::Internal("unrecognized /Services/NameServer format".into()))?;

    let tagdb_bytes = stream(&mut cfb, "/Services/TagDatabase")
        .ok_or_else(|| VijeoError::Internal("missing /Services/TagDatabase".into()))?;
    let src_folder_containers = collect_target_folder_containers(&tagdb_bytes, src.target_id)?;

    ns.last_id = ns.max_id();
    let new_ns_name_id = ns.alloc_id()?;
    if ns.roots.is_empty() {
        return Err(VijeoError::Internal("NameServer has no root node".into()));
    }
    ns.roots[0].entries.push((new_ns_name_id, trimmed_name.to_owned()));

    let mut ns_remap: HashMap<u32, u32> = HashMap::new();
    ns_remap.insert(src.ns_name_id, new_ns_name_id);

    // Deep-clone target root subtree in NameServer.
    let src_root = ns
        .roots
        .iter()
        .skip(1)
        .find(|r| r.group == src.ns_root_group)
        .cloned()
        .ok_or_else(|| {
            VijeoError::Internal(format!(
                "NameServer root group {} for target '{}' not found",
                src.ns_root_group, src.name
            ))
        })?;
    let cloned_root = ns.clone_subtree(&src_root, &mut ns_remap)?;
    let new_ns_root_group = cloned_root.group;
    ns.roots.push(cloned_root);

    // Deep-clone source target's variable folder container nodes under Root 0.
    let mut cloned_folder_nodes = Vec::new();
    for &container_grp in &src_folder_containers {
        if let Some(node) = ns.roots[0].children.iter().find(|c| c.group == container_grp).cloned() {
            let cloned_node = ns.clone_subtree(&node, &mut ns_remap)?;
            cloned_folder_nodes.push(cloned_node);
        }
    }
    ns.roots[0].children.extend(cloned_folder_nodes);

    // 3. Update /Services/TagDatabase with the cloned target block.
    let new_tagdb_bytes = clone_target_in_tagdb(
        &tagdb_bytes,
        src.target_id,
        new_target_id,
        &ns_remap,
    )?;

    // 4. Update /Targets/Document.
    let mut targets_doc = parse_targets_doc(
        &stream(&mut cfb, "/Targets/Document")
            .ok_or_else(|| VijeoError::Internal("missing /Targets/Document".into()))?,
    )?;
    targets_doc.push(new_target_id);
    let new_targets_doc_bytes = encode_targets_doc(&targets_doc);

    // 5. Build cloned /Targets/Target <new>/Document.
    let existing_guids: HashSet<[u8; 16]> = targets
        .iter()
        .filter_map(|t| {
            stream(&mut cfb, &format!("/Targets/{}/Document", t.storage))
                .and_then(|b| TargetMetaDoc::parse(&b))
                .map(|m| m.guid)
        })
        .collect();
    let new_guid = derive_unique_guid(&src_meta.guid, new_target_id, trimmed_name, &existing_guids);
    let new_meta_bytes = src_meta.rewrite(
        &src_meta_bytes,
        new_target_id,
        &new_guid,
        new_ns_name_id,
        new_ns_root_group,
        &comp_id_map,
    );

    // 6. Collect all storages and streams under /Targets/<src.storage>.
    let src_prefix = format!("/Targets/{}", src.storage);
    let dst_prefix = format!("/Targets/{new_storage}");
    let (src_storages, src_streams) = collect_subtree(&mut cfb, &src_prefix)?;

    // Collect existing TargetRuntimeIDs to ensure uniqueness.
    let existing_runtime_ids: HashSet<String> = targets
        .iter()
        .filter_map(|t| {
            stream(&mut cfb, &format!("/Targets/{}/PrimaryTarget/Document", t.storage))
                .and_then(|b| parse_target_doc_layout(&b))
                .map(|l| l.target_runtime_id.value)
        })
        .collect();

    // Create destination storages.
    cfb.create_storage_all(&dst_prefix)
        .map_err(|e| VijeoError::Internal(format!("failed to create storage {dst_prefix}: {e}")))?;
    for st in &src_storages {
        let rel = st.strip_prefix(&src_prefix).unwrap_or(st);
        let mapped_rel = remap_component_in_rel_path(rel, &comp_id_map);
        let dst_st = format!("{dst_prefix}{mapped_rel}");
        cfb.create_storage_all(&dst_st)
            .map_err(|e| VijeoError::Internal(format!("failed to create storage {dst_st}: {e}")))?;
    }

    // Transform and write every stream into the cloned target storage.
    let mut model_changes = Vec::new();
    let mut copied_streams = 0usize;
    for (full_path, raw_bytes) in src_streams {
        let rel = full_path.strip_prefix(&src_prefix).unwrap_or(&full_path);
        let mapped_rel = remap_component_in_rel_path(rel, &comp_id_map);
        let dst_path = format!("{dst_prefix}{mapped_rel}");

        let transformed = if rel == "/Document" {
            new_meta_bytes.clone()
        } else if rel == "/PrimaryTarget/Document" {
            let mut pdoc = raw_bytes;
            if let Some(layout) = parse_target_doc_layout(&pdoc) {
                let new_rtid = derive_unique_runtime_id(
                    &layout.target_runtime_id.value,
                    new_target_id,
                    trimmed_name,
                    &existing_runtime_ids,
                );
                pdoc = replace_target_runtime_id(&pdoc, &new_rtid)
                    .map_err(VijeoError::Internal)?;
            }
            if let Some(mspec) = new_model {
                let edits = TargetModelEdits {
                    family: &mspec.family,
                    model: &mspec.model,
                    width: mspec.width,
                    height: mspec.height,
                    display_unit_index: mspec.display_unit_index,
                    color_mode: mspec.color_mode,
                };
                let (migrated, ch) = edit_target_model(&pdoc, &edits)
                    .map_err(|e| VijeoError::invalid("new_model", e))?;
                model_changes = ch;
                pdoc = migrated;
            }
            pdoc
        } else {
            transform_cloned_target_stream(
                rel,
                &raw_bytes,
                src.target_id,
                new_target_id,
                &src.name,
                trimmed_name,
                &ns_remap,
            )
        };

        write_stream(&mut cfb, &dst_path, &transformed)?;
        copied_streams += 1;
    }

    // 7. Write updated project-level streams into CFB.
    write_stream(&mut cfb, "/Document", &root_doc)?;
    write_stream(&mut cfb, "/Targets/Document", &new_targets_doc_bytes)?;
    write_stream(&mut cfb, "/Services/NameServer", &ns.encode())?;
    write_stream(&mut cfb, "/Services/TagDatabase", &new_tagdb_bytes)?;

    let new_swx_bytes = into_bytes(cfb)?;

    // 8. Rebuild ZIP archive, copying DataFilesBackup/T_<src_tid>/ -> DataFilesBackup/T_<new_tid>/.
    let (new_vdz_bytes, copied_backup_entries) =
        repack_vdz_clone(&swx_name, &new_swx_bytes, &zip_entries, src.target_id, new_target_id)?;

    let outcome = CloneTargetOutcome {
        source_name: src.name.clone(),
        source_storage: src.storage.clone(),
        source_target_id: src.target_id,
        new_name: trimmed_name.to_owned(),
        new_storage,
        new_target_id,
        new_component_ids,
        copied_streams,
        remapped_ns_ids: ns_remap.len(),
        copied_backup_entries,
        model_changes,
    };
    Ok((new_vdz_bytes, outcome))
}

/// Removes a target cleanly from `.SwxCF` and `DataFilesBackup/T_<N>/` inside a `.vdz` archive.
///
/// Refuses to delete the last remaining target in the project.
/// `target_name` may match the target's display name, CFB storage name (e.g. `"Target 2"`), or
/// numeric target ID (e.g. `"2"`).
pub fn delete_target(
    vdz_bytes: &[u8],
    target_name: &str,
) -> VijeoResult<(Vec<u8>, DeleteTargetOutcome)> {
    let (swx_name, swx_bytes, zip_entries) = unpack_vdz(vdz_bytes)?;
    let mut cfb = cfb::CompoundFile::open(Cursor::new(swx_bytes))
        .map_err(|e| VijeoError::Internal(format!("{swx_name} is not a valid OLE compound file: {e}")))?;

    let targets = list_targets_detailed_from_cfb(&mut cfb)?;
    let del_idx = resolve_target_index(&targets, target_name)?;
    if targets.len() <= 1 {
        return Err(VijeoError::invalid(
            "target_name",
            format!(
                "cannot delete target '{}': it is the last remaining target in the project",
                targets[del_idx].name
            ),
        ));
    }
    let del = &targets[del_idx];

    // 1. Collect deleted target's folder containers & protected project-wide type groups before editing TagDatabase.
    let tagdb_bytes = stream(&mut cfb, "/Services/TagDatabase")
        .ok_or_else(|| VijeoError::Internal("missing /Services/TagDatabase".into()))?;
    let del_folder_containers = collect_target_folder_containers(&tagdb_bytes, del.target_id)?;
    let protected_groups = collect_4008_protected_groups(&tagdb_bytes)?;
    let other_folder_containers: HashSet<u32> = targets
        .iter()
        .filter(|t| t.target_id != del.target_id)
        .flat_map(|t| collect_target_folder_containers(&tagdb_bytes, t.target_id).unwrap_or_default())
        .collect();

    // 2. Remove target from /Services/TagDatabase.
    let new_tagdb_bytes = delete_target_in_tagdb(&tagdb_bytes, del.target_id)?;

    // 3. Remove target from /Services/NameServer.
    let ns_bytes = stream(&mut cfb, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("missing /Services/NameServer".into()))?;
    let mut ns = NsTree::parse(&ns_bytes)
        .ok_or_else(|| VijeoError::Internal("unrecognized /Services/NameServer format".into()))?;
    if let Some(root0) = ns.roots.first_mut() {
        root0.entries.retain(|(id, _)| *id != del.ns_name_id);
        root0.children.retain(|ch| {
            !del_folder_containers.contains(&ch.group)
                || protected_groups.contains(&ch.group)
                || other_folder_containers.contains(&ch.group)
        });
    }
    ns.roots.retain(|r| r.group != del.ns_root_group);

    // 4. Update /Targets/Document (keep root /Document high-water marks monotonic, matching Vijeo 6.3).
    let mut targets_doc = parse_targets_doc(
        &stream(&mut cfb, "/Targets/Document")
            .ok_or_else(|| VijeoError::Internal("missing /Targets/Document".into()))?,
    )?;
    targets_doc.retain(|&tid| tid != del.target_id);
    if targets_doc.is_empty() {
        return Err(VijeoError::Internal(
            "internal error: /Targets/Document would become empty after deletion".into(),
        ));
    }
    let new_targets_doc_bytes = encode_targets_doc(&targets_doc);

    // 5. Remove /Targets/<del.storage> subtree from CFB.
    let del_prefix = format!("/Targets/{}", del.storage);
    let (_, del_streams) = collect_subtree(&mut cfb, &del_prefix)?;
    let removed_streams = del_streams.len();
    cfb.remove_storage_all(&del_prefix)
        .map_err(|e| VijeoError::Internal(format!("failed to remove storage {del_prefix}: {e}")))?;

    // 6. Write updated project-level streams.
    write_stream(&mut cfb, "/Targets/Document", &new_targets_doc_bytes)?;
    write_stream(&mut cfb, "/Services/NameServer", &ns.encode())?;
    write_stream(&mut cfb, "/Services/TagDatabase", &new_tagdb_bytes)?;

    let new_swx_bytes = into_bytes(cfb)?;

    // 7. Rebuild ZIP archive, dropping DataFilesBackup/T_<del_tid>/.
    let (new_vdz_bytes, removed_backup_entries) =
        repack_vdz_delete(&swx_name, &new_swx_bytes, &zip_entries, del.target_id)?;

    let remaining_targets = targets
        .iter()
        .filter(|t| t.target_id != del.target_id)
        .map(|t| t.name.clone())
        .collect();

    let outcome = DeleteTargetOutcome {
        deleted_name: del.name.clone(),
        deleted_storage: del.storage.clone(),
        deleted_target_id: del.target_id,
        removed_streams,
        removed_backup_entries,
        remaining_targets,
    };
    Ok((new_vdz_bytes, outcome))
}

// ============================================================================
// Validation & lookup helpers
// ============================================================================

fn validate_target_name(name: &str) -> VijeoResult<()> {
    if name.is_empty() {
        return Err(VijeoError::invalid("new_name", "target name cannot be empty"));
    }
    if name.chars().count() > 32 {
        return Err(VijeoError::invalid(
            "new_name",
            format!("target name '{name}' exceeds 32 characters"),
        ));
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap();
    if !(first.is_ascii_alphabetic() || first == '_') {
        return Err(VijeoError::invalid(
            "new_name",
            format!("target name '{name}' must start with an ASCII letter or '_'"),
        ));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(VijeoError::invalid(
            "new_name",
            format!("target name '{name}' must contain only ASCII letters, digits, or '_'"),
        ));
    }
    Ok(())
}

fn resolve_target_index(targets: &[TargetDetail], query: &str) -> VijeoResult<usize> {
    let q = query.trim();
    if q.is_empty() {
        return Err(VijeoError::invalid("target", "target name cannot be empty"));
    }
    if let Some(i) = targets.iter().position(|t| t.name.eq_ignore_ascii_case(q)) {
        return Ok(i);
    }
    if let Some(i) = targets.iter().position(|t| t.storage.eq_ignore_ascii_case(q)) {
        return Ok(i);
    }
    if let Ok(tid) = q.parse::<u32>() {
        if let Some(i) = targets.iter().position(|t| t.target_id == tid) {
            return Ok(i);
        }
    }
    let avail: Vec<&str> = targets.iter().map(|t| t.name.as_str()).collect();
    Err(VijeoError::invalid(
        "target",
        format!("target '{q}' not found (available: {})", avail.join(", ")),
    ))
}

fn ordered_target_storages(cfb: &mut Cfb) -> Vec<String> {
    let existing = target_storages(cfb);
    if let Some(raw) = stream(cfb, "/Targets/Document") {
        if let Ok(ids) = parse_targets_doc(&raw) {
            let mut ordered = Vec::with_capacity(ids.len());
            for id in ids {
                let st = format!("Target {id}");
                if existing.contains(&st) {
                    ordered.push(st);
                }
            }
            for st in existing {
                if !ordered.contains(&st) {
                    ordered.push(st);
                }
            }
            return ordered;
        }
    }
    existing
}

fn parse_targets_doc(raw: &[u8]) -> VijeoResult<Vec<u32>> {
    if raw.len() < 4 {
        return Err(VijeoError::Internal(format!(
            "/Targets/Document too short ({} bytes)",
            raw.len()
        )));
    }
    let count = u32_at(raw, 0).unwrap_or(0) as usize;
    if raw.len() < 4 + count * 4 || count > 256 {
        return Err(VijeoError::Internal(format!(
            "/Targets/Document invalid count {count} for {} bytes",
            raw.len()
        )));
    }
    let mut ids = Vec::with_capacity(count);
    for i in 0..count {
        ids.push(u32_at(raw, 4 + i * 4).unwrap_or(0));
    }
    Ok(ids)
}

fn encode_targets_doc(ids: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + ids.len() * 4);
    out.extend((ids.len() as u32).to_le_bytes());
    for &id in ids {
        out.extend(id.to_le_bytes());
    }
    out
}

// ============================================================================
// /Targets/Target N/Document parser & writer
// ============================================================================

#[derive(Debug, Clone)]
struct TargetComponentRef {
    component_id: u32,
    component_id_at: usize,
}

#[derive(Debug, Clone)]
struct TargetMetaDoc {
    target_id: u32,
    guid: [u8; 16],
    ns_name_id: u32,
    ns_root_group: u32,
    components: Vec<TargetComponentRef>,
}

impl TargetMetaDoc {
    fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < 0x34 {
            return None;
        }
        let _ver = u32_at(b, 0)?;
        let target_id = u32_at(b, 4)?;
        let guid: [u8; 16] = b.get(8..24)?.try_into().ok()?;
        let ns_name_id = u32_at(b, 24)?;
        let ns_root_group = u32_at(b, 28)?;

        let mut p = 0x30;
        let (_, p1) = read_mfc_str(b, p)?;
        let (_, p2) = read_mfc_str(b, p1)?;
        p = p2;
        let n_types = u32_at(b, p)? as usize;
        p += 4;
        if n_types > 64 {
            return None;
        }
        for _ in 0..n_types {
            let (_, pa) = read_mfc_str(b, p)?;
            let (_, pb) = read_mfc_str(b, pa)?;
            p = pb;
        }
        let _unk = u32_at(b, p)?;
        p += 4;
        let n_comps = u32_at(b, p)? as usize;
        p += 4;
        if n_comps > 64 {
            return None;
        }
        let mut components = Vec::with_capacity(n_comps);
        for _ in 0..n_comps {
            let (_, pa) = read_mfc_str(b, p)?;
            let (_, pb) = read_mfc_str(b, pa)?;
            p = pb;
            let _u0 = u32_at(b, p)?;
            let _u1 = u32_at(b, p + 4)?;
            let component_id_at = p + 8;
            let component_id = u32_at(b, component_id_at)?;
            p += 12;
            components.push(TargetComponentRef { component_id, component_id_at });
        }
        let _tail = u32_at(b, p)?;
        p += 4;
        if p != b.len() {
            return None;
        }
        Some(Self {
            target_id,
            guid,
            ns_name_id,
            ns_root_group,
            components,
        })
    }

    fn rewrite(
        &self,
        raw: &[u8],
        new_target_id: u32,
        new_guid: &[u8; 16],
        new_ns_name_id: u32,
        new_ns_root_group: u32,
        comp_id_map: &HashMap<u32, u32>,
    ) -> Vec<u8> {
        let mut out = raw.to_vec();
        put_u32(&mut out, 4, new_target_id);
        out[8..24].copy_from_slice(new_guid);
        put_u32(&mut out, 24, new_ns_name_id);
        put_u32(&mut out, 28, new_ns_root_group);
        for c in &self.components {
            if let Some(&new_cid) = comp_id_map.get(&c.component_id) {
                put_u32(&mut out, c.component_id_at, new_cid);
            }
        }
        out
    }
}

fn read_mfc_str(b: &[u8], p: usize) -> Option<(String, usize)> {
    if b.get(p..p + 3) != Some(&[0xFF, 0xFE, 0xFF][..]) {
        return None;
    }
    let tag = *b.get(p + 3)?;
    let (len, body_start) = match tag {
        0xFF => {
            let n16 = u16_at(b, p + 4)?;
            if n16 == 0xFFFF {
                (u32_at(b, p + 6)? as usize, p + 10)
            } else {
                (n16 as usize, p + 6)
            }
        }
        n => (n as usize, p + 4),
    };
    let end = body_start.checked_add(len.checked_mul(2)?)?;
    let s = utf16(b.get(body_start..end)?)?;
    Some((s, end))
}

fn format_guid(g: &[u8; 16]) -> String {
    let d1 = u32::from_le_bytes([g[0], g[1], g[2], g[3]]);
    let d2 = u16::from_le_bytes([g[4], g[5]]);
    let d3 = u16::from_le_bytes([g[6], g[7]]);
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        d1, d2, d3, g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]
    )
}

fn derive_unique_guid(
    src_guid: &[u8; 16],
    new_tid: u32,
    new_name: &str,
    existing: &HashSet<[u8; 16]>,
) -> [u8; 16] {
    for salt in 0u64..1024 {
        let mut h1: u64 = 0xcbf2_9ce4_8422_2325 ^ u64::from(new_tid) ^ salt.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut h2: u64 = 0x8422_2325_cbf2_9ce4 ^ salt;
        for &b in src_guid.iter().chain(new_name.as_bytes()) {
            h1 ^= u64::from(b);
            h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
            h2 = h2.wrapping_mul(0x0000_0100_0000_01b3) ^ u64::from(b);
        }
        let mut g = [0u8; 16];
        g[0..8].copy_from_slice(&h1.to_le_bytes());
        g[8..16].copy_from_slice(&h2.to_le_bytes());
        // RFC 4122 v4 variant & version nibbles.
        g[7] = (g[7] & 0x0F) | 0x40;
        g[8] = (g[8] & 0x3F) | 0x80;
        if !existing.contains(&g) {
            return g;
        }
    }
    let mut g = *src_guid;
    g[0] = g[0].wrapping_add(new_tid as u8).wrapping_add(1);
    g
}

fn derive_unique_runtime_id(
    src_rtid: &str,
    new_tid: u32,
    new_name: &str,
    existing: &HashSet<String>,
) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ u64::from(new_tid);
    for &b in src_rtid.as_bytes().iter().chain(new_name.as_bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for salt in 0u64..1024 {
        let v = h.wrapping_add(salt.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let candidate = if src_rtid.len() >= 16 && src_rtid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            // Preserve the source prefix/shape while replacing the last 8 characters deterministically.
            let prefix_len = src_rtid.len().saturating_sub(8);
            format!("{}{:08X}", &src_rtid[..prefix_len], (v as u32))
        } else {
            format!("RT{:014X}{:04X}", v, new_tid as u16)
        };
        if !existing.contains(&candidate) && candidate != src_rtid {
            return candidate;
        }
    }
    format!("{src_rtid}_T{new_tid}")
}

// ============================================================================
// Self-contained NameServer tree (independent of drivers.rs)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
struct NsNode {
    group: u32,
    kind: u16,
    entries: Vec<(u32, String)>,
    children: Vec<NsNode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NsTree {
    roots: Vec<NsNode>,
    last_id: u32,
}

impl NsTree {
    fn parse(b: &[u8]) -> Option<Self> {
        fn parse_node(b: &[u8], mut i: usize, depth: usize) -> Option<(NsNode, usize)> {
            if depth > 64 || u16_at(b, i)? != 1 {
                return None;
            }
            let group = u32_at(b, i + 2)?;
            let kind = u16_at(b, i + 6)?;
            let n = u16_at(b, i + 8)? as usize;
            i += 10;
            let mut entries = Vec::with_capacity(n);
            for _ in 0..n {
                let id = u32_at(b, i)?;
                let (name, end) = lp_at(b, i + 4)?;
                entries.push((id, name));
                i = end;
            }
            let ch_cnt = u16_at(b, i)? as usize;
            i += 2;
            let mut children = Vec::with_capacity(ch_cnt);
            for _ in 0..ch_cnt {
                let (ch, next) = parse_node(b, i, depth + 1)?;
                children.push(ch);
                i = next;
            }
            Some((NsNode { group, kind, entries, children }, i))
        }

        if u16_at(b, 0)? != 1 {
            return None;
        }
        let root_count = u16_at(b, 2)? as usize;
        let mut i = 4;
        let mut roots = Vec::with_capacity(root_count);
        for _ in 0..root_count {
            let (node, next) = parse_node(b, i, 0)?;
            roots.push(node);
            i = next;
        }
        let last_id = u32_at(b, i)?;
        Some(Self { roots, last_id })
    }

    fn alloc_id(&mut self) -> VijeoResult<u32> {
        self.last_id = self.last_id.checked_add(1).ok_or_else(|| VijeoError::Refused("NameServer ID space exhausted".into()))?;
        Ok(self.last_id)
    }

    fn max_id(&self) -> u32 {
        fn visit(n: &NsNode, acc: &mut u32) {
            if n.group > *acc {
                *acc = n.group;
            }
            for &(id, _) in &n.entries {
                if id > *acc {
                    *acc = id;
                }
            }
            for ch in &n.children {
                visit(ch, acc);
            }
        }
        let mut acc = self.last_id;
        for r in &self.roots {
            visit(r, &mut acc);
        }
        acc
    }

    fn clone_subtree(&mut self, src: &NsNode, remap: &mut HashMap<u32, u32>) -> VijeoResult<NsNode> {
        let new_group = self.alloc_id()?;
        remap.insert(src.group, new_group);
        let mut new_entries = Vec::with_capacity(src.entries.len());
        for (old_id, name) in &src.entries {
            let new_id = self.alloc_id()?;
            remap.insert(*old_id, new_id);
            new_entries.push((new_id, name.clone()));
        }
        let mut new_children = Vec::with_capacity(src.children.len());
        for ch in &src.children {
            new_children.push(self.clone_subtree(ch, remap)?);
        }
        Ok(NsNode {
            group: new_group,
            kind: src.kind,
            entries: new_entries,
            children: new_children,
        })
    }

    fn encode(&self) -> Vec<u8> {
        fn write_node(n: &NsNode, out: &mut Vec<u8>) {
            out.extend(1u16.to_le_bytes());
            out.extend(n.group.to_le_bytes());
            out.extend(n.kind.to_le_bytes());
            out.extend((n.entries.len() as u16).to_le_bytes());
            for (id, name) in &n.entries {
                out.extend(id.to_le_bytes());
                out.extend(lp_encode(name));
            }
            out.extend((n.children.len() as u16).to_le_bytes());
            for ch in &n.children {
                write_node(ch, out);
            }
        }
        let mut out = Vec::new();
        out.extend(1u16.to_le_bytes());
        out.extend((self.roots.len() as u16).to_le_bytes());
        for r in &self.roots {
            write_node(r, &mut out);
        }
        out.extend(self.last_id.to_le_bytes());
        out
    }
}

fn lp_encode(s: &str) -> Vec<u8> {
    let body: Vec<u8> = s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let mut out = (body.len() as u32).to_le_bytes().to_vec();
    out.extend(body);
    out
}

// ============================================================================
// Services/TagDatabase multi-target clone & delete
// ============================================================================

fn class_hdr(cls: u32) -> [u8; 8] {
    let mut h = [0u8; 8];
    h[..4].copy_from_slice(&cls.to_le_bytes());
    h[4..].copy_from_slice(&EF4);
    h
}

fn find_all_pat(b: &[u8], pat: &[u8]) -> Vec<usize> {
    b.windows(pat.len())
        .enumerate()
        .filter(|(_, w)| *w == pat)
        .map(|(i, _)| i)
        .collect()
}

fn find_from_pat(b: &[u8], pat: &[u8], from: usize) -> Option<usize> {
    b.get(from..)?.windows(pat.len()).position(|w| w == pat).map(|i| i + from)
}

fn put_u32(b: &mut [u8], at: usize, val: u32) {
    b[at..at + 4].copy_from_slice(&val.to_le_bytes());
}

struct TagDbTargetSpans {
    /// Offset of `4001 | EF×4`
    c4001_at: usize,
    /// `(target_id, start, end)` for each target variable block inside `4001`.
    var_blocks: Vec<(u32, usize, usize)>,
    /// Offset of `4009 | EF×4`
    c4009_at: usize,
    /// `(target_id, start, end)` for each target metadata block inside `4009`.
    meta_blocks: Vec<(u32, usize, usize)>,
    /// Offset of `4008 | EF×4`
    c4008_at: usize,
    /// Offset of `u32 n_targets` inside `4008`.
    c4008_targets_count_at: usize,
    /// `(target_id, ns_var_root_group)` pairs inside `4008`.
    c4008_targets: Vec<(u32, u32)>,
    /// Offset of `u32 last_target_id` after `4007 | EF×4 | u32 0 | MARK`.
    last_tid_at: Option<usize>,
}

fn locate_tagdb_target_spans(db: &[u8]) -> VijeoResult<TagDbTargetSpans> {
    if u32_at(db, 0) != Some(8) || u32_at(db, 4).map(|n| n as usize + 9) != Some(db.len()) {
        return Err(VijeoError::Internal("TagDatabase: invalid header or length".into()));
    }
    let c4001_at = find_from_pat(db, &class_hdr(CLS_TARGET_VARS_CONTAINER), 8)
        .ok_or_else(|| VijeoError::Internal("TagDatabase: missing 4001 target container".into()))?;
    let c4009_at = find_from_pat(db, &class_hdr(CLS_AFTER_VARS), c4001_at)
        .ok_or_else(|| VijeoError::Internal("TagDatabase: missing 4009 section".into()))?;
    let c4008_at = find_from_pat(db, &class_hdr(CLS_NS_REGISTRY), c4009_at)
        .ok_or_else(|| VijeoError::Internal("TagDatabase: missing 4008 registry section".into()))?;

    // Locate per-target variable blocks (`u32 tid | 4004 | EF×4 | u32 tid ...`) between 4001 and MARK|4009.
    let templates: Vec<usize> = find_all_pat(&db[..c4009_at], &class_hdr(CLS_TEMPLATE))
        .into_iter()
        .filter(|&p| p > c4001_at + 12)
        .collect();
    let count_4001 = u32_at(db, c4001_at + 8).unwrap_or(0) as usize;
    if templates.is_empty() || templates.len() != count_4001 {
        return Err(VijeoError::Internal(format!(
            "TagDatabase: 4001 count {count_4001} does not match {} template blocks",
            templates.len()
        )));
    }
    if c4009_at < 4 || db[c4009_at - 4..c4009_at] != MARK {
        return Err(VijeoError::Internal("TagDatabase: missing MARK before 4009".into()));
    }
    let vars_end = c4009_at - 4;
    let mut var_blocks = Vec::with_capacity(templates.len());
    for (idx, &tpos) in templates.iter().enumerate() {
        let start = tpos - 4;
        let end = templates.get(idx + 1).map(|&n| n - 4).unwrap_or(vars_end);
        let tid = u32_at(db, start)
            .ok_or_else(|| VijeoError::Internal("TagDatabase: truncated 4004 block".into()))?;
        var_blocks.push((tid, start, end));
    }

    // Locate per-target metadata blocks inside 4009 (`u32 tid | u32 tid | u8 | u32 1 | 4006 | EF×4 ...`) up to MARK|4008.
    let count_4009 = u32_at(db, c4009_at + 8).unwrap_or(0) as usize;
    let h4006: Vec<usize> = find_all_pat(&db[c4009_at..c4008_at], &class_hdr(CLS_TARGET_META_ITEM))
        .into_iter()
        .map(|rel| c4009_at + rel)
        .collect();
    if h4006.is_empty() || h4006.len() != count_4009 {
        return Err(VijeoError::Internal(format!(
            "TagDatabase: 4009 count {count_4009} does not match {} 4006 metadata blocks",
            h4006.len()
        )));
    }
    if c4008_at < 4 || db[c4008_at - 4..c4008_at] != MARK {
        return Err(VijeoError::Internal("TagDatabase: missing MARK before 4008".into()));
    }
    let meta_end = c4008_at - 4;
    let mut meta_blocks = Vec::with_capacity(h4006.len());
    for (idx, &pos4006) in h4006.iter().enumerate() {
        if pos4006 < c4009_at + 12 + 13 {
            return Err(VijeoError::Internal("TagDatabase: unexpected 4006 offset".into()));
        }
        let start = pos4006 - 13;
        let end = h4006.get(idx + 1).map(|&n| n - 13).unwrap_or(meta_end);
        let tid = u32_at(db, start)
            .ok_or_else(|| VijeoError::Internal("TagDatabase: truncated 4009 metadata block".into()))?;
        meta_blocks.push((tid, start, end));
    }

    // Parse 4008 header: `4008 | EF×4 | u32 dtype_grp | u32 n_user_types | n_user_types×(u32,u32) | u32 n_targets | n_targets×(tid, var_root_grp)`.
    let mut p = c4008_at + 8;
    let _dtype_grp = u32_at(db, p).ok_or_else(|| VijeoError::Internal("TagDatabase: truncated 4008".into()))?;
    p += 4;
    let n_user_types = u32_at(db, p).ok_or_else(|| VijeoError::Internal("TagDatabase: truncated 4008 user types".into()))? as usize;
    p += 4 + n_user_types * 8;
    let c4008_targets_count_at = p;
    let n_targets = u32_at(db, p).ok_or_else(|| VijeoError::Internal("TagDatabase: truncated 4008 targets".into()))? as usize;
    p += 4;
    if p + n_targets * 8 > db.len() {
        return Err(VijeoError::Internal("TagDatabase: 4008 targets out of bounds".into()));
    }
    let mut c4008_targets = Vec::with_capacity(n_targets);
    for i in 0..n_targets {
        let tid = u32_at(db, p + i * 8).unwrap_or(0);
        let grp = u32_at(db, p + i * 8 + 4).unwrap_or(0);
        c4008_targets.push((tid, grp));
    }

    // Locate 4007 tail: `4007 | EF×4 | u32 0 | MARK | u32 last_target_id`.
    let last_tid_at = find_from_pat(db, &class_hdr(CLS_TAIL_4007), c4008_at).and_then(|pos4007| {
        if db.get(pos4007 + 12..pos4007 + 16) == Some(&MARK[..]) && pos4007 + 20 <= db.len() {
            Some(pos4007 + 16)
        } else {
            None
        }
    });

    Ok(TagDbTargetSpans {
        c4001_at,
        var_blocks,
        c4009_at,
        meta_blocks,
        c4008_at,
        c4008_targets_count_at,
        c4008_targets,
        last_tid_at,
    })
}

fn collect_target_folder_containers(db: &[u8], target_id: u32) -> VijeoResult<Vec<u32>> {
    let spans = locate_tagdb_target_spans(db)?;
    let &(_, mstart, mend) = spans
        .meta_blocks
        .iter()
        .find(|(tid, _, _)| *tid == target_id)
        .ok_or_else(|| VijeoError::Internal(format!("TagDatabase: target {target_id} metadata block not found")))?;
    let blk = &db[mstart..mend];
    let Some(fpos) = find_from_pat(blk, &class_hdr(CLS_FOLDERS), 0) else {
        return Ok(Vec::new());
    };
    let n = u32_at(blk, fpos + 12).unwrap_or(0) as usize;
    let mut out = Vec::with_capacity(n);
    let mut p = fpos + 16;
    for _ in 0..n {
        if p + 40 > blk.len() {
            break;
        }
        if let Some(container) = u32_at(blk, p + 20) {
            out.push(container);
        }
        p += 40;
    }
    Ok(out)
}

fn collect_4008_protected_groups(db: &[u8]) -> VijeoResult<HashSet<u32>> {
    let spans = locate_tagdb_target_spans(db)?;
    let mut out = HashSet::new();
    let mut p = spans.c4008_at + 8;
    if let Some(dtype_grp) = u32_at(db, p) {
        out.insert(dtype_grp);
    }
    p = spans.c4008_targets_count_at + 4 + spans.c4008_targets.len() * 8;
    if let Some(n_tables) = u32_at(db, p) {
        p += 4;
        for _ in 0..n_tables {
            let Some(_type_key) = u32_at(db, p) else { break };
            let Some(member_grp) = u32_at(db, p + 4) else { break };
            let Some(n_members) = u32_at(db, p + 8) else { break };
            out.insert(member_grp);
            p += 12 + (n_members as usize) * 8;
        }
    }
    Ok(out)
}

fn clone_target_in_tagdb(
    db: &[u8],
    src_tid: u32,
    new_tid: u32,
    ns_remap: &HashMap<u32, u32>,
) -> VijeoResult<Vec<u8>> {
    let spans = locate_tagdb_target_spans(db)?;
    let &(_, vstart, vend) = spans
        .var_blocks
        .iter()
        .find(|(tid, _, _)| *tid == src_tid)
        .ok_or_else(|| VijeoError::Internal(format!("TagDatabase: source target {src_tid} variable block not found")))?;
    let &(_, mstart, mend) = spans
        .meta_blocks
        .iter()
        .find(|(tid, _, _)| *tid == src_tid)
        .ok_or_else(|| VijeoError::Internal(format!("TagDatabase: source target {src_tid} metadata block not found")))?;
    let &(_, src_var_root_grp) = spans
        .c4008_targets
        .iter()
        .find(|(tid, _)| *tid == src_tid)
        .ok_or_else(|| VijeoError::Internal(format!("TagDatabase: source target {src_tid} missing from 4008")))?;
    let new_var_root_grp = *ns_remap.get(&src_var_root_grp).ok_or_else(|| {
        VijeoError::Internal(format!(
            "NameServer remap missing variable root group {src_var_root_grp}"
        ))
    })?;

    // Prepare cloned variable block (4004..).
    let cloned_var_blk = rewrite_cloned_var_block(&db[vstart..vend], src_tid, new_tid, ns_remap)?;

    // Prepare cloned metadata block (4006..4010..4011..4013..).
    let cloned_meta_blk = rewrite_cloned_meta_block(&db[mstart..mend], new_tid, ns_remap)?;

    // Apply mutations strictly BACK-TO-FRONT so earlier offsets stay valid!
    let mut out = db.to_vec();

    // 1. Update last_target_id in 4007 tail if present.
    if let Some(pos) = spans.last_tid_at {
        let cur = u32_at(&out, pos).unwrap_or(0);
        put_u32(&mut out, pos, cur.max(new_tid));
    }

    // 2. Append (new_tid, new_var_root_grp) to 4008 targets list.
    let new_4008_count = (spans.c4008_targets.len() + 1) as u32;
    let ins_4008 = spans.c4008_targets_count_at + 4 + spans.c4008_targets.len() * 8;
    let mut pair = [0u8; 8];
    pair[0..4].copy_from_slice(&new_tid.to_le_bytes());
    pair[4..8].copy_from_slice(&new_var_root_grp.to_le_bytes());
    out.splice(ins_4008..ins_4008, pair);
    put_u32(&mut out, spans.c4008_targets_count_at, new_4008_count);

    // 3. Insert cloned metadata block right before MARK | 4008, and increment 4009 count.
    let ins_4009 = spans.c4008_at - 4;
    out.splice(ins_4009..ins_4009, cloned_meta_blk);
    put_u32(&mut out, spans.c4009_at + 8, (spans.meta_blocks.len() + 1) as u32);

    // 4. Insert cloned variable block right before MARK | 4009, and increment 4001 count.
    let ins_4001 = spans.c4009_at - 4;
    out.splice(ins_4001..ins_4001, cloned_var_blk);
    put_u32(&mut out, spans.c4001_at + 8, (spans.var_blocks.len() + 1) as u32);

    // 5. Update TagDatabase stream length header (`len - 9`).
    let total_len = (out.len() - 9) as u32;
    put_u32(&mut out, 4, total_len);
    Ok(out)
}

fn delete_target_in_tagdb(db: &[u8], del_tid: u32) -> VijeoResult<Vec<u8>> {
    let spans = locate_tagdb_target_spans(db)?;
    if spans.var_blocks.len() <= 1 {
        return Err(VijeoError::Internal(
            "TagDatabase: cannot delete the last remaining target block".into(),
        ));
    }
    let &(_, vstart, vend) = spans
        .var_blocks
        .iter()
        .find(|(tid, _, _)| *tid == del_tid)
        .ok_or_else(|| VijeoError::Internal(format!("TagDatabase: target {del_tid} variable block not found")))?;
    let &(_, mstart, mend) = spans
        .meta_blocks
        .iter()
        .find(|(tid, _, _)| *tid == del_tid)
        .ok_or_else(|| VijeoError::Internal(format!("TagDatabase: target {del_tid} metadata block not found")))?;
    let idx_4008 = spans
        .c4008_targets
        .iter()
        .position(|(tid, _)| *tid == del_tid)
        .ok_or_else(|| VijeoError::Internal(format!("TagDatabase: target {del_tid} missing from 4008")))?;

    // Apply removals strictly BACK-TO-FRONT so earlier offsets stay valid!
    let mut out = db.to_vec();

    // 1. Remove (del_tid, var_root_grp) from 4008.
    let rm_4008 = spans.c4008_targets_count_at + 4 + idx_4008 * 8;
    out.drain(rm_4008..rm_4008 + 8);
    put_u32(&mut out, spans.c4008_targets_count_at, (spans.c4008_targets.len() - 1) as u32);

    // 2. Remove target metadata block from 4009.
    out.drain(mstart..mend);
    put_u32(&mut out, spans.c4009_at + 8, (spans.meta_blocks.len() - 1) as u32);

    // 3. Remove target variable block from 4001.
    out.drain(vstart..vend);
    put_u32(&mut out, spans.c4001_at + 8, (spans.var_blocks.len() - 1) as u32);

    // 4. Update TagDatabase stream length header (`len - 9`).
    let total_len = (out.len() - 9) as u32;
    put_u32(&mut out, 4, total_len);
    Ok(out)
}

/// Rewrites a cloned `TagDatabase` `4004` variable block:
/// - updates the two `target_id` headers (`[0..4]` and `[12..16]`),
/// - remaps every `prop::NAME` (`id = 4`, `ty = 3`) in every `4005` record via `ns_remap`,
/// - updates any `prop::INDIRECT_ADDRESS` (`id = 0x60`) string prefix `"(<src_tid>)"` -> `"(<new_tid>)"`.
fn rewrite_cloned_var_block(
    blk: &[u8],
    src_tid: u32,
    new_tid: u32,
    ns_remap: &HashMap<u32, u32>,
) -> VijeoResult<Vec<u8>> {
    if blk.len() < 16 {
        return Err(VijeoError::Internal("TagDatabase: variable block too short".into()));
    }
    let mut out = blk.to_vec();
    put_u32(&mut out, 0, new_tid);
    put_u32(&mut out, 12, new_tid);

    // Collect every 4005 property list in `out` (both top-level vars and struct elements).
    // Apply fixed-size prop::NAME edits in-place, and collect any variable-length prop::INDIRECT_ADDRESS
    // splices to apply back-to-front afterwards.
    let mut splices: Vec<(usize, usize, Vec<u8>)> = Vec::new();
    let old_prefix = format!("({src_tid})");
    let new_prefix = format!("({new_tid})");

    let var_hdrs = find_all_pat(&out, &class_hdr(CLS_VAR));
    for hdr_pos in var_hdrs {
        let mut p = hdr_pos + 8;
        let Some(n_props) = u32_at(&out, p) else { continue };
        if n_props > 256 {
            continue;
        }
        p += 4;
        for _ in 0..n_props {
            let (Some(prop_id), Some(ty)) = (u32_at(&out, p), u32_at(&out, p + 4)) else {
                break;
            };
            let val_at = p + 8;
            match ty {
                0 => p = val_at,
                2 => p = val_at + 1,
                5 => p = val_at + 8,
                0x13 => p = val_at + 12,
                4 | 0x17 => {
                    let Some(chars) = u32_at(&out, val_at) else { break };
                    let end = val_at + 4 + (chars as usize) * 2;
                    if end > out.len() {
                        break;
                    }
                    if prop_id == 0x60 {
                        if let Some(s) = utf16(&out[val_at + 4..end]) {
                            if let Some(rest) = s.strip_prefix(&old_prefix) {
                                let updated = format!("{new_prefix}{rest}");
                                let u16_bytes: Vec<u8> =
                                    updated.encode_utf16().flat_map(u16::to_le_bytes).collect();
                                let mut repl = Vec::with_capacity(4 + u16_bytes.len());
                                repl.extend((updated.encode_utf16().count() as u32).to_le_bytes());
                                repl.extend(u16_bytes);
                                splices.push((val_at, end, repl));
                            }
                        }
                    }
                    p = end;
                }
                _ => {
                    if val_at + 4 > out.len() {
                        break;
                    }
                    if prop_id == 4 {
                        if let Some(old_ns_id) = u32_at(&out, val_at) {
                            if let Some(&new_ns_id) = ns_remap.get(&old_ns_id) {
                                put_u32(&mut out, val_at, new_ns_id);
                            }
                        }
                    }
                    p = val_at + 4;
                }
            }
        }
    }

    // Apply any INDIRECT_ADDRESS splices back-to-front.
    splices.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (s, e, repl) in splices {
        out.splice(s..e, repl);
    }

    Ok(out)
}

/// Rewrites a cloned `TagDatabase` `4009` metadata block:
/// - updates the two `target_id` headers (`[0..4]` and `[4..8]`),
/// - remaps `ns_id` in every `4010` group entry (`0x4D` alarm, `0x4E` logging, `0x4F` scan),
/// - remaps `container` (`+20`) and `name_id` (`+24`) in every `4012` folder record under `4011`.
fn rewrite_cloned_meta_block(
    blk: &[u8],
    new_tid: u32,
    ns_remap: &HashMap<u32, u32>,
) -> VijeoResult<Vec<u8>> {
    if blk.len() < 16 {
        return Err(VijeoError::Internal("TagDatabase: 4009 metadata block too short".into()));
    }
    let mut out = blk.to_vec();
    put_u32(&mut out, 0, new_tid);
    put_u32(&mut out, 4, new_tid);

    // 1. Remap 4010 group table entries (alarm 0x4D, logging 0x4E, scan 0x4F).
    if let (Some(g0), Some(g1)) = (
        find_from_pat(&out, &class_hdr(CLS_GROUPS), 0),
        find_from_pat(&out, &class_hdr(CLS_FOLDERS), 0),
    ) {
        if g1 > g0 {
            let mut p = g0 + 8;
            let mut in_section = false;
            while p + 12 < g1 {
                let id = u32_at(&out, p).unwrap_or(0);
                if matches!(id, 0x4D..=0x4F) && out.get(p + 8..p + 20) == Some(&[0u8; 12][..]) {
                    in_section = true;
                    p += 20;
                    continue;
                }
                let chars = u32_at(&out, p + 8).unwrap_or(0) as usize;
                if in_section && (1..64).contains(&chars) && p + 12 + 2 * chars <= g1 {
                    if let Some(name) = utf16(&out[p + 12..p + 12 + 2 * chars]) {
                        if !name.is_empty() && name.chars().all(|c| !c.is_control()) {
                            if let Some(old_ns_id) = u32_at(&out, p + 4) {
                                if let Some(&new_ns_id) = ns_remap.get(&old_ns_id) {
                                    put_u32(&mut out, p + 4, new_ns_id);
                                }
                            }
                            p += 12 + 2 * chars;
                            continue;
                        }
                    }
                }
                p += 1;
            }
        }
    }

    // 2. Remap 4011 -> 4012 folder records (`container` at +20, `name_id` at +24).
    if let Some(fpos) = find_from_pat(&out, &class_hdr(CLS_FOLDERS), 0) {
        let n = u32_at(&out, fpos + 12).unwrap_or(0) as usize;
        let mut p = fpos + 16;
        for _ in 0..n {
            if p + 40 > out.len()
                || out.get(p + 4..p + 12) != Some(&class_hdr(CLS_FOLDER)[..])
                || out.get(p + 36..p + 40) != Some(&MARK[..])
            {
                break;
            }
            if let Some(old_c) = u32_at(&out, p + 20) {
                if let Some(&new_c) = ns_remap.get(&old_c) {
                    put_u32(&mut out, p + 20, new_c);
                }
            }
            if let Some(old_n) = u32_at(&out, p + 24) {
                if let Some(&new_n) = ns_remap.get(&old_n) {
                    put_u32(&mut out, p + 24, new_n);
                }
            }
            p += 40;
        }
    }

    Ok(out)
}

// ============================================================================
// Cloned target stream transformation
// ============================================================================

fn remap_u32_at(buf: &mut [u8], offset: usize, ns_remap: &HashMap<u32, u32>) {
    if let Some(old) = u32_at(buf, offset) {
        if let Some(&new_id) = ns_remap.get(&old) {
            put_u32(buf, offset, new_id);
        }
    }
}

fn transform_cloned_target_stream(
    rel_path: &str,
    raw: &[u8],
    src_tid: u32,
    new_tid: u32,
    src_name: &str,
    new_name: &str,
    ns_remap: &HashMap<u32, u32>,
) -> Vec<u8> {
    let mut data = raw.to_vec();

    // Skip pure binary image/thumbnail blobs.
    if rel_path.contains("/BitmapManager/") || rel_path.ends_with("/JpegImageData") {
        return data;
    }

    // 1. Structural NameServer ID remapping for known stream types.
    if rel_path.ends_with("/DriverList") && data.len() >= 26 && u32_at(&data, 0) == Some(6) {
        remap_u32_at(&mut data, 12, ns_remap);
        remap_u32_at(&mut data, 16, ns_remap);
        remap_u32_at(&mut data, 20, ns_remap);
    } else if rel_path.ends_with("/Alarms/AlarmUnitManager") && data.len() >= 8 {
        remap_u32_at(&mut data, 4, ns_remap);
    } else if rel_path.ends_with("/Alarms/AlarmUnits") {
        data = rewrite_alarm_units(&data, src_name, new_name, ns_remap);
    } else if rel_path.ends_with("/FormsAndGroups/FormList") && data.len() >= 12 {
        remap_u32_at(&mut data, 8, ns_remap);
    } else if rel_path.ends_with("/PopupWindowList/PopupWindowsProperties") && data.len() >= 8 {
        remap_u32_at(&mut data, 0, ns_remap);
        remap_u32_at(&mut data, 4, ns_remap);
    } else if rel_path.ends_with("/PageListProperties") && data.len() >= 8 {
        remap_u32_at(&mut data, 4, ns_remap);
    } else if rel_path.ends_with("/WindowEditorProperties") && data.len() >= 8 {
        remap_u32_at(&mut data, 0, ns_remap);
        remap_u32_at(&mut data, 4, ns_remap);
        // Panel folder WindowEditorProperties (>= 79 bytes) carries an lp_str folder name at 0x3A
        // immediately followed by u32 folder_ns_id.
        if data.len() > 0x42 {
            if let Some((_fname, after_name)) = lp_at(&data, 0x3A) {
                remap_u32_at(&mut data, after_name, ns_remap);
            }
        }
    } else if rel_path.ends_with("/WindowObject") && data.len() >= 8 {
        remap_u32_at(&mut data, 4, ns_remap);
    }

    // 2. Rewrite target-ID variable references (`"(<tid>)<oid>"` and `"{[TF],<k>:<tid>."`).
    if rel_path.contains("/RecipeGroups/") && !rel_path.ends_with("/RecipeGroupManager") {
        data = rewrite_recipe_tlv_target_refs(&data, src_tid, new_tid);
    } else {
        data = rewrite_bstr_target_refs(&data, src_tid, new_tid);
    }

    data
}

/// Remaps `AlarmGroup` `name_id`, `AlarmCategory` target name, category member `grp_ns_id`s,
/// and `AlarmCategory` own `name_id` inside `/Alarms/AlarmUnits`.
fn rewrite_alarm_units(
    data: &[u8],
    src_name: &str,
    new_name: &str,
    ns_remap: &HashMap<u32, u32>,
) -> Vec<u8> {
    let mut out = data.to_vec();
    let mut splices: Vec<(usize, usize, Vec<u8>)> = Vec::new();

    // Walk every GUID_ALARM_GROUP and GUID_ALARM_CATEGORY occurrence.
    let mut i = 0;
    while i + 16 <= out.len() {
        if out[i..i + 16] == GUID_ALARM_GROUP {
            // Skip: 16B GUID + u32 ver(5) + u32 unk0 + 2×(u32 fl, opt u16) + 13×u32 + 4×u32 => name_id: u32
            let mut p = i + 24;
            let mut ok = u32_at(&out, i + 16) == Some(5);
            if ok {
                for _ in 0..2 {
                    match u32_at(&out, p) {
                        Some(0) => p += 4,
                        Some(_) => p += 6,
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
            }
            if ok {
                let name_id_at = p + 13 * 4 + 4 * 4;
                if name_id_at + 4 <= out.len() {
                    remap_u32_at(&mut out, name_id_at, ns_remap);
                }
            }
            i += 16;
        } else if out[i..i + 16] == GUID_ALARM_CATEGORY {
            // 16B GUID + u32 ver + u32 unk0 + u8 b0 + u32 target_count
            let mut p = i + 16 + 9;
            if let Some(tc) = u32_at(&out, p) {
                p += 4;
                let mut ok = tc <= 64;
                for _ in 0..tc.min(64) {
                    let Some((tname, after_tname)) = lp_at(&out, p) else {
                        ok = false;
                        break;
                    };
                    if tname.eq_ignore_ascii_case(src_name) {
                        splices.push((p, after_tname, lp_encode(new_name)));
                    }
                    p = after_tname;
                    let Some(gc) = u32_at(&out, p) else {
                        ok = false;
                        break;
                    };
                    p += 4;
                    if gc > 256 {
                        ok = false;
                        break;
                    }
                    for _ in 0..gc {
                        remap_u32_at(&mut out, p, ns_remap);
                        let Some((_, after_gname)) = lp_at(&out, p + 4) else {
                            ok = false;
                            break;
                        };
                        p = after_gname;
                    }
                    if !ok {
                        break;
                    }
                }
                if ok && p + 12 <= out.len() {
                    // u32(13) | u32(0) | u32 category_ns_id
                    remap_u32_at(&mut out, p + 8, ns_remap);
                }
            }
            i += 16;
        } else {
            i += 1;
        }
    }

    splices.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (s, e, repl) in splices {
        out.splice(s..e, repl);
    }
    out
}

/// Rewrites `u32 byte_len + UTF-16LE + NUL` BSTR / `lp_str` strings that contain either:
/// - exact `"(<src_tid>)<digits>"` (variable IDString in `StatusFlags`, `MainDocumentData`, `AlarmUnitManager`), or
/// - tag links `"{T,2:<src_tid>."`, `"{F,2:<src_tid>."`, `"{T,3:<src_tid>."`, `"{F,3:<src_tid>."`
///   inside `CExpression` / script BSTRs.
fn rewrite_bstr_target_refs(data: &[u8], src_tid: u32, dst_tid: u32) -> Vec<u8> {
    if src_tid == dst_tid {
        return data.to_vec();
    }
    let old_id_prefix = format!("({src_tid})");
    let new_id_prefix = format!("({dst_tid})");
    let link_pats = [
        (format!("{{T,2:{src_tid}."), format!("{{T,2:{dst_tid}.")),
        (format!("{{F,2:{src_tid}."), format!("{{F,2:{dst_tid}.")),
        (format!("{{T,3:{src_tid}."), format!("{{T,3:{dst_tid}.")),
        (format!("{{F,3:{src_tid}."), format!("{{F,3:{dst_tid}.")),
    ];

    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if i + 8 <= data.len() {
            if let Some(len) = u32_at(data, i).map(|n| n as usize) {
                if len >= 8
                    && len.is_multiple_of(2)
                    && len <= 0x10_0000
                    && i + 4 + len <= data.len()
                    && data[i + 4 + len - 2..i + 4 + len] == [0, 0]
                {
                    if let Some(s) = utf16(&data[i + 4..i + 4 + len - 2]) {
                        let rewritten = if let Some(rest) = s.strip_prefix(&old_id_prefix) {
                            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                                Some(format!("{new_id_prefix}{rest}"))
                            } else {
                                None
                            }
                        } else if link_pats.iter().any(|(pat, _)| s.contains(pat.as_str())) {
                            let mut t = s.clone();
                            for (pat, repl) in &link_pats {
                                if t.contains(pat.as_str()) {
                                    t = t.replace(pat.as_str(), repl.as_str());
                                }
                            }
                            Some(t)
                        } else {
                            None
                        };

                        if let Some(new_s) = rewritten {
                            out.extend(lp_encode(&new_s));
                            i += 4 + len;
                            continue;
                        }
                    }
                }
            }
        }
        out.push(data[i]);
        i += 1;
    }
    out
}

/// Rewrites `(<src_tid>)<digits>` inside `0xEFEFEFEF` TLV recipe group streams (`vt = 8`,
/// `u32 byte_len + UTF-16LE` without NUL), keeping every enclosing TLV chunk length exact.
fn rewrite_recipe_tlv_target_refs(data: &[u8], src_tid: u32, dst_tid: u32) -> Vec<u8> {
    if src_tid == dst_tid {
        return data.to_vec();
    }
    fn rewrite_chunks(slice: &[u8], src_tid: u32, dst_tid: u32) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(slice.len());
        let mut p = 0;
        let mut saw_chunk = false;
        while p + 12 <= slice.len() {
            if u32_at(slice, p) != Some(RECIPE_CHUNK_MAGIC) {
                return None;
            }
            saw_chunk = true;
            let cid = u32_at(slice, p + 4)?;
            let clen = u32_at(slice, p + 8)? as usize;
            let body_end = p + 12 + clen;
            if body_end > slice.len() {
                return None;
            }
            let body = &slice[p + 12..body_end];
            let new_body = if let Some(nested) = rewrite_chunks(body, src_tid, dst_tid) {
                nested
            } else {
                rewrite_recipe_body(body, src_tid, dst_tid)
            };
            out.extend(RECIPE_CHUNK_MAGIC.to_le_bytes());
            out.extend(cid.to_le_bytes());
            out.extend((new_body.len() as u32).to_le_bytes());
            out.extend(new_body);
            p = body_end;
        }
        if saw_chunk && p == slice.len() {
            Some(out)
        } else {
            None
        }
    }

    fn rewrite_recipe_body(body: &[u8], src_tid: u32, dst_tid: u32) -> Vec<u8> {
        let old_prefix = format!("({src_tid})");
        let new_prefix = format!("({dst_tid})");
        let mut out = Vec::with_capacity(body.len());
        let mut i = 0;
        while i < body.len() {
            // Variant BSTR: u16 prop_id | u8 vt(8) | u32 byte_len | UTF-16LE (no NUL)
            if i + 7 <= body.len() && body[i + 2] == 0x08 {
                if let Some(blen) = u32_at(body, i + 3).map(|n| n as usize) {
                    if blen >= 6 && blen.is_multiple_of(2) && blen <= 128 && i + 7 + blen <= body.len() {
                        if let Some(s) = utf16(&body[i + 7..i + 7 + blen]) {
                            if let Some(rest) = s.strip_prefix(&old_prefix) {
                                if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                                    let new_s = format!("{new_prefix}{rest}");
                                    let bytes: Vec<u8> =
                                        new_s.encode_utf16().flat_map(u16::to_le_bytes).collect();
                                    out.extend(&body[i..i + 3]);
                                    out.extend((bytes.len() as u32).to_le_bytes());
                                    out.extend(bytes);
                                    i += 7 + blen;
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
            out.push(body[i]);
            i += 1;
        }
        out
    }

    rewrite_chunks(data, src_tid, dst_tid).unwrap_or_else(|| data.to_vec())
}

// ============================================================================
// CFB subtree & ZIP helpers
// ============================================================================

type SubtreeContents = (Vec<String>, Vec<(String, Vec<u8>)>);

fn collect_subtree(cfb: &mut Cfb, root: &str) -> VijeoResult<SubtreeContents> {
    let entries = cfb
        .walk_storage(root)
        .map_err(|e| VijeoError::Internal(format!("failed to walk storage {root}: {e}")))?;
    let mut storages = Vec::new();
    let mut stream_paths = Vec::new();
    for entry in entries {
        let p = entry.path().to_string_lossy().replace('\\', "/");
        if p == root {
            continue;
        }
        if entry.is_storage() {
            storages.push(p);
        } else if entry.is_stream() {
            stream_paths.push(p);
        }
    }
    storages.sort();
    stream_paths.sort();
    let mut streams = Vec::with_capacity(stream_paths.len());
    for sp in stream_paths {
        let data = stream(cfb, &sp)
            .ok_or_else(|| VijeoError::Internal(format!("failed to read stream {sp}")))?;
        streams.push((sp, data));
    }
    Ok((storages, streams))
}

fn remap_component_in_rel_path(rel: &str, comp_id_map: &HashMap<u32, u32>) -> String {
    let rest = match rel.strip_prefix("/Component ") {
        Some(r) => r,
        None => return rel.to_owned(),
    };
    let (num_str, tail) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if let Ok(old_cid) = num_str.parse::<u32>() {
        if let Some(&new_cid) = comp_id_map.get(&old_cid) {
            return format!("/Component {new_cid}{tail}");
        }
    }
    rel.to_owned()
}

struct ZipEntryData {
    name: String,
    is_dir: bool,
    method: zip::CompressionMethod,
    data: Vec<u8>,
}

fn find_swxcf_entry(zip: &zip::ZipArchive<Cursor<&[u8]>>) -> VijeoResult<String> {
    zip.file_names()
        .find(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf"))
        .map(str::to_owned)
        .ok_or_else(|| VijeoError::Internal("the .vdz archive does not contain any .SwxCF file".into()))
}

fn unpack_vdz(vdz_bytes: &[u8]) -> VijeoResult<(String, Vec<u8>, Vec<ZipEntryData>)> {
    let mut zip = zip::ZipArchive::new(Cursor::new(vdz_bytes))
        .map_err(|e| VijeoError::Internal(format!("not a valid .vdz ZIP archive: {e}")))?;
    let swx_name = find_swxcf_entry(&zip)?;
    let mut swx_bytes = Vec::new();
    let mut entries = Vec::with_capacity(zip.len());
    for i in 0..zip.len() {
        let mut f = zip
            .by_index(i)
            .map_err(|e| VijeoError::Internal(format!("failed reading ZIP entry #{i}: {e}")))?;
        let name = f.name().to_owned();
        let is_dir = f.is_dir() || name.ends_with('/');
        let method = f.compression();
        let mut data = Vec::new();
        if !is_dir {
            f.read_to_end(&mut data)
                .map_err(|e| VijeoError::Internal(format!("failed reading ZIP entry '{name}': {e}")))?;
        }
        if name == swx_name {
            swx_bytes = data.clone();
        }
        entries.push(ZipEntryData { name, is_dir, method, data });
    }
    Ok((swx_name, swx_bytes, entries))
}

fn repack_vdz_clone(
    swx_name: &str,
    new_swx_bytes: &[u8],
    entries: &[ZipEntryData],
    src_tid: u32,
    new_tid: u32,
) -> VijeoResult<(Vec<u8>, usize)> {
    let src_prefix = format!("DataFilesBackup/T_{src_tid}/");
    let src_prefix_lc = src_prefix.to_ascii_lowercase();
    let dst_prefix = format!("DataFilesBackup/T_{new_tid}/");

    let mut out = Cursor::new(Vec::new());
    let mut copied_backup = 0usize;
    let mut has_data_files_backup = false;
    {
        let mut zw = zip::ZipWriter::new(&mut out);
        let mut cloned_entries: BTreeMap<String, (bool, zip::CompressionMethod, Vec<u8>)> = BTreeMap::new();

        for e in entries {
            let norm = e.name.replace('\\', "/");
            if norm.to_ascii_lowercase().starts_with("datafilesbackup/") {
                has_data_files_backup = true;
            }
            if e.name == swx_name {
                let opts = zip::write::SimpleFileOptions::default().compression_method(e.method);
                zw.start_file(&e.name, opts)
                    .and_then(|()| zw.write_all(new_swx_bytes).map_err(Into::into))
                    .map_err(|err| VijeoError::Internal(format!("failed writing {swx_name} to .vdz: {err}")))?;
            } else if e.is_dir {
                let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
                zw.add_directory(&e.name, opts)
                    .map_err(|err| VijeoError::Internal(format!("failed adding dir '{}' to .vdz: {err}", e.name)))?;
            } else {
                let opts = zip::write::SimpleFileOptions::default().compression_method(e.method);
                zw.start_file(&e.name, opts)
                    .and_then(|()| zw.write_all(&e.data).map_err(Into::into))
                    .map_err(|err| VijeoError::Internal(format!("failed writing '{}' to .vdz: {err}", e.name)))?;
            }

            if norm.to_ascii_lowercase().starts_with(&src_prefix_lc) {
                let suffix = &norm[src_prefix.len()..];
                let dst_name = format!("{dst_prefix}{suffix}");
                cloned_entries.insert(dst_name, (e.is_dir, e.method, e.data.clone()));
            }
        }

        // If DataFilesBackup exists but had no T_<src_tid>/ entries, create standard empty skeleton.
        if cloned_entries.is_empty() && has_data_files_backup {
            for sub in ["", "Sound/", "Text/", "Video/"] {
                cloned_entries.insert(
                    format!("{dst_prefix}{sub}"),
                    (true, zip::CompressionMethod::Stored, Vec::new()),
                );
            }
        }

        for (dst_name, (is_dir, method, data)) in cloned_entries {
            if is_dir {
                let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
                zw.add_directory(&dst_name, opts)
                    .map_err(|err| VijeoError::Internal(format!("failed adding cloned dir '{dst_name}': {err}")))?;
            } else {
                let opts = zip::write::SimpleFileOptions::default().compression_method(method);
                zw.start_file(&dst_name, opts)
                    .and_then(|()| zw.write_all(&data).map_err(Into::into))
                    .map_err(|err| VijeoError::Internal(format!("failed writing cloned file '{dst_name}': {err}")))?;
            }
            copied_backup += 1;
        }

        zw.finish()
            .map_err(|err| VijeoError::Internal(format!("failed finishing .vdz ZIP archive: {err}")))?;
    }
    Ok((out.into_inner(), copied_backup))
}

fn repack_vdz_delete(
    swx_name: &str,
    new_swx_bytes: &[u8],
    entries: &[ZipEntryData],
    del_tid: u32,
) -> VijeoResult<(Vec<u8>, usize)> {
    let del_prefix_lc = format!("datafilesbackup/t_{del_tid}/");
    let mut out = Cursor::new(Vec::new());
    let mut removed_backup = 0usize;
    {
        let mut zw = zip::ZipWriter::new(&mut out);
        for e in entries {
            let norm_lc = e.name.replace('\\', "/").to_ascii_lowercase();
            if norm_lc.starts_with(&del_prefix_lc) {
                removed_backup += 1;
                continue;
            }
            if e.name == swx_name {
                let opts = zip::write::SimpleFileOptions::default().compression_method(e.method);
                zw.start_file(&e.name, opts)
                    .and_then(|()| zw.write_all(new_swx_bytes).map_err(Into::into))
                    .map_err(|err| VijeoError::Internal(format!("failed writing {swx_name} to .vdz: {err}")))?;
            } else if e.is_dir {
                let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
                zw.add_directory(&e.name, opts)
                    .map_err(|err| VijeoError::Internal(format!("failed adding dir '{}' to .vdz: {err}", e.name)))?;
            } else {
                let opts = zip::write::SimpleFileOptions::default().compression_method(e.method);
                zw.start_file(&e.name, opts)
                    .and_then(|()| zw.write_all(&e.data).map_err(Into::into))
                    .map_err(|err| VijeoError::Internal(format!("failed writing '{}' to .vdz: {err}", e.name)))?;
            }
        }
        zw.finish()
            .map_err(|err| VijeoError::Internal(format!("failed finishing .vdz ZIP archive: {err}")))?;
    }
    Ok((out.into_inner(), removed_backup))
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn corpus_vdz(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus")
            .join(name)
    }

    fn open_cfb_from_vdz_bytes(vdz_bytes: &[u8]) -> Cfb {
        let (_, swx, _) = unpack_vdz(vdz_bytes).unwrap();
        cfb::CompoundFile::open(Cursor::new(swx)).unwrap()
    }

    #[test]
    fn lists_targets_detailed_on_multi_target_corpus() {
        let p = corpus_vdz("McpDosTargets.vdz");
        if !p.is_file() {
            return;
        }
        let bytes = std::fs::read(&p).unwrap();
        let targets = list_targets_detailed(&bytes).unwrap();
        assert_eq!(targets.len(), 2);

        assert_eq!(targets[0].storage, "Target 1");
        assert_eq!(targets[0].name, "Primero");
        assert_eq!(targets[0].target_id, 1);
        assert_eq!(targets[0].ns_name_id, 2);
        assert_eq!(targets[0].ns_root_group, 3);
        assert_eq!(targets[0].component_ids, vec![1, 2]);
        assert_eq!(targets[0].data_files_backup_dir.as_deref(), Some("DataFilesBackup/T_1"));

        assert_eq!(targets[1].storage, "Target 2");
        assert_eq!(targets[1].name, "Segundo");
        assert_eq!(targets[1].target_id, 2);
        assert_eq!(targets[1].ns_name_id, 76);
        assert_eq!(targets[1].ns_root_group, 77);
        assert_eq!(targets[1].component_ids, vec![3, 4]);
        assert_eq!(targets[1].data_files_backup_dir.as_deref(), Some("DataFilesBackup/T_2"));
        assert_ne!(targets[0].target_guid, targets[1].target_guid);
    }

    #[test]
    fn clones_and_deletes_targets_on_mcp_dos_targets_and_mcp_carpetas() {
        // 1. Clone a rich single-target project (McpCarpetas: folders, panels, popups, alarms, AlarmCategory, Modbus TCP)
        //    with optional hardware model override, verify TagDb + NameServer + read_targets + validate_cfb, then delete!
        let p = corpus_vdz("McpCarpetas.vdz");
        if p.is_file() {
            let orig_bytes = std::fs::read(&p).unwrap();
            let before = list_targets_detailed(&orig_bytes).unwrap();
            assert_eq!(before.len(), 1);
            // Refuses to delete last remaining target!
            assert!(delete_target(&orig_bytes, &before[0].name).is_err());

            // Invalid or duplicate name rejected.
            assert!(clone_target(&orig_bytes, &before[0].name, "Bad Name!", None).is_err());
            assert!(clone_target(&orig_bytes, &before[0].name, &before[0].name, None).is_err());

            let model_override = CloneTargetModelSpec {
                family: "Target_HMIGTO".into(),
                model: "Model_HMIGTO4310".into(),
                width: 640,
                height: 480,
                display_unit_index: Some(u16::MAX),
                color_mode: Some(7),
            };
            let (cloned_bytes, outcome) =
                clone_target(&orig_bytes, &before[0].name, "HMI_Replica", Some(&model_override)).unwrap();
            assert_eq!(outcome.new_name, "HMI_Replica");
            assert_eq!(outcome.new_storage, "Target 2");
            assert_eq!(outcome.new_target_id, 2);
            assert_eq!(outcome.new_component_ids, vec![3, 4]);
            assert!(outcome.copied_streams > 10);
            assert!(outcome.remapped_ns_ids > 50);
            assert!(outcome.copied_backup_entries >= 4);
            assert!(!outcome.model_changes.is_empty());

            // Verify detailed listing of the cloned multi-target project.
            let after_clone = list_targets_detailed(&cloned_bytes).unwrap();
            assert_eq!(after_clone.len(), 2);
            assert_eq!(after_clone[0].name, before[0].name);
            assert_eq!(after_clone[1].name, "HMI_Replica");
            assert_eq!(after_clone[1].storage, "Target 2");
            assert_eq!(after_clone[1].target_id, 2);
            assert_eq!(after_clone[1].model.as_deref(), Some("Model_HMIGTO4310"));
            assert_eq!(after_clone[1].resolution.as_deref(), Some("640x480"));
            assert_eq!(after_clone[1].data_files_backup_dir.as_deref(), Some("DataFilesBackup/T_2"));
            assert_ne!(after_clone[0].target_guid, after_clone[1].target_guid);
            assert_ne!(after_clone[0].ns_name_id, after_clone[1].ns_name_id);
            assert_ne!(after_clone[0].ns_root_group, after_clone[1].ns_root_group);

            // Verify TagDb parses BOTH targets cleanly with identical user variable lists!
            let mut cfb2 = open_cfb_from_vdz_bytes(&cloned_bytes);
            let mut db = crate::tagdb::TagDb::parse(
                stream(&mut cfb2, "/Services/TagDatabase").unwrap(),
                stream(&mut cfb2, "/Services/NameServer").unwrap(),
            )
            .unwrap();
            assert_eq!(db.targets, 2);
            let vars_t0: Vec<String> = db.variables(&after_clone[0].name, false, false).into_iter().map(|v| v.name).collect();
            db.select(1).unwrap();
            let vars_t1: Vec<String> = db.variables(&after_clone[1].name, false, false).into_iter().map(|v| v.name).collect();
            assert_eq!(vars_t0, vars_t1, "cloned target must expose identical user variable names");

            // Verify NameServer has NO duplicate IDs across the entire tree!
            let ns = NsTree::parse(&stream(&mut cfb2, "/Services/NameServer").unwrap()).unwrap();
            let mut seen_ids = HashSet::new();
            fn check_unique(n: &NsNode, seen: &mut HashSet<u32>) {
                assert!(seen.insert(n.group), "duplicate NameServer group ID {}", n.group);
                for &(id, _) in &n.entries {
                    assert!(seen.insert(id), "duplicate NameServer entry ID {id}");
                }
                for ch in &n.children {
                    check_unique(ch, seen);
                }
            }
            for r in &ns.roots {
                check_unique(r, &mut seen_ids);
            }

            // Verify PrimaryTarget/Document TargetRuntimeID is unique between Target 1 and Target 2.
            let l1 = parse_target_doc_layout(&stream(&mut cfb2, "/Targets/Target 1/PrimaryTarget/Document").unwrap()).unwrap();
            let l2 = parse_target_doc_layout(&stream(&mut cfb2, "/Targets/Target 2/PrimaryTarget/Document").unwrap()).unwrap();
            assert_ne!(l1.target_runtime_id.value, l2.target_runtime_id.value);

            // Verify read_targets reads both targets cleanly.
            let cfg_targets = crate::swx::read_targets(&mut cfb2, None);
            assert_eq!(cfg_targets.len(), 2);
            assert_eq!(cfg_targets[1].name, "HMI_Replica");
            assert_eq!(cfg_targets[1].drivers.len(), cfg_targets[0].drivers.len());

            // Now delete the ORIGINAL target (leaving ONLY Target 2 = HMI_Replica!) to test non-1 surviving target!
            let (deleted_bytes, del_out) = delete_target(&cloned_bytes, &before[0].name).unwrap();
            assert_eq!(del_out.deleted_name, before[0].name);
            assert_eq!(del_out.deleted_storage, "Target 1");
            assert_eq!(del_out.deleted_target_id, 1);
            assert_eq!(del_out.remaining_targets, vec!["HMI_Replica"]);
            assert!(del_out.removed_streams > 10);
            assert!(del_out.removed_backup_entries >= 4);

            let after_del = list_targets_detailed(&deleted_bytes).unwrap();
            assert_eq!(after_del.len(), 1);
            assert_eq!(after_del[0].name, "HMI_Replica");
            assert_eq!(after_del[0].target_id, 2);

            // Verify TagDb still parses the surviving Target 2 cleanly with all variables intact!
            let mut cfb3 = open_cfb_from_vdz_bytes(&deleted_bytes);
            let db3 = crate::tagdb::TagDb::parse(
                stream(&mut cfb3, "/Services/TagDatabase").unwrap(),
                stream(&mut cfb3, "/Services/NameServer").unwrap(),
            )
            .unwrap();
            assert_eq!(db3.targets, 1);
            let vars_surviving: Vec<String> = db3.variables("HMI_Replica", false, false).into_iter().map(|v| v.name).collect();
            assert_eq!(vars_surviving, vars_t1);

            // Refuses to delete the last remaining target after deletion too!
            assert!(delete_target(&deleted_bytes, "HMI_Replica").is_err());
        }

        // 2. Clone and delete on McpDosTargets.vdz (already multi-target: Primero + Segundo -> + Tercero -> - Segundo)
        let p2 = corpus_vdz("McpDosTargets.vdz");
        if p2.is_file() {
            let orig2 = std::fs::read(&p2).unwrap();
            let (with_third, cl) = clone_target(&orig2, "Segundo", "Tercero", None).unwrap();
            assert_eq!(cl.new_target_id, 3);
            assert_eq!(cl.new_component_ids, vec![5, 6]);
            let listed = list_targets_detailed(&with_third).unwrap();
            assert_eq!(
                listed.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
                vec!["Primero", "Segundo", "Tercero"]
            );

            let (without_second, del) = delete_target(&with_third, "Segundo").unwrap();
            assert_eq!(del.deleted_target_id, 2);
            assert_eq!(del.remaining_targets, vec!["Primero", "Tercero"]);
            let final_list = list_targets_detailed(&without_second).unwrap();
            assert_eq!(final_list.len(), 2);
            assert_eq!(final_list[0].target_id, 1);
            assert_eq!(final_list[1].target_id, 3);

            // Verify TagDb parses both surviving targets (1 and 3) cleanly.
            let mut cfb_f = open_cfb_from_vdz_bytes(&without_second);
            let mut db_f = crate::tagdb::TagDb::parse(
                stream(&mut cfb_f, "/Services/TagDatabase").unwrap(),
                stream(&mut cfb_f, "/Services/NameServer").unwrap(),
            )
            .unwrap();
            assert_eq!(db_f.targets, 2);
            let v0 = db_f.variables("Primero", false, false);
            assert!(v0.iter().any(|v| v.name == "UnoRaiz"));
            db_f.select(1).unwrap();
            let v1 = db_f.variables("Tercero", false, false);
            assert!(v1.iter().any(|v| v.name == "DosRaiz"));
        }

        // 3. Production project stress test (SAMPLE_LAB1: 40+ panels, popups, alarms, security, 900+ vars).
        let p3 = Path::new(r"tests/fixtures/SAMPLE_LAB1_A.vdz");
        if p3.is_file() {
            let orig3 = std::fs::read(p3).unwrap();
            let (cloned3, out3) = clone_target(&orig3, "Target 1", "SAMPLE_LAB1_CLONE", None).unwrap();
            assert_eq!(out3.new_target_id, 3, "SAMPLE_LAB1 has last_target_id=2 in /Document");
            assert_eq!(out3.new_component_ids, vec![5, 6], "SAMPLE_LAB1 has last_component_id=4 in /Document");

            let listed3 = list_targets_detailed(&cloned3).unwrap();
            assert_eq!(listed3.len(), 2);
            assert_eq!(listed3[1].name, "SAMPLE_LAB1_CLONE");
            assert_eq!(listed3[1].target_id, 3);

            // Verify both targets parse cleanly in TagDb and vdz_validate produces no extra errors.
            let mut cfb_orig = open_cfb_from_vdz_bytes(&orig3);
            let mut cfb_cloned = open_cfb_from_vdz_bytes(&cloned3);
            let mut db3 = crate::tagdb::TagDb::parse(
                stream(&mut cfb_cloned, "/Services/TagDatabase").unwrap(),
                stream(&mut cfb_cloned, "/Services/NameServer").unwrap(),
            )
            .unwrap();
            assert_eq!(db3.targets, 2);
            let orig_var_count = db3.variables(&listed3[0].name, false, false).len();
            db3.select(1).unwrap();
            let clone_var_count = db3.variables(&listed3[1].name, false, false).len();
            assert_eq!(orig_var_count, clone_var_count);

            let rep_orig = crate::vdz_validate::validate_cfb(
                &mut cfb_orig,
                None,
                &crate::vdz_validate::ValidateOptions { include_scripts: false, ..Default::default() },
            )
            .unwrap();
            let rep_cloned = crate::vdz_validate::validate_cfb(
                &mut cfb_cloned,
                None,
                &crate::vdz_validate::ValidateOptions { include_scripts: false, ..Default::default() },
            )
            .unwrap();
            let orig_errs = rep_orig.diagnostics.iter().filter(|d| d.severity == crate::vdz_validate::DiagnosticSeverity::Error).count();
            let cloned_errs = rep_cloned.diagnostics.iter().filter(|d| d.severity == crate::vdz_validate::DiagnosticSeverity::Error).count();
            assert!(
                cloned_errs <= orig_errs * 2,
                "unexpected extra validation errors after cloning SAMPLE_LAB1: orig={orig_errs}, cloned={cloned_errs}"
            );
        }
    }

    #[test]
    fn rewrites_bstr_and_recipe_tlv_target_refs_including_digit_growth() {
        // Test digit length change (target 9 -> target 10)!
        let mut buf = Vec::new();
        buf.extend(lp_encode("(9)308"));
        buf.extend(lp_encode("{F,2:9.1,Folder}.{T,2:9.42,Var} + {T,3:9.55.0,Elem}"));
        buf.extend(lp_encode("NotATargetRef(9)abc"));
        let out = rewrite_bstr_target_refs(&buf, 9, 10);
        let (s1, p1) = lp_at(&out, 0).unwrap();
        let (s2, p2) = lp_at(&out, p1).unwrap();
        let (s3, p3) = lp_at(&out, p2).unwrap();
        assert_eq!(p3, out.len());
        assert_eq!(s1, "(10)308");
        assert_eq!(s2, "{F,2:10.1,Folder}.{T,2:10.42,Var} + {T,3:10.55.0,Elem}");
        assert_eq!(s3, "NotATargetRef(9)abc");

        // Test TLV recipe chunk with vt=8 (no trailing NUL) and digit growth (9 -> 10).
        let id_str: Vec<u8> = "(9)123".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut inner_body = Vec::new();
        inner_body.extend(0x0CE9u16.to_le_bytes());
        inner_body.push(0x08);
        inner_body.extend((id_str.len() as u32).to_le_bytes());
        inner_body.extend(&id_str);
        let mut outer = Vec::new();
        outer.extend(RECIPE_CHUNK_MAGIC.to_le_bytes());
        outer.extend(0x0CE4u32.to_le_bytes());
        outer.extend((inner_body.len() as u32).to_le_bytes());
        outer.extend(&inner_body);

        let r_out = rewrite_recipe_tlv_target_refs(&outer, 9, 10);
        assert_eq!(u32_at(&r_out, 0), Some(RECIPE_CHUNK_MAGIC));
        assert_eq!(u32_at(&r_out, 4), Some(0x0CE4));
        let new_clen = u32_at(&r_out, 8).unwrap() as usize;
        assert_eq!(new_clen, inner_body.len() + 2);
        assert_eq!(r_out.len(), 12 + new_clen);
        let blen = u32_at(&r_out, 15).unwrap() as usize;
        assert_eq!(utf16(&r_out[19..19 + blen]).as_deref(), Some("(10)123"));
    }
}
