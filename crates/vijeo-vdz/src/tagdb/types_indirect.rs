//! Structured data types (`4003`), structure instances (`4005`), and indirect variables (`0x5F`/`0x60`).

pub(super) mod table;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::edit::{retype_scalar_props, Settings, CREATABLE_TYPES};
use super::props::{encode_props, get, initial, parse_props, set, set_text, Prop};
use super::{
    class_header, find_all, prop, put_u32, splice, u32_at, utf16, utf16_bytes, DataType,
    TagDb, Var, CLS_TYPE, CLS_VAR, MARK,
};

/// Block `4008` (`0x0FA8`): `TagDatabase` ↔ `NameServer` mapping table for named UDTs,
/// target root containers, and per-structure member name containers.
const CLS_NS_MAP: u32 = 4008;

/// Member specification when creating a structured data type (`4003`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberSpec {
    pub name: String,
    pub data_type: String,
    /// Byte length of a `STRING` member (default 20).
    #[serde(default)]
    pub string_bytes: Option<u32>,
}

/// Rename specification for an existing member inside [`DataTypeChanges`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberRename {
    pub old_name: String,
    pub new_name: String,
}

/// Retype specification for an existing member inside [`DataTypeChanges`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberRetype {
    pub name: String,
    pub data_type: String,
    /// Byte length when `data_type` is `STRING` (default 20).
    #[serde(default)]
    pub string_bytes: Option<u32>,
}

/// Changes to apply to an existing named structured data type (UDT, `4003` kind 5).
///
/// Operations are validated and applied in the following order:
/// 1. `remove_members`
/// 2. `rename_members`
/// 3. `retype_members` (matches post-rename member names)
/// 4. `add_members`
/// 5. `new_name` (rename the UDT itself)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataTypeChanges {
    /// Optional new name for the UDT itself.
    #[serde(default)]
    pub new_name: Option<String>,
    /// New members to append to the UDT.
    #[serde(default)]
    pub add_members: Vec<MemberSpec>,
    /// Existing member names (case-insensitive) to remove from the UDT.
    #[serde(default)]
    pub remove_members: Vec<String>,
    /// Existing members to rename.
    #[serde(default)]
    pub rename_members: Vec<MemberRename>,
    /// Existing members to retype (or resize `string_bytes` for `STRING`).
    #[serde(default)]
    pub retype_members: Vec<MemberRetype>,
}

/// Summary returned by [`TagDb::edit_data_type`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataTypeEditReport {
    pub key: u32,
    pub old_name: String,
    pub new_name: String,
    pub members_added: Vec<String>,
    pub members_removed: Vec<String>,
    pub members_renamed: Vec<(String, String)>,
    pub members_retyped: Vec<(String, String, String)>,
    /// Existing structure variable instances across all targets whose child elements were synchronized.
    pub instances_updated: Vec<String>,
}

/// References to a structured data type across all targets and other UDTs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataTypeReferences {
    pub key: u32,
    pub name: String,
    /// Variables using this UDT across all targets: `(target_index, variable_name)`.
    pub variables: Vec<(usize, String)>,
    /// Other UDTs containing a member of this UDT type: `(udt_name, member_name)`.
    pub udts: Vec<(String, String)>,
}

/// Summary returned by [`TagDb::delete_data_type`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataTypeDeleteReport {
    pub key: u32,
    pub name: String,
    /// Variables deleted when `force == true` (`(target_index, variable_name)`).
    pub deleted_variables: Vec<(usize, String)>,
}

/// Parsed `4003` named/anonymous `StructureType` record with exact byte bounds in `TagDb::b`.
#[derive(Debug, Clone)]
struct UdtRecord {
    start: usize,
    end: usize,
    is_anonymous: bool,
    name: String,
    key: u32,
    next_member_index: u32,
    members: Vec<UdtMember>,
    metadata: Vec<u8>,
    order: Vec<u32>,
}

#[derive(Debug, Clone)]
struct UdtMember {
    idx: u32,
    name: String,
    code: u32,
    description: String,
    props: Vec<Prop>,
}

/// Per-structure member name mapping in block `4008`.
#[derive(Debug, Clone)]
struct MemberNsTable {
    type_key: u32,
    ns_group: u32,
    entries: Vec<(u32, u32)>,
}

/// Parsed block `4008` (`TagDatabase` ↔ `NameServer` mapping table).
#[derive(Debug, Clone)]
struct Block4008 {
    start: usize,
    end: usize,
    udt_ns_group: u32,
    named_udts: Vec<(u32, u32)>,
    targets: Vec<(u32, u32)>,
    member_tables: Vec<MemberNsTable>,
}

impl Block4008 {
    fn parse(b: &[u8]) -> Option<Self> {
        let starts = find_all(b, &class_header(CLS_NS_MAP));
        for &start in starts.iter().rev() {
            let mut q = start + 8;
            let udt_ns_group = u32_at(b, q)?;
            let n_udts = u32_at(b, q + 4)? as usize;
            if n_udts > 4096 {
                continue;
            }
            q += 8;
            let mut named_udts = Vec::with_capacity(n_udts);
            let mut ok = true;
            for _ in 0..n_udts {
                let (Some(k), Some(nid)) = (u32_at(b, q), u32_at(b, q + 4)) else {
                    ok = false;
                    break;
                };
                named_udts.push((k, nid));
                q += 8;
            }
            if !ok {
                continue;
            }
            let Some(n_targets) = u32_at(b, q).map(|v| v as usize) else { continue };
            if n_targets > 256 {
                continue;
            }
            q += 4;
            let mut targets = Vec::with_capacity(n_targets);
            for _ in 0..n_targets {
                let (Some(tid), Some(grp)) = (u32_at(b, q), u32_at(b, q + 4)) else {
                    ok = false;
                    break;
                };
                targets.push((tid, grp));
                q += 8;
            }
            if !ok {
                continue;
            }
            let Some(n_mt) = u32_at(b, q).map(|v| v as usize) else { continue };
            if n_mt > 4096 {
                continue;
            }
            q += 4;
            let mut member_tables = Vec::with_capacity(n_mt);
            for _ in 0..n_mt {
                let (Some(tkey), Some(mgrp), Some(nm)) = (u32_at(b, q), u32_at(b, q + 4), u32_at(b, q + 8)) else {
                    ok = false;
                    break;
                };
                if nm > 2048 {
                    ok = false;
                    break;
                }
                q += 12;
                let mut entries = Vec::with_capacity(nm as usize);
                for _ in 0..nm {
                    let (Some(midx), Some(nid)) = (u32_at(b, q), u32_at(b, q + 4)) else {
                        ok = false;
                        break;
                    };
                    entries.push((midx, nid));
                    q += 8;
                }
                if !ok {
                    break;
                }
                member_tables.push(MemberNsTable { type_key: tkey, ns_group: mgrp, entries });
            }
            if ok && b.get(q..q + 4) == Some(&MARK[..]) {
                return Some(Block4008 {
                    start,
                    end: q + 4,
                    udt_ns_group,
                    named_udts,
                    targets,
                    member_tables,
                });
            }
        }
        None
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(class_header(CLS_NS_MAP));
        out.extend(self.udt_ns_group.to_le_bytes());
        out.extend((self.named_udts.len() as u32).to_le_bytes());
        for &(k, nid) in &self.named_udts {
            out.extend(k.to_le_bytes());
            out.extend(nid.to_le_bytes());
        }
        out.extend((self.targets.len() as u32).to_le_bytes());
        for &(tid, grp) in &self.targets {
            out.extend(tid.to_le_bytes());
            out.extend(grp.to_le_bytes());
        }
        out.extend((self.member_tables.len() as u32).to_le_bytes());
        for mt in &self.member_tables {
            out.extend(mt.type_key.to_le_bytes());
            out.extend(mt.ns_group.to_le_bytes());
            out.extend((mt.entries.len() as u32).to_le_bytes());
            for &(midx, nid) in &mt.entries {
                out.extend(midx.to_le_bytes());
                out.extend(nid.to_le_bytes());
            }
        }
        out.extend(MARK);
        out
    }
}

fn parse_member_type_code(data_type: &str, mname: &str, string_bytes: Option<u32>) -> Result<(u32, Vec<Prop>), String> {
    // In 4003 records, BOOL is 1 (in 4005 variables, BOOL omits prop::TYPE).
    let code = match data_type.trim().to_ascii_uppercase().as_str() {
        "BOOL" => 1u32,
        "REAL" => 2,
        "STRING" => 3,
        "INTEGER" => 7,
        "INT" => 8,
        "UINT" => 9,
        "DINT" => 10,
        "UDINT" => 11,
        other => {
            return Err(format!(
                "unsupported UDT member type '{other}' (BOOL/INT/UINT/DINT/UDINT/Integer/REAL/STRING)"
            ))
        }
    };
    let mut mprops = Vec::new();
    if code == 3 {
        let bytes = string_bytes.unwrap_or(20);
        if !(1..=1024).contains(&bytes) {
            return Err(format!("string_bytes for '{mname}' out of range (1..=1024)"));
        }
        mprops.push(Prop::u32_value(prop::BYTES, 3, bytes));
    } else if string_bytes.is_some() {
        return Err(format!("string_bytes on '{mname}' is only valid for STRING"));
    }
    Ok((code, mprops))
}

fn validate_udt_identifier(label: &str, name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() >= 64 || name.contains('.') {
        return Err(format!("invalid {label}: '{name}'"));
    }
    vijeo_core::validate::vijeo_var_name(name).map_err(|e| format!("invalid {label} '{name}': {e}"))
}

fn encode_udt_record(name: &str, key: u32, next_member_index: u32, members: &[UdtMember], previous: Option<&UdtRecord>) -> Vec<u8> {
    let mut encoded_members = Vec::new();
    for m in members {
        encoded_members.extend(m.idx.to_le_bytes());
        encoded_members.extend((m.name.encode_utf16().count() as u32).to_le_bytes());
        encoded_members.extend(utf16_bytes(&m.name));
        encoded_members.extend(m.code.to_le_bytes());
        encoded_members.extend((m.description.encode_utf16().count() as u32).to_le_bytes());
        encoded_members.extend(utf16_bytes(&m.description));
        encoded_members.extend(encode_props(&m.props));
    }
    let count = members.len() as u32;
    let mut rec = Vec::new();
    rec.extend(class_header(CLS_TYPE));
    rec.extend(5u32.to_le_bytes()); // kind = 5 (StructureType)
    rec.extend((name.encode_utf16().count() as u32).to_le_bytes());
    rec.extend(utf16_bytes(name));
    // Preserve the type description and native properties even on a rename.
    rec.extend_from_slice(previous.map_or(&[0u8; 9][..], |r| &r.metadata));
    rec.extend(key.to_le_bytes());
    rec.extend(next_member_index.to_le_bytes());
    rec.extend(count.to_le_bytes());
    rec.extend(encoded_members);
    rec.extend(count.to_le_bytes());
    // Physical records and the editor's display order are independent.
    let mut remaining: BTreeSet<_> = members.iter().map(|m| m.idx).collect();
    if let Some(old) = previous {
        for idx in &old.order {
            if remaining.remove(idx) {
                rec.extend(idx.to_le_bytes());
            }
        }
    }
    for idx in remaining {
        rec.extend(idx.to_le_bytes());
    }
    rec.extend(MARK);
    rec
}

/// Adapts an existing structure element's properties when its UDT member type changes from `old_ty` to `new_ty`.
fn adapt_member_instance_props(
    existing: &[Prop],
    old_ty: &str,
    new_ty: &str,
    default_member_props: &[Prop],
    external: bool,
) -> Result<Vec<Prop>, String> {
    let mut props = existing.to_vec();
    let new_code = CREATABLE_TYPES
        .iter()
        .find(|(t, _)| t.eq_ignore_ascii_case(new_ty))
        .map(|(_, c)| *c)
        .unwrap_or(0);
    let string_bytes = if new_ty == "STRING" {
        get(default_member_props, prop::BYTES).and_then(Prop::int)
    } else {
        None
    };
    retype_scalar_props(&mut props, old_ty, new_ty, new_code, string_bytes, external, false)?;
    Ok(props)
}

impl TagDb {
    /// Replaces block `4008` in `self.b` and updates in-memory offsets.
    fn write_block_4008(&mut self, blk: &Block4008) {
        let enc = blk.encode();
        let delta = enc.len() as isize - (blk.end - blk.start) as isize;
        splice(&mut self.b, blk.start, blk.end, &enc);
        self.shift_b(blk.end, delta);
    }

    /// Registers a named UDT (`key`, `name`, `members`) in `NameServer` and block `4008` if block `4008` exists.
    fn register_udt_in_ns(&mut self, key: u32, name: &str, members: &[(u32, String)]) -> Result<(), String> {
        let mut blk = Block4008::parse(&self.b).ok_or("missing or unreadable TagDatabase name map (4008)")?;
        let udt_node = self.names.node_of_group(blk.udt_ns_group).ok_or("missing NameServer type container")?;
        if blk.named_udts.iter().any(|&(k, _)| k == key) || blk.member_tables.iter().any(|mt| mt.type_key == key) {
            return Err(format!("type key {key} is already present in the 4008 name map"));
        }
        let udt_name_id = self.new_name_id()?;
        self.ns_add_entry(udt_node, udt_name_id, name)?;
        blk.named_udts.push((key, udt_name_id));

        let member_ns_group = self.new_name_id()?;
        self.ns_add_container(member_ns_group)?;
        let m_node = self
            .names
            .node_of_group(member_ns_group)
            .ok_or("newly created UDT member container missing from NameServer")?;
        let mut m_entries = Vec::with_capacity(members.len());
        for (midx, mname) in members {
            let nid = self.new_name_id()?;
            self.ns_add_entry(m_node, nid, mname)?;
            m_entries.push((*midx, nid));
        }
        blk.member_tables.push(MemberNsTable {
            type_key: key,
            ns_group: member_ns_group,
            entries: m_entries,
        });
        self.write_block_4008(&blk);
        Ok(())
    }

    /// Creates a structured data type (`4003`, class 5, verified against `TEWdgtVal`/`TEWdgtConf` in 6.3),
    /// also registering its name and member container in `NameServer` and block `4008`.
    /// Returns the assigned type key (`key`).
    pub fn add_data_type(&mut self, name: &str, members: &[MemberSpec]) -> Result<u32, String> {
        if self.batch_depth == 0 {
            return self.batch(|db| db.add_data_type(name, members));
        }
        let name = name.trim();
        validate_udt_identifier("data type name", name)?;
        if members.is_empty() || members.len() >= 1024 {
            return Err("a structured data type requires between 1 and 1023 members".into());
        }
        if self.types.iter().any(|t| t.name.eq_ignore_ascii_case(name)) {
            return Err(format!("data type '{name}' already exists"));
        }
        if self.types_count_at == 0 || self.types_end == 0 || self.next_type_key_at == 0 {
            return Err("type table (4002/4003) not found in TagDatabase".into());
        }
        let mut seen = BTreeSet::new();
        let mut udt_members = Vec::with_capacity(members.len());
        let mut parsed_members = Vec::with_capacity(members.len());
        let mut parsed_member_props = BTreeMap::new();
        for (idx0, m) in members.iter().enumerate() {
            let mname = m.name.trim();
            validate_udt_identifier("member name", mname)?;
            if !seen.insert(mname.to_ascii_lowercase()) {
                return Err(format!("duplicate member '{mname}' in type '{name}'"));
            }
            let (code, mprops) = parse_member_type_code(&m.data_type, mname, m.string_bytes)?;
            let idx = (idx0 as u32) + 1;
            parsed_members.push((idx, mname.to_owned(), code));
            if !mprops.is_empty() {
                parsed_member_props.insert(idx, mprops.clone());
            }
            udt_members.push(UdtMember { idx, name: mname.to_owned(), code, description: String::new(), props: mprops });
        }
        let key = u32_at(&self.b, self.next_type_key_at).ok_or("next type key is unreadable")?;
        let count = udt_members.len() as u32;
        let next_key = key.checked_add(1).ok_or("type key space exhausted")?;
        let tc = u32_at(&self.b, self.types_count_at).and_then(|v| v.checked_add(1)).ok_or("invalid 4002 type count")?;
        let rec = encode_udt_record(name, key, count + 1, &udt_members, None);

        let at = self.types_end;
        let rec_len = rec.len();
        splice(&mut self.b, at, at, &rec);
        put_u32(&mut self.b, self.types_count_at, tc);
        put_u32(&mut self.b, self.next_type_key_at + rec_len, next_key);
        self.shift_b(at, rec_len as isize);
        self.types.push(DataType {
            key,
            name: name.to_owned(),
            array: None,
            members: parsed_members,
            member_props: parsed_member_props,
            window: Vec::new(),
        });
        let ns_members: Vec<(u32, String)> = udt_members.iter().map(|m| (m.idx, m.name.clone())).collect();
        self.register_udt_in_ns(key, name, &ns_members)?;
        self.reindex()?;
        Ok(key)
    }

    /// Finds all references to a named structured data type across every target and other UDTs.
    pub fn data_type_references(&mut self, name: &str) -> Result<DataTypeReferences, String> {
        let name = name.trim();
        let table = table::read(&self.b)?;
        let rec = table.records.iter().find(|r| !r.is_anonymous && r.name.eq_ignore_ascii_case(name)).cloned()
            .ok_or_else(|| format!("named structured data type '{name}' not found"))?;
        let udts: Vec<(String, String)> = self
            .types
            .iter()
            .filter(|t| t.key != rec.key)
            .flat_map(|t| {
                t.members
                    .iter()
                    .filter(|m| m.2 == rec.key)
                    .map(|m| (t.name.clone(), m.1.clone()))
                    .collect::<Vec<_>>()
            })
            .collect();
        let orig_active = self.active;
        let mut variables = Vec::new();
        for k in 0..self.targets {
            if k != self.active {
                self.select(k).map_err(|e| e.to_string())?;
            }
            for v in &self.vars {
                if get(&v.props, prop::TYPE).and_then(Prop::int) == Some(rec.key) {
                    variables.push((k, v.name.clone()));
                }
            }
        }
        if self.active != orig_active {
            self.select(orig_active).map_err(|e| e.to_string())?;
        }
        Ok(DataTypeReferences { key: rec.key, name: rec.name, variables, udts })
    }

    /// Edits an existing named structured data type (`4003`, kind 5): renames the UDT and/or adds, removes,
    /// renames, or retypes members, keeping `4003`, block `4008`, `NameServer`, and all existing structure
    /// variable instances across every target synchronized atomically.
    pub fn edit_data_type(&mut self, name: &str, changes: &DataTypeChanges) -> Result<DataTypeEditReport, String> {
        let name = name.trim();
        let table = table::read(&self.b)?;
        let rec = table.records.iter().find(|r| !r.is_anonymous && r.name.eq_ignore_ascii_case(name)).cloned()
            .ok_or_else(|| {
                if table.records.iter().any(|r| r.is_anonymous && r.name.eq_ignore_ascii_case(name)) {
                    format!("'{name}' is a system anonymous structure and cannot be edited")
                } else {
                    format!("named structured data type '{name}' not found")
                }
            })?;

        if table.arrays.iter().any(|&(_, ty)| ty == rec.key)
            || table.records.iter().any(|r| r.members.iter().any(|m| m.code == rec.key))
        {
            return Err(format!("cannot edit '{name}' inside another structure or array without updating its nested instances"));
        }
        let old_name = rec.name.clone();
        let final_name = match changes.new_name.as_deref().map(str::trim) {
            Some(nn) if !nn.is_empty() => {
                validate_udt_identifier("data type name", nn)?;
                if !nn.eq_ignore_ascii_case(&old_name)
                    && self.types.iter().any(|t| t.key != rec.key && t.name.eq_ignore_ascii_case(nn))
                {
                    return Err(format!("data type '{nn}' already exists"));
                }
                nn.to_owned()
            }
            Some(_) => return Err("new_name cannot be empty".into()),
            None => old_name.clone(),
        };

        let mut members = rec.members.clone();
        let mut next_idx = rec.next_member_index;

        let mut removed_indices: Vec<u32> = Vec::new();
        let mut removed_names: Vec<String> = Vec::new();
        let mut renamed_pairs: Vec<(u32, String, String)> = Vec::new();
        let mut retyped_map: BTreeMap<u32, (u32, u32, String)> = BTreeMap::new(); // midx -> (old_code, new_code, mname)
        let mut added_entries: Vec<(u32, String, u32)> = Vec::new();

        // 1. Remove members
        for rm in &changes.remove_members {
            let rm = rm.trim();
            let pos = members
                .iter()
                .position(|m| m.name.eq_ignore_ascii_case(rm))
                .ok_or_else(|| format!("type '{old_name}' has no member '{rm}'"))?;
            let m = members.remove(pos);
            removed_indices.push(m.idx);
            removed_names.push(m.name);
        }

        // 2. Rename members
        for rn in &changes.rename_members {
            let old_m = rn.old_name.trim();
            let new_m = rn.new_name.trim();
            validate_udt_identifier("member name", new_m)?;
            let pos = members
                .iter()
                .position(|m| m.name.eq_ignore_ascii_case(old_m))
                .ok_or_else(|| format!("type '{old_name}' has no member '{old_m}'"))?;
            let idx = members[pos].idx;
            if members
                .iter()
                .enumerate()
                .any(|(i, m)| i != pos && m.name.eq_ignore_ascii_case(new_m))
            {
                return Err(format!("member '{new_m}' already exists in type '{final_name}'"));
            }
            let prev = members[pos].name.clone();
            if prev != new_m {
                members[pos].name = new_m.to_owned();
                renamed_pairs.push((idx, prev, new_m.to_owned()));
            }
        }

        // 3. Retype members
        for rt in &changes.retype_members {
            let mname = rt.name.trim();
            let pos = members
                .iter()
                .position(|m| m.name.eq_ignore_ascii_case(mname))
                .ok_or_else(|| format!("type '{old_name}' has no member '{mname}'"))?;
            let (new_code, new_props) = parse_member_type_code(&rt.data_type, &members[pos].name, rt.string_bytes)?;
            let old_code = members[pos].code;
            let idx = members[pos].idx;
            let canonical_name = members[pos].name.clone();
            members[pos].code = new_code;
            members[pos].props = new_props;
            retyped_map.insert(idx, (old_code, new_code, canonical_name));
        }

        // 4. Add members
        for add in &changes.add_members {
            let mname = add.name.trim();
            validate_udt_identifier("member name", mname)?;
            if members.iter().any(|m| m.name.eq_ignore_ascii_case(mname)) {
                return Err(format!("duplicate member '{mname}' in type '{final_name}'"));
            }
            let (code, mprops) = parse_member_type_code(&add.data_type, mname, add.string_bytes)?;
            let idx = next_idx;
            next_idx = next_idx.checked_add(1).ok_or("structure member index space exhausted")?;
            added_entries.push((idx, mname.to_owned(), code));
            members.push(UdtMember { idx, name: mname.to_owned(), code, description: String::new(), props: mprops });
        }

        if members.is_empty() || members.len() >= 1024 {
            return Err("a structured data type must keep between 1 and 1023 members".into());
        }

        // Check if any member is now UDINT while an Internal instance of this UDT exists (Error 1110 in Vijeo 6.3).
        let has_udint = members.iter().any(|m| m.code == 11);
        let snap_b = self.b.clone();
        let snap_ns = self.ns.clone();
        let snap_active = self.active;

        let apply_result = (|| -> Result<Vec<String>, String> {
            if has_udint {
                let mut internal_instances = Vec::new();
                for k in 0..self.targets {
                    if k != self.active {
                        self.select(k).map_err(|e| e.to_string())?;
                    }
                    for v in &self.vars {
                        if get(&v.props, prop::TYPE).and_then(Prop::int) == Some(rec.key)
                            && get(&v.props, prop::SCAN_GROUP).is_none()
                        {
                            internal_instances.push(v.name.clone());
                        }
                    }
                }
                if self.active != snap_active {
                    self.select(snap_active).map_err(|e| e.to_string())?;
                }
                if !internal_instances.is_empty() {
                    return Err(format!(
                        "UDINT member is not allowed while Internal instances of '{old_name}' exist (Vijeo 6.3 Error 1110): {}",
                        internal_instances.join(", ")
                    ));
                }
            }

            // 1. Replace the 4003 record in place.
            let new_rec = encode_udt_record(&final_name, rec.key, next_idx, &members, Some(&rec));
            let delta = new_rec.len() as isize - (rec.end - rec.start) as isize;
            splice(&mut self.b, rec.start, rec.end, &new_rec);
            self.shift_b(rec.end, delta);

            // 2. Synchronize NameServer + block 4008.
            {
                let mut blk = Block4008::parse(&self.b).ok_or("missing or unreadable TagDatabase name map (4008)")?;
                let has_udt_entry = blk.named_udts.iter().any(|&(k, _)| k == rec.key);
                let has_mt_entry = blk.member_tables.iter().any(|mt| mt.type_key == rec.key);
                if has_udt_entry && has_mt_entry {
                    if final_name != old_name {
                        if let Some(&(_, udt_nid)) = blk.named_udts.iter().find(|&&(k, _)| k == rec.key) {
                            self.ns_set_entry(udt_nid, &final_name)?;
                        }
                    }
                    if let Some(mt) = blk.member_tables.iter_mut().find(|mt| mt.type_key == rec.key) {
                        let mgrp = mt.ns_group;
                        let entries = &mut mt.entries;
                        // Remove deleted member NS entries.
                        for &rm_idx in &removed_indices {
                            if let Some(p) = entries.iter().position(|&(i, _)| i == rm_idx) {
                                let (_, nid) = entries.remove(p);
                                if self.names.node_with_entry(nid).is_some() {
                                    self.ns_remove_entry(nid)?;
                                }
                            }
                        }
                        // Rename member NS entries.
                        for (idx, _, new_m) in &renamed_pairs {
                            if let Some(&(_, nid)) = entries.iter().find(|&&(i, _)| i == *idx) {
                                if self.names.node_with_entry(nid).is_some() {
                                    self.ns_set_entry(nid, new_m)?;
                                }
                            }
                        }
                        // Add new member NS entries.
                        if let Some(m_node) = self.names.node_of_group(mgrp) {
                            for (idx, mname, _) in &added_entries {
                                let nid = self.new_name_id()?;
                                self.ns_add_entry(m_node, nid, mname)?;
                                entries.push((*idx, nid));
                            }
                        }
                    }
                    self.write_block_4008(&blk);
                } else {
                    // Older UDT missing 4008/NS registration: register it cleanly now.
                    let ns_members: Vec<(u32, String)> = members.iter().map(|m| (m.idx, m.name.clone())).collect();
                    self.register_udt_in_ns(rec.key, &final_name, &ns_members)?;
                }
            }

            // Instances still match the old definition until step 3 completes.
            self.index_with_pending_type(Some(rec.key)).map_err(|e| e.to_string())?;

            // 3. Synchronize existing 4005 structure instances across ALL targets if members changed.
            let mut instances_updated = Vec::new();
            let struct_changed = !removed_indices.is_empty() || !added_entries.is_empty() || !retyped_map.is_empty();
            if struct_changed {
                for k in 0..self.targets {
                    self.active = k;
                    self.messages.clear();
                    self.index_with_pending_type(Some(rec.key)).map_err(|e| e.to_string())?;
                    let mut target_instances: Vec<Var> = self
                        .vars
                        .iter()
                        .filter(|v| get(&v.props, prop::TYPE).and_then(Prop::int) == Some(rec.key))
                        .cloned()
                        .collect();
                    // Process back-to-front by byte offset so earlier offsets stay valid.
                    target_instances.sort_by_key(|v| std::cmp::Reverse(v.at));
                    let had_any = !target_instances.is_empty();
                    for inst in target_instances {
                        // Rebuilding a partially decoded instance would silently
                        // replace addresses, initial values or nested children.
                        let elems = self.read_elements(&inst)
                            .ok_or_else(|| format!("invalid 4005 instance '{}'", inst.name))?;
                        if elems.is_empty() || elems.len() != rec.members.len()
                            || elems.iter().map(|e| e.index).collect::<BTreeSet<_>>()
                                != rec.members.iter().map(|m| m.idx).collect()
                        {
                            return Err(format!("incomplete 4005 structure instance '{}', cannot safely rebuild it", inst.name));
                        }
                        let external = get(&inst.props, prop::SCAN_GROUP).is_some();
                        let existing: BTreeMap<_, _> = elems.iter().map(|e| (e.index, e)).collect();
                        let mut children_bytes = Vec::new();
                        for m in &members {
                            let new_ty = self.data_type_name(Some(m.code));
                            let mprops = if let Some(e) = existing.get(&m.idx) {
                                if let Some(&(old_code, _, _)) = retyped_map.get(&m.idx) {
                                    if e.props_end + 12 != e.end || self.b[e.props_end..e.props_end + 8] != [0; 8] {
                                        return Err(format!("cannot retype '{}.{}' with secondary properties or nested children", inst.name, m.name));
                                    }
                                    let old_ty = self.data_type_name(Some(old_code));
                                    adapt_member_instance_props(&e.props, &old_ty, &new_ty, &m.props, external)?
                                } else {
                                    // Keep untouched member properties, including the secondary set, verbatim.
                                    children_bytes.extend_from_slice(&self.b[e.at..e.end]);
                                    continue;
                                }
                            } else {
                                let mut mp = m.props.clone();
                                if !external && !matches!(new_ty.as_str(), "BOOL" | "STRING") && get(&mp, prop::INITIAL).is_none() {
                                    mp.push(initial(&new_ty, "0")?);
                                }
                                mp
                            };
                            children_bytes.extend(m.idx.to_le_bytes());
                            children_bytes.extend(class_header(CLS_VAR));
                            children_bytes.extend(encode_props(&mprops));
                            children_bytes.extend([0u8; 8]); // empty secondary property set, no children
                            children_bytes.extend(MARK);
                        }
                        // Preserve the parent secondary property set before the child count.
                        let mut new_tail = self.b[inst.props_end..elems[0].at - 4].to_vec();
                        new_tail.extend((members.len() as u32).to_le_bytes());
                        new_tail.extend(children_bytes);
                        new_tail.extend(MARK);
                        let delta = new_tail.len() as isize - (inst.end - inst.props_end) as isize;
                        splice(&mut self.b, inst.props_end, inst.end, &new_tail);
                        self.shift_b(inst.end, delta);
                        instances_updated.push(inst.name);
                    }
                    if had_any {
                        self.index().map_err(|e| e.to_string())?;
                    }
                }
                instances_updated.reverse();
            }

            if self.active != snap_active {
                self.select(snap_active).map_err(|e| e.to_string())?;
            }
            self.reindex()?;
            Ok(instances_updated)
        })();

        match apply_result {
            Ok(instances_updated) => {
                let members_retyped = retyped_map
                    .into_values()
                    .map(|(oc, nc, mn)| (mn, self.data_type_name(Some(oc)), self.data_type_name(Some(nc))))
                    .collect();
                Ok(DataTypeEditReport {
                    key: rec.key,
                    old_name,
                    new_name: final_name,
                    members_added: added_entries.into_iter().map(|(_, n, _)| n).collect(),
                    members_removed: removed_names,
                    members_renamed: renamed_pairs.into_iter().map(|(_, o, n)| (o, n)).collect(),
                    members_retyped,
                    instances_updated,
                })
            }
            Err(e) => {
                self.b = snap_b;
                self.ns = snap_ns;
                self.active = snap_active;
                let _ = self.index();
                Err(e)
            }
        }
    }

    /// Deletes a named structured data type (`4003`, kind 5) from `TagDatabase`, block `4008`, and `NameServer`.
    ///
    /// Inspects ALL targets and all other UDTs before deleting:
    /// - If another UDT references this type as a member, always returns an error listing the referencing UDTs.
    /// - If variables of this type exist and `force == false`, returns an error listing every referencing variable.
    /// - If variables of this type exist and `force == true`, deletes those variables across all targets first,
    ///   then deletes the UDT cleanly.
    pub fn delete_data_type(&mut self, name: &str, force: bool) -> Result<DataTypeDeleteReport, String> {
        let name = name.trim();
        let table = table::read(&self.b)?;
        let rec = table.records.iter().find(|r| !r.is_anonymous && r.name.eq_ignore_ascii_case(name)).cloned()
            .ok_or_else(|| {
                if table.records.iter().any(|r| r.is_anonymous && r.name.eq_ignore_ascii_case(name)) {
                    format!("'{name}' is a system anonymous structure and cannot be deleted")
                } else {
                    format!("named structured data type '{name}' not found")
                }
            })?;
        if self.types_count_at == 0 {
            return Err("type table (4002/4003) not found in TagDatabase".into());
        }

        if table.arrays.iter().any(|&(_, ty)| ty == rec.key) {
            return Err(format!("cannot delete type '{name}' while an array refers to it"));
        }
        let refs = self.data_type_references(&rec.name)?;
        if !refs.udts.is_empty() {
            let list: Vec<String> = refs.udts.iter().map(|(u, m)| format!("{u}.{m}")).collect();
            return Err(format!(
                "cannot delete data type '{}': still referenced by UDT member(s): {}",
                rec.name,
                list.join(", ")
            ));
        }
        if !refs.variables.is_empty() && !force {
            let list: Vec<String> = refs
                .variables
                .iter()
                .map(|(ti, vn)| if self.targets > 1 { format!("target[{ti}]:{vn}") } else { vn.clone() })
                .collect();
            return Err(format!(
                "cannot delete data type '{}': still used by {} variable(s): {} (pass force=true to delete them too)",
                rec.name,
                list.len(),
                list.join(", ")
            ));
        }

        let snap_b = self.b.clone();
        let snap_ns = self.ns.clone();
        let snap_active = self.active;

        let res = (|| -> Result<Vec<(usize, String)>, String> {
            let mut deleted_variables = Vec::new();
            if force && !refs.variables.is_empty() {
                for k in 0..self.targets {
                    let target_vars: Vec<String> = refs
                        .variables
                        .iter()
                        .filter(|(ti, _)| *ti == k)
                        .map(|(_, vn)| vn.clone())
                        .collect();
                    if target_vars.is_empty() {
                        continue;
                    }
                    self.select(k).map_err(|e| e.to_string())?;
                    for vn in target_vars {
                        self.delete_variable(&vn)?;
                        deleted_variables.push((k, vn));
                    }
                }
                if self.active != snap_active {
                    self.select(snap_active).map_err(|e| e.to_string())?;
                }
            }

            // Re-locate the 4003 record (offsets may have shifted if variables were deleted? No, 4003 precedes 4004,
            // but re-locating guarantees exact bounds).
            let cur_rec = table::read(&self.b)?.records
                .into_iter()
                .find(|r| !r.is_anonymous && r.key == rec.key)
                .ok_or("UDT record disappeared before deletion")?;

            // Remove 4003 record and decrement 4002 count (keep next_type_key monotonically increasing).
            let delta = -((cur_rec.end - cur_rec.start) as isize);
            splice(&mut self.b, cur_rec.start, cur_rec.end, &[]);
            let tc = u32_at(&self.b, self.types_count_at)
                .ok_or("type table count unreadable")?
                .checked_sub(1).ok_or("invalid type table count")?;
            put_u32(&mut self.b, self.types_count_at, tc);
            self.shift_b(cur_rec.end, delta);

            // Clean up NameServer + block 4008 entries for this UDT.
            {
                let mut blk = Block4008::parse(&self.b).ok_or("missing or unreadable TagDatabase name map (4008)")?;
                let mut changed_4008 = false;
                if let Some(pos) = blk.named_udts.iter().position(|&(k, _)| k == rec.key) {
                    let (_, udt_nid) = blk.named_udts.remove(pos);
                    if self.names.node_with_entry(udt_nid).is_some() {
                        self.ns_remove_entry(udt_nid)?;
                    }
                    changed_4008 = true;
                }
                if let Some(pos) = blk.member_tables.iter().position(|mt| mt.type_key == rec.key) {
                    let mt = blk.member_tables.remove(pos);
                    for (_, nid) in mt.entries {
                        if self.names.node_with_entry(nid).is_some() {
                            self.ns_remove_entry(nid)?;
                        }
                    }
                    if self.names.node_of_group(mt.ns_group).is_some() {
                        self.ns_remove_container(mt.ns_group)?;
                    }
                    changed_4008 = true;
                }
                if changed_4008 {
                    self.write_block_4008(&blk);
                }
            }

            self.reindex()?;
            Ok(deleted_variables)
        })();

        match res {
            Ok(deleted_variables) => Ok(DataTypeDeleteReport { key: rec.key, name: rec.name, deleted_variables }),
            Err(e) => {
                self.b = snap_b;
                self.ns = snap_ns;
                self.active = snap_active;
                let _ = self.index();
                Err(e)
            }
        }
    }

    /// Creates an instance of an existing structured data type (`4005` with one child `4005` per member).
    /// `s` sets `source`, `scan_group`, `description`, and `logging_group` on the instance; `member_settings` sets
    /// `address`, `description`, `initial_value`, or `string_bytes` by member name.
    pub fn add_structure_variable(
        &mut self,
        name: &str,
        type_name: &str,
        s: &Settings,
        member_settings: &BTreeMap<String, Settings>,
    ) -> Result<(), String> {
        if self.batch_depth == 0 {
            return self.batch(|db| db.add_structure_variable(name, type_name, s, member_settings));
        }
        let name = name.trim();
        let udt = self
            .types
            .iter()
            .find(|t| !t.members.is_empty() && t.name.eq_ignore_ascii_case(type_name.trim()))
            .cloned()
            .ok_or_else(|| format!("structured type '{}' does not exist", type_name.trim()))?;
        if self.find_var(name).is_some() || self.find_folder(name).is_some() {
            return Err(format!("'{name}' already exists"));
        }
        if udt.members.iter().any(|m| self.data_type(m.2).is_some()) {
            return Err(format!("cannot create nested structure or array members in '{}'", udt.name));
        }
        for mk in member_settings.keys() {
            if !udt.members.iter().any(|m| m.1.eq_ignore_ascii_case(mk.trim())) {
                return Err(format!("type '{}' has no member '{mk}'", udt.name));
            }
        }
        let (folder_path, short) = match name.rsplit_once('.') {
            Some((p, sh)) => (Some(p), sh),
            None => (None, name),
        };
        let folder = match folder_path {
            Some(p) => {
                self.add_folder(p)?;
                self.find_folder(p).map(|f| f.id).unwrap_or(0)
            }
            None => 0,
        };
        let node = self.container_of(folder)?;
        if self.taken(node, short) {
            return Err(format!("'{name}' already exists"));
        }
        let external = match s.source.as_deref().map(str::trim) {
            Some(x) if x.eq_ignore_ascii_case("External") => true,
            Some(x) if x.eq_ignore_ascii_case("Internal") => false,
            Some(x) => return Err(format!("invalid source '{x}': must be Internal or External")),
            None => s.scan_group.is_some(),
        };
        if !external && udt.members.iter().any(|m| m.2 == 11) {
            return Err(format!("UDINT member is not allowed in Internal instances of '{}' (Vijeo 6.3 Error 1110)", udt.name));
        }
        let name_id = self.new_name_id()?;
        let mut props = Vec::new();
        props.push(Prop::u32_value(prop::TYPE, 1, udt.key));
        props.push(Prop::u32_value(prop::NAME, 0x10, name_id));
        if folder != 0 {
            props.push(Prop::u32_value(prop::PARENT, 0x15, folder));
        }
        if let Some(d) = &s.description {
            set_text(&mut props, prop::DESCRIPTION, d);
        }
        if external {
            if let Some(g) = &s.scan_group {
                let gid = self.group_id("scan", g)?;
                set(&mut props, Prop::u32_value(prop::SCAN_GROUP, 0x14, gid));
            } else {
                let scan = self.groups.get("scan").cloned().unwrap_or_default();
                match scan.len() {
                    1 => set(&mut props, Prop::u32_value(prop::SCAN_GROUP, 0x14, *scan.keys().next().unwrap())),
                    0 => return Err("project has no scan groups".into()),
                    _ => return Err(format!("specify scan_group (available: {})", scan.values().cloned().collect::<Vec<_>>().join(", "))),
                }
            }
            set(&mut props, Prop::u32_value(prop::EXTERNAL, 7, 1));
        }
        if let Some(lg) = &s.logging_group {
            if !lg.trim().is_empty() {
                let lid = self.group_id("logging", lg)?;
                set(&mut props, Prop::u32_value(prop::LOGGING_GROUP, 0x14, lid));
            }
        }

        // Build children (one 4005 record per UDT member).
        let mut children_bytes = Vec::new();
        for &(midx, ref mname, mcode) in &udt.members {
            let mty = self.data_type_name(Some(mcode));
            let mut mprops = udt.member_props.get(&midx).cloned().unwrap_or_default();
            let ms = member_settings.iter().find(|(k, _)| k.eq_ignore_ascii_case(mname)).map(|(_, v)| v);
            if let Some(ms) = ms {
                if let Some(d) = &ms.description {
                    set_text(&mut mprops, prop::DESCRIPTION, d);
                }
                if let Some(a) = &ms.address {
                    set_text(&mut mprops, prop::ADDRESS, a);
                }
                if let Some(iv) = ms.initial_value.as_deref().map(str::trim) {
                    if !iv.is_empty() {
                        if external {
                            return Err(format!("initial_value on '{name}.{mname}' is only valid for Internal variables"));
                        }
                        set(&mut mprops, initial(&mty, iv)?);
                    }
                }
                if let Some(nb) = ms.string_bytes {
                    if mty != "STRING" {
                        return Err(format!("string_bytes on '{name}.{mname}' is only valid for STRING"));
                    }
                    if !(1..=1024).contains(&nb) {
                        return Err(format!("string_bytes for '{name}.{mname}' out of range (1..=1024)"));
                    }
                    set(&mut mprops, Prop::u32_value(prop::BYTES, 3, nb));
                }
            }
            if !external && !matches!(mty.as_str(), "BOOL" | "STRING") && get(&mprops, prop::INITIAL).is_none() {
                mprops.push(initial(&mty, "0")?);
            }
            children_bytes.extend(midx.to_le_bytes());
            children_bytes.extend(class_header(CLS_VAR));
            children_bytes.extend(encode_props(&mprops));
            children_bytes.extend([0u8; 8]); // no dynamics, no children
            children_bytes.extend(MARK);
        }

        let id = u32_at(&self.b, self.next_id_at).filter(|&n| n < u32::MAX).ok_or("invalid or exhausted variable ID counter")?;
        let enc_props = encode_props(&props);
        let props_len = enc_props.len();
        let mut rec = id.to_le_bytes().to_vec();
        rec.extend(class_header(CLS_VAR));
        rec.extend(enc_props);
        rec.extend(0u32.to_le_bytes()); // empty secondary property set
        rec.extend((udt.members.len() as u32).to_le_bytes());
        rec.extend(children_bytes);
        rec.extend(MARK);

        let at = self.list_end;
        let rec_len = rec.len();
        splice(&mut self.b, at, at, &rec);
        let next_at = self.next_id_at + rec_len;
        put_u32(&mut self.b, next_at, id + 1);
        let count_at = self.count_at;
        let n = u32_at(&self.b, count_at).unwrap_or_default() + 1;
        put_u32(&mut self.b, count_at, n);
        self.shift_b(at, rec_len as isize);
        let full_name = match folder_path {
            Some(p) => {
                let fp = self.find_folder(p).map(|f| f.path.as_str()).unwrap_or(p);
                format!("{fp}.{short}")
            }
            None => short.to_owned(),
        };
        let v_idx = self.vars.len();
        self.var_by_name.insert(full_name.to_ascii_lowercase(), v_idx);
        self.vars.push(Var {
            id,
            at,
            end: at + rec_len,
            props,
            props_end: at + 12 + props_len,
            name: full_name,
            system: false,
        });
        self.ns_add_entry(node, name_id, short)?;
        self.reindex()
    }

    // ---------- indirect variables (0x5F / 0x60 + ndyn=3 CExpression block) ----------

    /// Builds the `{F,2:1.<fid>,Folder}.{T,2:1.<vid>,Var}` reference for a variable in the active target.
    pub fn tag_link(&self, name: &str) -> Result<(u32, String, String), String> {
        let v = self.find_var(name.trim()).ok_or_else(|| format!("variable '{}' not found", name.trim()))?;
        let parent = get(&v.props, prop::PARENT).and_then(Prop::int).unwrap_or(0);
        let leaf = v.name.rsplit('.').next().unwrap_or(&v.name);
        let mut parts: Vec<String> = self.ancestors(parent).into_iter().map(|(fid, fnm)| format!("{{F,2:1.{fid},{fnm}}}")).collect();
        parts.push(format!("{{T,2:1.{},{leaf}}}", v.id));
        Ok((v.id, v.name.clone(), parts.join(".")))
    }

    /// Creates an indirect variable (`prop::INDIRECT = 1`, `prop::INDIRECT_ADDRESS = template`, and the `ndyn = 3`
    /// `CExpression` block verified byte-for-byte against `wRefComErrorCode`/`dwOperErrorCode` in `Compact_Modbus SL_M221_Book.vdz`).
    pub fn add_indirect_variable(
        &mut self,
        name: &str,
        data_type: &str,
        template: &str,
        param_var: &str,
        description: Option<&str>,
    ) -> Result<(), String> {
        let name = name.trim();
        let template = template.trim();
        if !template.contains("%s") {
            return Err("indirect template must contain '%s' (e.g., Folder.%s.Variable)".into());
        }
        let (_, param_full, param_raw) = self.tag_link(param_var)?;
        let (ty_name, code) = CREATABLE_TYPES
            .iter()
            .find(|(t, _)| t.eq_ignore_ascii_case(data_type.trim()))
            .copied()
            .ok_or_else(|| format!("unsupported type '{data_type}' (available: {})", CREATABLE_TYPES.map(|t| t.0).join(", ")))?;
        if self.find_var(name).is_some() || self.find_folder(name).is_some() {
            return Err(format!("'{name}' already exists"));
        }
        let (folder_path, short) = match name.rsplit_once('.') {
            Some((p, sh)) => (Some(p), sh),
            None => (None, name),
        };
        let folder = match folder_path {
            Some(p) => {
                self.add_folder(p)?;
                self.find_folder(p).map(|f| f.id).unwrap_or(0)
            }
            None => 0,
        };
        let node = self.container_of(folder)?;
        if self.taken(node, short) {
            return Err(format!("'{name}' already exists"));
        }
        let mut props = self.template(code, false);
        let name_id = self.new_name_id()?;
        props.push(Prop::u32_value(prop::NAME, 0x10, name_id));
        if code != 0 {
            props.push(Prop::u32_value(prop::TYPE, 1, code));
        }
        if folder != 0 {
            props.push(Prop::u32_value(prop::PARENT, 0x15, folder));
        }
        if let Some(d) = description {
            set_text(&mut props, prop::DESCRIPTION, d);
        }
        if !matches!(ty_name, "BOOL" | "STRING") && get(&props, prop::INITIAL).is_none() {
            props.push(initial(ty_name, "0")?);
        }
        set(&mut props, Prop::byte_value(prop::INDIRECT, 1));
        set(&mut props, indirect_template_prop(template));

        let dyn_bytes = build_indirect_dyn(&param_raw, &param_full);
        let id = u32_at(&self.b, self.next_id_at).filter(|&n| n < u32::MAX).ok_or("invalid or exhausted variable ID counter")?;
        let enc_props = encode_props(&props);
        let props_len = enc_props.len();
        let mut rec = id.to_le_bytes().to_vec();
        rec.extend(class_header(CLS_VAR));
        rec.extend(enc_props);
        rec.extend(dyn_bytes);
        rec.extend(0u32.to_le_bytes()); // n_children = 0
        rec.extend(MARK);

        let at = self.list_end;
        let rec_len = rec.len();
        splice(&mut self.b, at, at, &rec);
        let next_at = self.next_id_at + rec_len;
        put_u32(&mut self.b, next_at, id + 1);
        let count_at = self.count_at;
        let n = u32_at(&self.b, count_at).unwrap_or_default() + 1;
        put_u32(&mut self.b, count_at, n);
        self.shift_b(at, rec_len as isize);
        let full_name = match folder_path {
            Some(p) => {
                let fp = self.find_folder(p).map(|f| f.path.as_str()).unwrap_or(p);
                format!("{fp}.{short}")
            }
            None => short.to_owned(),
        };
        let v_idx = self.vars.len();
        self.var_by_name.insert(full_name.to_ascii_lowercase(), v_idx);
        self.vars.push(Var {
            id,
            at,
            end: at + rec_len,
            props,
            props_end: at + 12 + props_len,
            name: full_name,
            system: false,
        });
        self.ns_add_entry(node, name_id, short)?;
        self.reindex()
    }

    /// Updates the template (`prop::INDIRECT_ADDRESS` `0x60`, type `0x17`) of an existing indirect variable,
    /// preserving its dynamic `ndyn` block.
    pub fn set_indirect_template(&mut self, name: &str, template: &str) -> Result<(), String> {
        let template = template.trim();
        if !template.contains("%s") {
            return Err("indirect template must contain '%s'".into());
        }
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("variable '{}' not found", name.trim()))?;
        if get(&v.props, prop::INDIRECT).is_none() {
            return Err(format!("'{}' is not an indirect variable", v.name));
        }
        let mut props = v.props.clone();
        set(&mut props, indirect_template_prop(template));
        self.replace_var_props(v.id, props)?;
        self.reindex()
    }

    /// Safely rewrites the templates (`0x60`) of indirect variables whose fixed portion points to `old_path`
    /// (when renaming or moving a folder or variable). Returns `(indirect_var, old_template, new_template)`.
    pub fn rewrite_indirect_templates(&mut self, old_path: &str, new_path: &str, is_folder: bool) -> Result<Vec<(String, String, String)>, String> {
        let old_path = old_path.trim().trim_matches('.');
        let new_path = new_path.trim().trim_matches('.');
        let old_lower = old_path.to_ascii_lowercase();
        let mut edits: Vec<(u32, String, String, String)> = Vec::new();
        for v in &self.vars {
            let Some(tmpl) = get(&v.props, prop::INDIRECT_ADDRESS).and_then(Prop::text) else { continue };
            let updated = if is_folder {
                let prefix = format!("{old_lower}.");
                if tmpl.to_ascii_lowercase().starts_with(&prefix) {
                    let rest = &tmpl[old_path.len()..]; // starts with '.'
                    Some(if new_path.is_empty() { rest.trim_start_matches('.').to_owned() } else { format!("{new_path}{rest}") })
                } else {
                    None
                }
            } else {
                // For a leaf variable: `Folder.%s.Old` -> `Folder.%s.New` if the leaf after the last '.' matches.
                let old_leaf = old_path.rsplit('.').next().unwrap_or(old_path);
                let new_leaf = new_path.rsplit('.').next().unwrap_or(new_path);
                let old_dir = old_path.rsplit_once('.').map(|(d, _)| d);
                let new_dir = new_path.rsplit_once('.').map(|(d, _)| d);
                if old_dir == new_dir {
                    let suffix = format!(".{}", old_leaf.to_ascii_lowercase());
                    if tmpl.to_ascii_lowercase().ends_with(&suffix) {
                        let head = &tmpl[..tmpl.len() - old_leaf.len()];
                        Some(format!("{head}{new_leaf}"))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some(new_tmpl) = updated {
                if new_tmpl != tmpl {
                    edits.push((v.id, v.name.clone(), tmpl, new_tmpl));
                }
            }
        }
        if edits.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(edits.len());
        self.batch(|db| {
            for (vid, vname, old_t, new_t) in edits {
                let mut props = db.vars.iter().find(|v| v.id == vid).ok_or("indirect variable disappeared")?.props.clone();
                set(&mut props, indirect_template_prop(&new_t));
                db.replace_var_props(vid, props)?;
                out.push((vname, old_t, new_t));
            }
            Ok(())
        })?;
        Ok(out)
    }
}

/// Property `0x60` (`INDIRECT_ADDRESS`, type `0x17`): `u32 chars | UTF-16`.
fn indirect_template_prop(template: &str) -> Prop {
    let mut raw = (template.encode_utf16().count() as u32).to_le_bytes().to_vec();
    raw.extend(utf16_bytes(template));
    Prop { id: prop::INDIRECT_ADDRESS, ty: 0x17, raw }
}

/// `ndyn = 3` block for an indirect variable (byte-for-byte identical to `wRefComErrorCode`/`dwOperErrorCode` in 6.3).
pub(super) fn build_indirect_dyn(param_raw: &str, param_full: &str) -> Vec<u8> {
    use crate::widgets::bin::Writer;
    use crate::widgets::expr::Expr;

    let tagdb_name = format!("TagDB.{param_full}");
    let param_expr = Expr {
        raw: param_raw.to_owned(),
        compiled: tagdb_name.clone(),
        compiled2: tagdb_name.clone(),
        kind: 0,
        l24: 0x0410,
        l28: 0x2002,
        l2c: 2,
        lists: [
            format!("{param_full}\n"),
            format!("{tagdb_name}\n"),
            String::new(),
            format!("{tagdb_name}\n"),
            String::new(),
            String::new(),
            String::new(),
        ],
        l30: 0x10,
        flags: 0x24,
        placeholders: Vec::new(),
    };
    let empty_expr = Expr {
        raw: String::new(),
        compiled: String::new(),
        compiled2: String::new(),
        kind: 0xFFFF,
        l24: 0x0416,
        l28: 0x2002,
        l2c: 0x20,
        lists: Default::default(),
        l30: 0x20,
        flags: 0x54,
        placeholders: Vec::new(),
    };

    let mut w = Writer::new();
    w.u32(3); // ndyn = 3
    w.u32(0x1C5);
    param_expr.write(&mut w);
    w.u32(0x57);
    empty_expr.write(&mut w);
    w.u32(0x57);
    empty_expr.write(&mut w);
    w.u32(0); // end of ndyn block before n_children(0) + MARK (verified in wRefComErrorCode and dwOperErrorCode)
    w.o
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    const MODBUS: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz";
    const HARDWIRED: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz";

    fn load_db(p: &Path) -> Option<TagDb> {
        if !p.is_file() {
            return None;
        }
        let mut c = crate::swx::open_vdz(p).ok()?;
        TagDb::parse(
            crate::swx::stream(&mut c, "/Services/TagDatabase")?,
            crate::swx::stream(&mut c, "/Services/NameServer")?,
        )
        .ok()
    }

    fn corpus_vdz(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus")
            .join(name)
    }

    #[test]
    fn udt_edit_and_delete_round_trip_with_instances() {
        let Some(mut db) = load_db(Path::new(MODBUS)) else { return };
        let key = db
            .add_data_type(
                "PumpType",
                &[
                    MemberSpec { name: "Run".into(), data_type: "BOOL".into(), string_bytes: None },
                    MemberSpec { name: "Speed".into(), data_type: "REAL".into(), string_bytes: None },
                    MemberSpec { name: "Label".into(), data_type: "STRING".into(), string_bytes: Some(24) },
                ],
            )
            .unwrap();

        // Verify NameServer + block 4008 registration on add_data_type.
        let blk = Block4008::parse(&db.b).expect("block 4008 present");
        let udt_nid = blk.named_udts.iter().find(|&&(k, _)| k == key).expect("UDT in 4008").1;
        assert_eq!(db.names.name(udt_nid), Some("PumpType"));

        // Create an External structure instance with member settings.
        let mut mset = BTreeMap::new();
        mset.insert("Run".into(), Settings { address: Some("%MW400:X0".into()), description: Some("Run bit".into()), ..Default::default() });
        mset.insert("Speed".into(), Settings { address: Some("%MF402".into()), ..Default::default() });
        db.add_structure_variable(
            "Area.Pump1",
            "PumpType",
            &Settings { source: Some("External".into()), description: Some("Main pump".into()), ..Default::default() },
            &mset,
        )
        .unwrap();
        let inst_id_before = db.find_var("Area.Pump1").unwrap().id;

        // Edit UDT: rename UDT, remove Label, rename Run -> Active, retype Speed REAL -> DINT, add Current (REAL) & Code (STRING 16).
        let rep = db
            .edit_data_type(
                "PumpType",
                &DataTypeChanges {
                    new_name: Some("MotorType".into()),
                    remove_members: vec!["Label".into()],
                    rename_members: vec![MemberRename { old_name: "Run".into(), new_name: "Active".into() }],
                    retype_members: vec![MemberRetype { name: "Speed".into(), data_type: "DINT".into(), string_bytes: None }],
                    add_members: vec![
                        MemberSpec { name: "Current".into(), data_type: "REAL".into(), string_bytes: None },
                        MemberSpec { name: "Code".into(), data_type: "STRING".into(), string_bytes: Some(16) },
                    ],
                },
            )
            .unwrap();
        assert_eq!(rep.key, key);
        assert_eq!(rep.old_name, "PumpType");
        assert_eq!(rep.new_name, "MotorType");
        assert_eq!(rep.members_removed, vec!["Label"]);
        assert_eq!(rep.members_renamed, vec![("Run".to_owned(), "Active".to_owned())]);
        assert_eq!(rep.members_retyped, vec![("Speed".to_owned(), "REAL".to_owned(), "DINT".to_owned())]);
        assert_eq!(rep.members_added, vec!["Current", "Code"]);
        assert_eq!(rep.instances_updated, vec!["Area.Pump1"]);

        // Re-parse from binary streams to validate every invariant.
        let (b, ns) = db.into_streams();
        let mut again = TagDb::parse(b, ns).unwrap();
        let ty = again.types.iter().find(|t| t.key == key).unwrap();
        assert_eq!(ty.name, "MotorType");
        let mnames: Vec<&str> = ty.members.iter().map(|m| m.1.as_str()).collect();
        assert_eq!(mnames, vec!["Active", "Speed", "Current", "Code"]);
        // Verify NameServer + block 4008 stayed in sync.
        let blk2 = Block4008::parse(&again.b).unwrap();
        let udt_nid2 = blk2.named_udts.iter().find(|&&(k, _)| k == key).unwrap().1;
        assert_eq!(again.names.name(udt_nid2), Some("MotorType"));
        let mt = blk2.member_tables.iter().find(|mt| mt.type_key == key).unwrap();
        let ns_mnames: Vec<&str> = mt.entries.iter().filter_map(|&(_, nid)| again.names.name(nid)).collect();
        assert_eq!(ns_mnames, vec!["Active", "Speed", "Current", "Code"]);

        // Verify existing instance was synchronized and kept its OID + member address/description.
        assert_eq!(again.find_var("Area.Pump1").unwrap().id, inst_id_before);
        let all = again.variables("H", true, false);
        let find = |n: &str| all.iter().find(|v| v.name == n).unwrap_or_else(|| panic!("missing {n}"));
        assert_eq!(find("Area.Pump1").data_type, "MotorType");
        assert_eq!(find("Area.Pump1.Active").address.as_deref(), Some("%MW400:X0"));
        assert_eq!(find("Area.Pump1.Active").description.as_deref(), Some("Run bit"));
        assert_eq!(find("Area.Pump1.Speed").data_type, "DINT");
        assert_eq!(find("Area.Pump1.Current").data_type, "REAL");
        assert_eq!(find("Area.Pump1.Code").extra.get("NoOfBytes").map(String::as_str), Some("16"));
        assert!(!all.iter().any(|v| v.name == "Area.Pump1.Label"));

        // Delete without force must fail and list Area.Pump1.
        let err = again.delete_data_type("MotorType", false).unwrap_err();
        assert!(err.contains("Area.Pump1"), "unexpected error: {err}");

        // Delete with force removes Area.Pump1 + UDT + 4008 + NameServer entries.
        let del = again.delete_data_type("MotorType", true).unwrap();
        assert_eq!(del.name, "MotorType");
        assert_eq!(del.deleted_variables, vec![(0, "Area.Pump1".to_owned())]);

        let (b, ns) = again.into_streams();
        let final_db = TagDb::parse(b, ns).unwrap();
        assert!(final_db.types.iter().all(|t| t.key != key));
        assert!(final_db.find_var("Area.Pump1").is_none());
        let blk3 = Block4008::parse(&final_db.b).unwrap();
        assert!(blk3.named_udts.iter().all(|&(k, _)| k != key));
        assert!(blk3.member_tables.iter().all(|mt| mt.type_key != key));
    }

    #[test]
    fn udt_edit_and_delete_multi_target_and_guards() {
        let Some(mut db) = load_db(&corpus_vdz("McpDosTargets.vdz")) else { return };
        let key = db
            .add_data_type(
                "SharedCfg",
                &[
                    MemberSpec { name: "Enabled".into(), data_type: "BOOL".into(), string_bytes: None },
                    MemberSpec { name: "Setpoint".into(), data_type: "INT".into(), string_bytes: None },
                ],
            )
            .unwrap();

        // Instantiate in Target 0 and Target 1 (both Internal).
        db.select(0).unwrap();
        db.add_structure_variable("Inst0", "SharedCfg", &Settings::default(), &BTreeMap::new()).unwrap();
        db.select(1).unwrap();
        db.add_structure_variable("Inst1", "SharedCfg", &Settings::default(), &BTreeMap::new()).unwrap();
        db.select(0).unwrap();

        // Guard: cannot edit or delete system anonymous "Structure".
        assert!(db.edit_data_type("Structure", &DataTypeChanges { new_name: Some("Bad".into()), ..Default::default() }).is_err());
        assert!(db.delete_data_type("Structure", true).is_err());

        // Guard: cannot remove all members.
        let snap = (db.b.clone(), db.ns.clone());
        assert!(db
            .edit_data_type(
                "SharedCfg",
                &DataTypeChanges { remove_members: vec!["Enabled".into(), "Setpoint".into()], ..Default::default() }
            )
            .is_err());
        assert_eq!((&db.b, &db.ns), (&snap.0, &snap.1), "failed edit must roll back");

        // Guard: cannot add UDINT member while Internal instances exist (Error 1110).
        assert!(db
            .edit_data_type(
                "SharedCfg",
                &DataTypeChanges {
                    add_members: vec![MemberSpec { name: "BadUdint".into(), data_type: "UDINT".into(), string_bytes: None }],
                    ..Default::default()
                }
            )
            .is_err());

        // Add member while active == 0 -> must update Inst0 (target 0) AND Inst1 (target 1).
        let rep = db
            .edit_data_type(
                "SharedCfg",
                &DataTypeChanges {
                    add_members: vec![MemberSpec { name: "Gain".into(), data_type: "REAL".into(), string_bytes: None }],
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(rep.instances_updated.len(), 2);

        let (b, ns) = db.into_streams();
        let mut again = TagDb::parse(b, ns).unwrap();
        again.select(0).unwrap();
        assert!(again.variables("T0", true, false).iter().any(|v| v.name == "Inst0.Gain" && v.data_type == "REAL"));
        again.select(1).unwrap();
        assert!(again.variables("T1", true, false).iter().any(|v| v.name == "Inst1.Gain" && v.data_type == "REAL"));

        // Delete without force lists both targets; with force deletes both.
        let err = again.delete_data_type("SharedCfg", false).unwrap_err();
        assert!(err.contains("Inst0") && err.contains("Inst1"), "error should list both targets: {err}");
        let del = again.delete_data_type("SharedCfg", true).unwrap();
        assert_eq!(del.deleted_variables.len(), 2);
        let (b, ns) = again.into_streams();
        let final_db = TagDb::parse(b, ns).unwrap();
        assert!(final_db.types.iter().all(|t| t.key != key));
    }

    #[test]
    fn edits_and_deletes_real_vijeo_udts_in_hardwired_corpus() {
        let Some(mut db) = load_db(Path::new(HARDWIRED)) else { return };
        // Edit real Vijeo 6.3 UDT `TEWdgtVal` and delete real unused UDT `TEWdgtConf`.
        let rep = db
            .edit_data_type(
                "TEWdgtVal",
                &DataTypeChanges {
                    new_name: Some("TEWdgtValV2".into()),
                    rename_members: vec![MemberRename { old_name: "rEnrgyVal".into(), new_name: "rEnergy".into() }],
                    remove_members: vec!["sTimeRst".into()],
                    add_members: vec![MemberSpec { name: "iStatus".into(), data_type: "INT".into(), string_bytes: None }],
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(rep.new_name, "TEWdgtValV2");
        db.delete_data_type("TEWdgtConf", false).unwrap();

        let (b, ns) = db.into_streams();
        let again = TagDb::parse(b, ns).unwrap();
        assert!(again.types.iter().all(|t| t.name != "TEWdgtConf"));
        let te = again.types.iter().find(|t| t.name == "TEWdgtValV2").unwrap();
        let mnames: Vec<&str> = te.members.iter().map(|m| m.1.as_str()).collect();
        assert_eq!(mnames, vec!["rEnergy", "sDateRst", "iStatus"]);
        let blk = Block4008::parse(&again.b).unwrap();
        assert!(blk.named_udts.iter().any(|&(k, nid)| k == te.key && again.names.name(nid) == Some("TEWdgtValV2")));
    }
}
