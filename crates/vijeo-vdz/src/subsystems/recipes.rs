//! Recipes decoder and offline editor.

use std::collections::{BTreeMap, HashMap};
use std::io::Cursor;

use cfb::CompoundFile;
use serde::{Deserialize, Serialize};
use vijeo_core::{format_suggestions, Recipe, RecipeControl, RecipeGroup, RecipeIngredient, RecipesReport, VijeoError, VijeoResult};

use crate::langdb;
use crate::swx;
use crate::tagdb::{self, MemberSpec, Settings as TagSettings, TagDb};
use crate::widgets::bin::{Reader, Writer};

use super::{find_target_storage, read_recipe_bstr, target_base, Cfb, CHUNK_MAGIC};

/// Specification for a new ingredient when creating a recipe group offline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewRecipeIngredient {
    pub label: String,
    /// Optional variable name in `TagDatabase` bound to this ingredient (`0x0CE8` + `0x0CE9` IDString `"(target)oid"`).
    #[serde(default)]
    pub variable: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RecipeEditOp {
    AddGroup {
        name: String,
        label: Option<String>,
        ingredients: Vec<NewRecipeIngredient>,
    },
    AddRecipe {
        group: String,
        name: String,
        label: Option<String>,
        values: Vec<String>,
    },
    SetRecipe {
        group: String,
        name: String,
        label: Option<String>,
        values: Option<Vec<String>>,
    },
    DeleteRecipe {
        group: String,
        name: String,
    },
    RenameGroup {
        group: String,
        new_name: String,
        label: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeEditOutcome {
    pub changes: Vec<String>,
    pub warnings: Vec<String>,
}

// ============================================================================
// 2. Recipes decoder
// ============================================================================

#[derive(Debug, Clone)]
enum VariantVal {
    I2(u16),
    I4(u32),
    Bstr(String),
}

fn read_variant_prop(r: &mut Reader) -> Result<(u16, VariantVal), String> {
    let prop_id = r.u16()?;
    let vt = r.u8()?;
    let val = match vt {
        0x02 => VariantVal::I2(r.u16()?),
        0x03 => VariantVal::I4(r.u32()?),
        0x08 => VariantVal::Bstr(read_recipe_bstr(r)?),
        other => return Err(format!("unknown recipe VARIANT type {other:#x} for prop {prop_id:#x} at {:#x}", r.p - 1)),
    };
    Ok((prop_id, val))
}

fn read_chunk<'a>(r: &mut Reader<'a>) -> Result<(u32, &'a [u8]), String> {
    let magic = r.u32()?;
    if magic != CHUNK_MAGIC {
        return Err(format!("expected chunk magic 0xEFEFEFEF, got {magic:#x} at {:#x}", r.p - 4));
    }
    let id = r.u32()?;
    let len = r.u32()? as usize;
    let body = r.bytes(len)?;
    Ok((id, body))
}

fn parse_recipe_manager(data: &[u8]) -> Result<(Vec<String>, Vec<RecipeControl>), String> {
    let mut r = Reader::new(data);
    let (cid, body) = read_chunk(&mut r)?;
    if cid != 0x0C1C {
        return Err(format!("RecipeGroupManager: unexpected chunk {cid:#x}"));
    }
    let mut br = Reader::new(body);
    let _version = br.u16()?;
    let prop_count = br.u16()? as usize;

    let mut group_streams = Vec::new();
    let mut controls = Vec::new();

    for _ in 0..prop_count {
        if br.left() < 3 {
            break;
        }
        // Nested chunk 0x0C4E may start before prop_count is exhausted in older/empty versions
        if br.left() >= 4 && u32::from_le_bytes(br.b[br.p..br.p + 4].try_into().unwrap()) == CHUNK_MAGIC {
            break;
        }
        let (prop_id, val) = read_variant_prop(&mut br)?;
        match (prop_id, val) {
            (0x0C21, VariantVal::Bstr(stream_name)) => group_streams.push(stream_name),
            (0x0C26, VariantVal::Bstr(ctrl_name)) => {
                // Inline RecipeControl record after the 0x0C26 name:
                // vt(u8=2) + u16 | u16 | vt(u8=3) + u32 | vt(u8=3) + u32 | vt(u8=1) + u8(is_parison) | vt(u8=3) + u32(index)
                let mut is_parison = false;
                let mut control_index = 0u32;
                if br.left() >= 22 {
                    let _vt0 = br.u8()?;
                    let _v0 = br.u16()?;
                    let _v1 = br.u16()?;
                    let _vt2 = br.u8()?;
                    let _v2 = br.u32()?;
                    let _vt3 = br.u8()?;
                    let _v3 = br.u32()?;
                    let _vt4 = br.u8()?;
                    is_parison = br.u8()? != 0;
                    let _vt5 = br.u8()?;
                    control_index = br.u32()?;
                }
                controls.push(RecipeControl { name: ctrl_name, is_parison, control_index });
            }
            _ => {}
        }
    }

    Ok((group_streams, controls))
}

fn parse_recipe_group(stream_name: &str, data: &[u8], lang_lookup: &HashMap<u32, String>) -> Result<RecipeGroup, String> {
    let mut r = Reader::new(data);
    let (outer_id, outer_body) = read_chunk(&mut r)?;
    if outer_id != 0x0D34 {
        return Err(format!("{stream_name}: unexpected outer chunk {outer_id:#x}"));
    }

    let mut id = 0u32;
    let mut name = String::new();
    let mut label_id: Option<u32> = None;
    let mut is_parison = false;
    let mut recipes = Vec::new();
    let mut ingredients = Vec::new();

    let mut cr = Reader::new(outer_body);
    while cr.left() >= 12 {
        let (cid, body) = read_chunk(&mut cr)?;
        match cid {
            0x0C80 => {
                let mut br = Reader::new(body);
                let _ver = br.u16()?;
                let prop_count = br.u16()? as usize;
                for _ in 0..prop_count {
                    if br.left() < 3 {
                        break;
                    }
                    if br.left() >= 4 && u32::from_le_bytes(br.b[br.p..br.p + 4].try_into().unwrap()) == CHUNK_MAGIC {
                        break;
                    }
                    let (pid, val) = read_variant_prop(&mut br)?;
                    match (pid, val) {
                        (0x0C82, VariantVal::Bstr(s)) => name = s,
                        (0x0C83, VariantVal::I4(v)) => id = v,
                        (0x0C86, VariantVal::I4(v)) => label_id = Some(v),
                        (0x0C8B, VariantVal::I2(v)) if v != 0 => is_parison = true,
                        (0x0C8C, VariantVal::I2(v)) if v != 0 => is_parison = true,
                        _ => {}
                    }
                }
            }
            0x0CB2 => {
                let mut br = Reader::new(body);
                let _ver = br.u16()?;
                let mut recipe_count = 0usize;
                // Header properties: 0x0CB6 (recipe_count), 0x0CB7 (ingredient_count)
                for _ in 0..2 {
                    let (pid, val) = read_variant_prop(&mut br)?;
                    if let (0x0CB6, VariantVal::I4(v)) = (pid, val) {
                        recipe_count = v as usize;
                    }
                }
                for _ in 0..recipe_count {
                    let item_props = br.u32()? as usize;
                    let mut r_name = String::new();
                    let mut r_id = 0u32;
                    let mut r_label_id: Option<u32> = None;
                    let mut values = Vec::new();
                    for _ in 0..item_props {
                        let (pid, val) = read_variant_prop(&mut br)?;
                        match (pid, val) {
                            (0x0CB3, VariantVal::Bstr(s)) => r_name = s,
                            (0x0CB4, VariantVal::I4(v)) => r_id = v,
                            (0x0CB9, VariantVal::I4(v)) => r_label_id = Some(v),
                            (0x0CB5, VariantVal::Bstr(s)) => values.push(s),
                            _ => {}
                        }
                    }
                    let label = r_label_id.and_then(|lid| lang_lookup.get(&lid).cloned());
                    recipes.push(Recipe { id: r_id, name: r_name, label, values });
                }
            }
            0x0CE4 => {
                let mut br = Reader::new(body);
                let _ver = br.u16()?;
                let (pid, val) = read_variant_prop(&mut br)?;
                let ing_count = match (pid, val) {
                    (0x0CE7, VariantVal::I4(v)) => v as usize,
                    _ => 0,
                };
                for idx in 0..ing_count {
                    let sub_props = br.u16()? as usize;
                    let mut ing_label_id = 0u32;
                    for _ in 0..sub_props {
                        let (spid, sval) = read_variant_prop(&mut br)?;
                        if let (0x0CEA, VariantVal::I4(v)) = (spid, sval) {
                            ing_label_id = v;
                        }
                    }
                    let label = lang_lookup.get(&ing_label_id).cloned();
                    ingredients.push(RecipeIngredient { index: idx, label_id: ing_label_id, label });
                }
            }
            _ => {}
        }
    }

    let label = label_id.and_then(|lid| lang_lookup.get(&lid).cloned());
    Ok(RecipeGroup { stream_name: stream_name.to_owned(), id, name, label, is_parison, ingredients, recipes })
}

/// Reads Recipes configuration (`RecipeGroups/RecipeGroupManager` + `UniqueName*`) for `target_index`.
pub fn read_recipes(cfb: &mut Cfb, target_index: usize) -> VijeoResult<RecipesReport> {
    let Some(storage_path) = find_target_storage(cfb, target_index, "/RecipeGroups")? else {
        return Ok(RecipesReport { groups: Vec::new(), controls: Vec::new() });
    };
    let mgr_path = format!("{storage_path}/RecipeGroupManager");
    let Some(mgr_bytes) = swx::stream(cfb, &mgr_path) else {
        return Ok(RecipesReport { groups: Vec::new(), controls: Vec::new() });
    };

    let (group_streams, controls) = parse_recipe_manager(&mgr_bytes).map_err(VijeoError::Internal)?;

    // Build optional LangID -> text map from LangManagerData for resolving labels.
    let mut lang_lookup: HashMap<u32, String> = HashMap::new();
    if let Some((_, Ok(table))) = langdb::load(cfb, target_index) {
        for e in &table.entries {
            lang_lookup.insert(e.id, e.text.clone());
        }
    }

    let mut groups = Vec::with_capacity(group_streams.len());
    for sname in group_streams {
        let spath = format!("{storage_path}/{sname}");
        if let Some(bytes) = swx::stream(cfb, &spath) {
            let group = parse_recipe_group(&sname, &bytes, &lang_lookup).map_err(VijeoError::Internal)?;
            groups.push(group);
        }
    }

    Ok(RecipesReport { groups, controls })
}

// ============================================================================
// 2b. Recipes lossless codec & offline CRUD
// ============================================================================

fn write_recipe_bstr(w: &mut Writer, s: &str) {
    let units: Vec<u16> = s.encode_utf16().collect();
    w.u32((units.len() * 2) as u32);
    for u in units {
        w.u16(u);
    }
}

fn write_variant_prop(w: &mut Writer, prop_id: u16, val: &VariantVal) {
    w.u16(prop_id);
    match val {
        VariantVal::I2(v) => {
            w.u8(0x02);
            w.u16(*v);
        }
        VariantVal::I4(v) => {
            w.u8(0x03);
            w.u32(*v);
        }
        VariantVal::Bstr(s) => {
            w.u8(0x08);
            write_recipe_bstr(w, s);
        }
    }
}

fn write_chunk(w: &mut Writer, id: u32, body: &[u8]) {
    w.u32(CHUNK_MAGIC);
    w.u32(id);
    w.u32(body.len() as u32);
    w.bytes(body);
}

#[derive(Debug, Clone)]
enum RawManagerProp {
    Prop(u16, VariantVal),
    Control { name: String, inline_tail: [u8; 22] },
}

#[derive(Debug, Clone)]
pub(super) struct RawRecipeManager {
    version: u16,
    declared_prop_count: u16,
    props: Vec<RawManagerProp>,
    trailing_body: Vec<u8>,
    stream_tail: Vec<u8>,
}

pub(super) fn parse_recipe_manager_raw(data: &[u8]) -> Result<RawRecipeManager, String> {
    let mut r = Reader::new(data);
    let (cid, body) = read_chunk(&mut r)?;
    if cid != 0x0C1C {
        return Err(format!("RecipeGroupManager: unexpected chunk {cid:#x}"));
    }
    let stream_tail = data[r.p..].to_vec();

    let mut br = Reader::new(body);
    let version = br.u16()?;
    let declared_prop_count = br.u16()?;
    let mut props = Vec::with_capacity(declared_prop_count as usize);

    for _ in 0..declared_prop_count {
        if br.left() < 3 {
            break;
        }
        if br.left() >= 4 && u32::from_le_bytes(br.b[br.p..br.p + 4].try_into().unwrap()) == CHUNK_MAGIC {
            break;
        }
        let (prop_id, val) = read_variant_prop(&mut br)?;
        match (prop_id, val) {
            (0x0C26, VariantVal::Bstr(name)) if br.left() >= 22 => {
                let slice = br.bytes(22)?;
                let mut inline_tail = [0u8; 22];
                inline_tail.copy_from_slice(slice);
                props.push(RawManagerProp::Control { name, inline_tail });
            }
            (pid, v) => props.push(RawManagerProp::Prop(pid, v)),
        }
    }
    let trailing_body = body[br.p..].to_vec();

    Ok(RawRecipeManager { version, declared_prop_count, props, trailing_body, stream_tail })
}

pub(super) fn serialize_recipe_manager_raw(mgr: &RawRecipeManager) -> Vec<u8> {
    let mut bw = Writer::new();
    bw.u16(mgr.version);
    bw.u16(mgr.declared_prop_count);
    for p in &mgr.props {
        match p {
            RawManagerProp::Prop(pid, val) => write_variant_prop(&mut bw, *pid, val),
            RawManagerProp::Control { name, inline_tail } => {
                write_variant_prop(&mut bw, 0x0C26, &VariantVal::Bstr(name.clone()));
                bw.bytes(inline_tail);
            }
        }
    }
    bw.bytes(&mgr.trailing_body);

    let mut w = Writer::new();
    write_chunk(&mut w, 0x0C1C, &bw.o);
    w.bytes(&mgr.stream_tail);
    w.o
}

#[derive(Debug, Clone)]
struct RawGroupMeta {
    version: u16,
    declared_prop_count: u16,
    props: Vec<(u16, VariantVal)>,
    trailing: Vec<u8>,
}

#[derive(Debug, Clone)]
struct RawRecipesChunk {
    version: u16,
    header_props: Vec<(u16, VariantVal)>,
    items: Vec<Vec<(u16, VariantVal)>>,
    trailing: Vec<u8>,
}

#[derive(Debug, Clone)]
struct RawIngredientsChunk {
    version: u16,
    count_prop_id: u16,
    count_val: VariantVal,
    items: Vec<Vec<(u16, VariantVal)>>,
    trailing: Vec<u8>,
}

#[derive(Debug, Clone)]
enum RawRecipeSubChunk {
    Meta(RawGroupMeta),
    Recipes(RawRecipesChunk),
    Ingredients(RawIngredientsChunk),
    Other { id: u32, body: Vec<u8> },
}

#[derive(Debug, Clone)]
pub(super) struct RawRecipeGroup {
    sub_chunks: Vec<RawRecipeSubChunk>,
    outer_trailing: Vec<u8>,
    stream_tail: Vec<u8>,
}

pub(super) fn parse_recipe_group_raw(stream_name: &str, data: &[u8]) -> Result<RawRecipeGroup, String> {
    let mut r = Reader::new(data);
    let (outer_id, outer_body) = read_chunk(&mut r)?;
    if outer_id != 0x0D34 {
        return Err(format!("{stream_name}: unexpected outer chunk {outer_id:#x}"));
    }
    let stream_tail = data[r.p..].to_vec();

    let mut sub_chunks = Vec::new();
    let mut cr = Reader::new(outer_body);
    while cr.left() >= 12 {
        let (cid, body) = read_chunk(&mut cr)?;
        match cid {
            0x0C80 => {
                let mut br = Reader::new(body);
                let version = br.u16()?;
                let declared_prop_count = br.u16()?;
                let mut props = Vec::with_capacity(declared_prop_count as usize);
                for _ in 0..declared_prop_count {
                    if br.left() < 3 {
                        break;
                    }
                    if br.left() >= 4 && u32::from_le_bytes(br.b[br.p..br.p + 4].try_into().unwrap()) == CHUNK_MAGIC {
                        break;
                    }
                    props.push(read_variant_prop(&mut br)?);
                }
                let trailing = body[br.p..].to_vec();
                sub_chunks.push(RawRecipeSubChunk::Meta(RawGroupMeta { version, declared_prop_count, props, trailing }));
            }
            0x0CB2 => {
                let mut br = Reader::new(body);
                let version = br.u16()?;
                let mut header_props = Vec::with_capacity(2);
                let mut recipe_count = 0usize;
                for _ in 0..2 {
                    let (pid, val) = read_variant_prop(&mut br)?;
                    if let (0x0CB6, VariantVal::I4(v)) = (pid, &val) {
                        recipe_count = *v as usize;
                    }
                    header_props.push((pid, val));
                }
                let mut items = Vec::with_capacity(recipe_count);
                for _ in 0..recipe_count {
                    let item_props = br.u32()? as usize;
                    let mut props = Vec::with_capacity(item_props);
                    for _ in 0..item_props {
                        props.push(read_variant_prop(&mut br)?);
                    }
                    items.push(props);
                }
                let trailing = body[br.p..].to_vec();
                sub_chunks.push(RawRecipeSubChunk::Recipes(RawRecipesChunk { version, header_props, items, trailing }));
            }
            0x0CE4 => {
                let mut br = Reader::new(body);
                let version = br.u16()?;
                let (count_prop_id, count_val) = read_variant_prop(&mut br)?;
                let ing_count = match (count_prop_id, &count_val) {
                    (0x0CE7, VariantVal::I4(v)) => *v as usize,
                    _ => 0,
                };
                let mut items = Vec::with_capacity(ing_count);
                for _ in 0..ing_count {
                    let sub_props = br.u16()? as usize;
                    let mut props = Vec::with_capacity(sub_props);
                    for _ in 0..sub_props {
                        props.push(read_variant_prop(&mut br)?);
                    }
                    items.push(props);
                }
                let trailing = body[br.p..].to_vec();
                sub_chunks.push(RawRecipeSubChunk::Ingredients(RawIngredientsChunk {
                    version,
                    count_prop_id,
                    count_val,
                    items,
                    trailing,
                }));
            }
            other => sub_chunks.push(RawRecipeSubChunk::Other { id: other, body: body.to_vec() }),
        }
    }
    let outer_trailing = outer_body[cr.p..].to_vec();

    Ok(RawRecipeGroup { sub_chunks, outer_trailing, stream_tail })
}

pub(super) fn serialize_recipe_group_raw(grp: &RawRecipeGroup) -> Vec<u8> {
    let mut ow = Writer::new();
    for sc in &grp.sub_chunks {
        match sc {
            RawRecipeSubChunk::Meta(m) => {
                let mut bw = Writer::new();
                bw.u16(m.version);
                bw.u16(m.declared_prop_count);
                for (pid, val) in &m.props {
                    write_variant_prop(&mut bw, *pid, val);
                }
                bw.bytes(&m.trailing);
                write_chunk(&mut ow, 0x0C80, &bw.o);
            }
            RawRecipeSubChunk::Recipes(rc) => {
                let mut bw = Writer::new();
                bw.u16(rc.version);
                for (pid, val) in &rc.header_props {
                    write_variant_prop(&mut bw, *pid, val);
                }
                for item in &rc.items {
                    bw.u32(item.len() as u32);
                    for (pid, val) in item {
                        write_variant_prop(&mut bw, *pid, val);
                    }
                }
                bw.bytes(&rc.trailing);
                write_chunk(&mut ow, 0x0CB2, &bw.o);
            }
            RawRecipeSubChunk::Ingredients(ic) => {
                let mut bw = Writer::new();
                bw.u16(ic.version);
                write_variant_prop(&mut bw, ic.count_prop_id, &ic.count_val);
                for item in &ic.items {
                    bw.u16(item.len() as u16);
                    for (pid, val) in item {
                        write_variant_prop(&mut bw, *pid, val);
                    }
                }
                bw.bytes(&ic.trailing);
                write_chunk(&mut ow, 0x0CE4, &bw.o);
            }
            RawRecipeSubChunk::Other { id, body } => write_chunk(&mut ow, *id, body),
        }
    }
    ow.bytes(&grp.outer_trailing);

    let mut w = Writer::new();
    write_chunk(&mut w, 0x0D34, &ow.o);
    w.bytes(&grp.stream_tail);
    w.o
}

impl RawRecipeGroup {
    fn meta(&self) -> Option<&RawGroupMeta> {
        self.sub_chunks.iter().find_map(|c| match c {
            RawRecipeSubChunk::Meta(m) => Some(m),
            _ => None,
        })
    }

    fn meta_mut(&mut self) -> Option<&mut RawGroupMeta> {
        self.sub_chunks.iter_mut().find_map(|c| match c {
            RawRecipeSubChunk::Meta(m) => Some(m),
            _ => None,
        })
    }

    fn recipes(&self) -> Option<&RawRecipesChunk> {
        self.sub_chunks.iter().find_map(|c| match c {
            RawRecipeSubChunk::Recipes(r) => Some(r),
            _ => None,
        })
    }

    fn recipes_mut(&mut self) -> Option<&mut RawRecipesChunk> {
        self.sub_chunks.iter_mut().find_map(|c| match c {
            RawRecipeSubChunk::Recipes(r) => Some(r),
            _ => None,
        })
    }

    fn group_name(&self) -> Option<&str> {
        self.meta()?.props.iter().find_map(|(pid, val)| match (*pid, val) {
            (0x0C82, VariantVal::Bstr(s)) => Some(s.as_str()),
            _ => None,
        })
    }

    fn ingredient_count(&self) -> usize {
        if let Some(rc) = self.recipes() {
            for (pid, val) in &rc.header_props {
                if let (0x0CB7, VariantVal::I4(n)) = (*pid, val) {
                    return *n as usize;
                }
            }
        }
        self.sub_chunks
            .iter()
            .find_map(|c| match c {
                RawRecipeSubChunk::Ingredients(ic) => Some(ic.items.len()),
                _ => None,
            })
            .unwrap_or(0)
    }
}

fn set_or_add_lang_label(
    lang_table: &mut Option<(String, langdb::LangTable)>,
    existing_id: Option<u32>,
    text: &str,
) -> VijeoResult<u32> {
    let Some((_, table)) = lang_table.as_mut() else {
        return Err(VijeoError::Internal("cannot update recipe label: target has no LangManagerData".into()));
    };
    if let Some(lid) = existing_id {
        if table.has(lid) {
            table.set(lid, text).map_err(VijeoError::Internal)?;
            return Ok(lid);
        }
    }
    table.add(text).map_err(VijeoError::Internal)
}

/// Standard trailing bytes (`END_MARK` 0x1CED50DA + 0x00) for Vijeo 6.3 recipe streams.
const DEFAULT_STREAM_TAIL: [u8; 5] = [0xDA, 0x50, 0xED, 0x1C, 0x00];

/// Default nested `0x0C4E` trailing body for `RecipeGroupManager` (46 bytes, group count = 0 at offset 38..42).
const DEFAULT_MANAGER_TRAILING_BODY: [u8; 46] = [
    0xEF, 0xEF, 0xEF, 0xEF, 0x4E, 0x0C, 0x00, 0x00, 0x22, 0x00, 0x00, 0x00, 0x06, 0x00, 0x4F, 0x0C,
    0x03, 0x19, 0x00, 0x00, 0x00, 0xFF, 0x9A, 0xA1, 0xA8, 0x03, 0x57, 0x70, 0x41, 0x85, 0xA6, 0x32,
    0x44, 0x57, 0xAA, 0x04, 0xFE, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Default nested `0x0A28` trailing chunk for `0x0C80` recipe group metadata (16 bytes).
const DEFAULT_META_TRAILING: [u8; 16] = [
    0xEF, 0xEF, 0xEF, 0xEF, 0x28, 0x0A, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
];

/// Default 22-byte inline tail for a standard (non-parison) `0x0C26` `RecipeControl` entry in `RecipeGroupManager`
/// (copied verbatim from `_RecipeControlDefault` in `cosas.SwxCF`: `is_parison = 0`, `control_index = 0`).
const DEFAULT_RECIPE_CONTROL_TAIL: [u8; 22] = [
    2, 2, 0, 1, 0, 3, 0, 0, 0, 0, 3, 0, 0, 0, 0, 1, 0, 3, 0, 0, 0, 0,
];

fn ensure_default_recipe_control(
    mgr: &mut RawRecipeManager,
    tagdb: &mut Option<TagDb>,
    tagdb_dirty: &mut bool,
    target_index: usize,
    warnings: &mut Vec<String>,
) -> VijeoResult<bool> {
    let has_control = mgr.props.iter().any(|p| matches!(p, RawManagerProp::Control { .. }));
    if has_control {
        return Ok(false);
    }

    let Some(db) = tagdb.as_mut() else {
        warnings.push("target has no TagDatabase; skipped creating default _RecipeControlDefault".into());
        return Ok(false);
    };

    let ctrl_var_id = if let Some(existing) = db.vars.iter().find(|v| v.name.eq_ignore_ascii_case("_RecipeControlDefault")) {
        existing.id
    } else {
        // Ensure a structure type with the 8 standard Vijeo 6.3 RecipeControl fields exists.
        let type_name = if let Some(t) = db.types.iter().find(|t| {
            t.members.iter().any(|(_, m, _)| m == "RecipeNumber")
                && t.members.iter().any(|(_, m, _)| m == "RecipeGroupNumber")
                && t.members.iter().any(|(_, m, _)| m == "Operation")
        }) {
            t.name.clone()
        } else {
            let name = "RecipeControlType".to_owned();
            let members = [
                MemberSpec { name: "AccessRight".into(), data_type: "DINT".into(), string_bytes: None },
                MemberSpec { name: "Error".into(), data_type: "DINT".into(), string_bytes: None },
                MemberSpec { name: "RecipeNumber".into(), data_type: "DINT".into(), string_bytes: None },
                MemberSpec { name: "RecipeGroupNumber".into(), data_type: "DINT".into(), string_bytes: None },
                MemberSpec { name: "Operation".into(), data_type: "DINT".into(), string_bytes: None },
                MemberSpec { name: "OperationsLock".into(), data_type: "DINT".into(), string_bytes: None },
                MemberSpec { name: "Status".into(), data_type: "DINT".into(), string_bytes: None },
                MemberSpec { name: "RecipeLabel".into(), data_type: "STRING".into(), string_bytes: Some(32) },
            ];
            db.add_data_type(&name, &members).map_err(VijeoError::Internal)?;
            *tagdb_dirty = true;
            name
        };

        db.add_structure_variable(
            "_RecipeControlDefault",
            &type_name,
            &TagSettings::default(),
            &BTreeMap::new(),
        )
        .map_err(VijeoError::Internal)?;
        *tagdb_dirty = true;
        db.vars
            .iter()
            .find(|v| v.name.eq_ignore_ascii_case("_RecipeControlDefault"))
            .ok_or_else(|| VijeoError::Internal("newly created _RecipeControlDefault not found in TagDatabase".into()))?
            .id
    };

    let ctrl_id_str = format!("({}){ctrl_var_id}", target_index + 1);
    let insert_pos = mgr
        .props
        .iter()
        .position(|p| matches!(p, RawManagerProp::Prop(0x0C25, _)))
        .unwrap_or(mgr.props.len());
    mgr.props.insert(insert_pos, RawManagerProp::Prop(0x0C23, VariantVal::I2(1)));
    mgr.props.insert(
        insert_pos + 1,
        RawManagerProp::Control {
            name: ctrl_id_str,
            inline_tail: DEFAULT_RECIPE_CONTROL_TAIL,
        },
    );
    mgr.declared_prop_count = mgr.props.len() as u16;
    Ok(true)
}

fn default_recipe_manager() -> RawRecipeManager {
    RawRecipeManager {
        version: 6,
        declared_prop_count: 2,
        props: vec![
            RawManagerProp::Prop(0x0C1E, VariantVal::I4(4)),
            RawManagerProp::Prop(0x0C25, VariantVal::I2(1)),
        ],
        trailing_body: DEFAULT_MANAGER_TRAILING_BODY.to_vec(),
        stream_tail: DEFAULT_STREAM_TAIL.to_vec(),
    }
}

fn resolve_or_default_recipe_storage(cfb: &Cfb, target_index: usize) -> VijeoResult<(String, bool)> {
    if let Some(existing) = find_target_storage(cfb, target_index, "/RecipeGroups")? {
        return Ok((existing, true));
    }
    let base = target_base(cfb, target_index)?;
    let comp_prefix = format!("{base}/Component ");
    let comp = cfb
        .walk_storage(&base)
        .ok()
        .and_then(|entries| {
            entries
                .filter(|e| e.is_storage())
                .map(|e| e.path().to_string_lossy().replace('\\', "/"))
                .find(|p| p.starts_with(&comp_prefix) && p[comp_prefix.len()..].chars().all(|c| c.is_ascii_digit()))
        })
        .unwrap_or_else(|| format!("{base}/Component 1"));
    Ok((format!("{comp}/RecipeGroups"), false))
}

fn register_group_in_manager(mgr: &mut RawRecipeManager, stream_name: String, new_group_id: u32, new_group_count: usize) {
    // 1. Update or insert 0x0C1F (max group ID).
    if let Some(RawManagerProp::Prop(_, val)) = mgr.props.iter_mut().find(|p| matches!(p, RawManagerProp::Prop(0x0C1F, _))) {
        *val = VariantVal::I4(new_group_id);
    } else {
        let pos = mgr
            .props
            .iter()
            .position(|p| matches!(p, RawManagerProp::Prop(0x0C1E, _)))
            .map(|i| i + 1)
            .unwrap_or(0);
        mgr.props.insert(pos, RawManagerProp::Prop(0x0C1F, VariantVal::I4(new_group_id)));
    }

    // 2. Update or insert 0x0C20 (group count as I2).
    if let Some(RawManagerProp::Prop(_, val)) = mgr.props.iter_mut().find(|p| matches!(p, RawManagerProp::Prop(0x0C20, _))) {
        *val = VariantVal::I2(new_group_count as u16);
    } else {
        let pos = mgr
            .props
            .iter()
            .position(|p| matches!(p, RawManagerProp::Prop(0x0C1F, _)))
            .map(|i| i + 1)
            .unwrap_or(0);
        mgr.props.insert(pos, RawManagerProp::Prop(0x0C20, VariantVal::I2(new_group_count as u16)));
    }

    // 3. Append 0x0C21 stream name right after the last 0x0C21 (or right after 0x0C20).
    let insert_pos = mgr
        .props
        .iter()
        .rposition(|p| matches!(p, RawManagerProp::Prop(0x0C21, _)))
        .or_else(|| mgr.props.iter().position(|p| matches!(p, RawManagerProp::Prop(0x0C20, _))))
        .map(|i| i + 1)
        .unwrap_or(mgr.props.len());
    mgr.props.insert(insert_pos, RawManagerProp::Prop(0x0C21, VariantVal::Bstr(stream_name)));
    mgr.declared_prop_count = mgr.props.len() as u16;

    // 4. Update the u32 group count inside the nested 0x0C4E trailing chunk if present.
    if mgr.trailing_body.len() == 46
        && mgr.trailing_body[0..4] == CHUNK_MAGIC.to_le_bytes()
        && mgr.trailing_body[4..8] == 0x0C4Eu32.to_le_bytes()
    {
        mgr.trailing_body[38..42].copy_from_slice(&(new_group_count as u32).to_le_bytes());
    }
}

fn build_new_recipe_group(
    name: &str,
    group_id: u32,
    group_label_id: u32,
    ingredients_spec: &[(u32, Option<String>)],
) -> RawRecipeGroup {
    let meta = RawGroupMeta {
        version: 4,
        declared_prop_count: 6,
        props: vec![
            (0x0C87, VariantVal::I4(1)),
            (0x0C82, VariantVal::Bstr(name.to_owned())),
            (0x0C83, VariantVal::I4(group_id)),
            (0x0C86, VariantVal::I4(group_label_id)),
            (0x0C88, VariantVal::I4(0)),
            (0x0C8A, VariantVal::I4(group_id)),
        ],
        trailing: DEFAULT_META_TRAILING.to_vec(),
    };
    let recipes = RawRecipesChunk {
        version: 4,
        header_props: vec![
            (0x0CB6, VariantVal::I4(0)),
            (0x0CB7, VariantVal::I4(ingredients_spec.len() as u32)),
        ],
        items: Vec::new(),
        trailing: Vec::new(),
    };
    let ingredients = RawIngredientsChunk {
        version: 4,
        count_prop_id: 0x0CE7,
        count_val: VariantVal::I4(ingredients_spec.len() as u32),
        items: ingredients_spec
            .iter()
            .map(|(lid, var_id_str)| {
                let mut props = Vec::with_capacity(if var_id_str.is_some() { 3 } else { 1 });
                if let Some(vid) = var_id_str {
                    props.push((0x0CE8, VariantVal::Bstr(vid.clone())));
                    props.push((0x0CE9, VariantVal::Bstr(vid.clone())));
                }
                props.push((0x0CEA, VariantVal::I4(*lid)));
                props
            })
            .collect(),
        trailing: Vec::new(),
    };
    RawRecipeGroup {
        sub_chunks: vec![
            RawRecipeSubChunk::Meta(meta),
            RawRecipeSubChunk::Recipes(recipes),
            RawRecipeSubChunk::Ingredients(ingredients),
        ],
        outer_trailing: Vec::new(),
        stream_tail: DEFAULT_STREAM_TAIL.to_vec(),
    }
}

fn next_unique_stream_name(existing_streams: &[String]) -> String {
    let mut n = 0usize;
    loop {
        let candidate = format!("UniqueName{n}");
        if !existing_streams.iter().any(|s| s == &candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Creates a new recipe group with the given ingredients in `target_index`, returning its allocated
/// stream name (e.g. `"UniqueName0"`).
///
/// Works both when `RecipeGroups/RecipeGroupManager` already exists (empty or populated) and when
/// the target has no `RecipeGroups` storage yet.
#[allow(dead_code)] // Re-exported via `subsystems/mod.rs` when wired into offline_ops.
pub fn add_recipe_group(
    cfb: &mut Cfb,
    target_index: usize,
    name: &str,
    label: Option<&str>,
    ingredients: &[NewRecipeIngredient],
) -> VijeoResult<String> {
    let op = RecipeEditOp::AddGroup {
        name: name.to_owned(),
        label: label.map(str::to_owned),
        ingredients: ingredients.to_vec(),
    };
    edit_recipes_offline(cfb, target_index, &[op], false)?;
    let report = read_recipes(cfb, target_index)?;
    report
        .groups
        .into_iter()
        .find(|g| g.name == name.trim())
        .map(|g| g.stream_name)
        .ok_or_else(|| VijeoError::Internal(format!("newly created recipe group '{name}' not found on readback")))
}

/// Applies offline CRUD operations to Recipes (`RecipeGroupManager` + `UniqueName*` + `LangManagerData`)
/// for `target_index`.
///
/// Verifies byte-exact roundtrip of `RecipeGroupManager` and every `UniqueName*` stream before applying
/// any edits. When `dry_run` is `true`, validates and computes all changes without writing to `cfb`.
pub fn edit_recipes_offline(
    cfb: &mut CompoundFile<Cursor<Vec<u8>>>,
    target_index: usize,
    ops: &[RecipeEditOp],
    dry_run: bool,
) -> VijeoResult<RecipeEditOutcome> {
    let has_add_group = ops.iter().any(|op| matches!(op, RecipeEditOp::AddGroup { .. }));
    let (storage_path, storage_existed) = if has_add_group {
        resolve_or_default_recipe_storage(cfb, target_index)?
    } else {
        let p = find_target_storage(cfb, target_index, "/RecipeGroups")?
            .ok_or_else(|| VijeoError::Internal(format!("target {target_index} has no RecipeGroups storage")))?;
        (p, true)
    };
    let mgr_path = format!("{storage_path}/RecipeGroupManager");
    let (mut raw_mgr, mut mgr_dirty) = match swx::stream(cfb, &mgr_path) {
        Some(mgr_bytes) => {
            let parsed = parse_recipe_manager_raw(&mgr_bytes).map_err(VijeoError::Internal)?;
            if serialize_recipe_manager_raw(&parsed) != mgr_bytes {
                return Err(VijeoError::Internal("RecipeGroupManager failed byte-exact roundtrip verification".into()));
            }
            (parsed, false)
        }
        None if has_add_group => (default_recipe_manager(), true),
        None => return Err(VijeoError::Internal(format!("missing {mgr_path}"))),
    };

    let group_streams: Vec<String> = raw_mgr
        .props
        .iter()
        .filter_map(|p| match p {
            RawManagerProp::Prop(0x0C21, VariantVal::Bstr(s)) => Some(s.clone()),
            _ => None,
        })
        .collect();

    struct LoadedGroup {
        stream_name: String,
        stream_path: String,
        raw: RawRecipeGroup,
        dirty: bool,
    }

    let mut groups: Vec<LoadedGroup> = Vec::with_capacity(group_streams.len());
    for sname in group_streams {
        let spath = format!("{storage_path}/{sname}");
        let bytes = swx::stream(cfb, &spath)
            .ok_or_else(|| VijeoError::Internal(format!("missing recipe group stream {spath}")))?;
        let raw = parse_recipe_group_raw(&sname, &bytes).map_err(VijeoError::Internal)?;
        if serialize_recipe_group_raw(&raw) != bytes {
            return Err(VijeoError::Internal(format!(
                "recipe group stream '{sname}' failed byte-exact roundtrip verification"
            )));
        }
        groups.push(LoadedGroup { stream_name: sname, stream_path: spath, raw, dirty: false });
    }

    let mut lang_table: Option<(String, langdb::LangTable)> = match langdb::load(cfb, target_index) {
        Some((p, Ok(t))) => Some((p, t)),
        Some((_, Err(e))) => return Err(VijeoError::Internal(format!("failed to load LangManagerData: {e}"))),
        None => None,
    };
    let mut lang_dirty = false;

    let mut tagdb: Option<TagDb> = if has_add_group {
        match (swx::stream(cfb, "/Services/TagDatabase"), swx::stream(cfb, "/Services/NameServer")) {
            (Some(tag_bytes), Some(ns_bytes)) => {
                let mut db = tagdb::TagDb::parse(tag_bytes, ns_bytes)?;
                db.select(target_index)?;
                Some(db)
            }
            _ => None,
        }
    } else {
        None
    };
    let mut tagdb_dirty = false;

    let mut outcome = RecipeEditOutcome { changes: Vec::new(), warnings: Vec::new() };

    let find_group_idx = |groups: &[LoadedGroup], target: &str| -> VijeoResult<usize> {
        groups
            .iter()
            .position(|g| g.raw.group_name() == Some(target))
            .or_else(|| groups.iter().position(|g| g.stream_name == target))
            .ok_or_else(|| VijeoError::Internal(format!("recipe group '{target}' not found")))
    };

    for op in ops {
        match op {
            RecipeEditOp::AddGroup { name, label, ingredients } => {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    return Err(VijeoError::invalid("name", "recipe group name cannot be empty"));
                }
                if groups.iter().any(|g| g.raw.group_name() == Some(trimmed)) {
                    return Err(VijeoError::invalid("name", format!("recipe group '{trimmed}' already exists")));
                }

                let max_group_id_in_groups = groups
                    .iter()
                    .filter_map(|g| {
                        g.raw.meta()?.props.iter().find_map(|(pid, val)| match (*pid, val) {
                            (0x0C83, VariantVal::I4(id)) => Some(*id),
                            _ => None,
                        })
                    })
                    .max()
                    .unwrap_or(0);
                let max_group_id_in_mgr = raw_mgr
                    .props
                    .iter()
                    .find_map(|p| match p {
                        RawManagerProp::Prop(0x0C1F, VariantVal::I4(id)) => Some(*id),
                        _ => None,
                    })
                    .unwrap_or(0);
                let new_group_id = max_group_id_in_groups.max(max_group_id_in_mgr).saturating_add(1);

                let existing_names: Vec<String> = groups.iter().map(|g| g.stream_name.clone()).collect();
                let stream_name = next_unique_stream_name(&existing_names);
                let stream_path = format!("{storage_path}/{stream_name}");

                let group_label_text = label.as_deref().unwrap_or(trimmed);
                let group_label_id = if lang_table.is_some() {
                    lang_dirty = true;
                    set_or_add_lang_label(&mut lang_table, None, group_label_text)?
                } else if label.is_some() {
                    return Err(VijeoError::Internal("cannot set recipe group label: target has no LangManagerData".into()));
                } else {
                    outcome.warnings.push(format!(
                        "recipe group '{trimmed}' added without LangManagerData; label LangID set to 0"
                    ));
                    0
                };

                let mut ing_specs: Vec<(u32, Option<String>)> = Vec::with_capacity(ingredients.len());
                for ing in ingredients {
                    let lid = if lang_table.is_some() {
                        lang_dirty = true;
                        set_or_add_lang_label(&mut lang_table, None, &ing.label)?
                    } else {
                        0
                    };
                    let var_id_str = if let Some(var_name) = ing.variable.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        let db = tagdb.as_ref().ok_or_else(|| {
                            VijeoError::Internal(format!(
                                "cannot bind ingredient variable '{var_name}': target has no TagDatabase"
                            ))
                        })?;
                        let var = db.find_var(var_name).ok_or_else(|| {
                            let hint = format_suggestions(var_name, db.vars.iter().filter(|v| !v.system).map(|v| v.name.as_str()));
                            VijeoError::invalid(
                                "ingredients",
                                format!("no existe la variable «{var_name}» para el ingrediente «{}»{hint}", ing.label),
                            )
                        })?;
                        Some(format!("({}){}", target_index + 1, var.id))
                    } else {
                        None
                    };
                    ing_specs.push((lid, var_id_str));
                }

                let raw_group = build_new_recipe_group(trimmed, new_group_id, group_label_id, &ing_specs);
                groups.push(LoadedGroup { stream_name: stream_name.clone(), stream_path, raw: raw_group, dirty: true });
                register_group_in_manager(&mut raw_mgr, stream_name.clone(), new_group_id, groups.len());
                let added_ctrl = ensure_default_recipe_control(
                    &mut raw_mgr,
                    &mut tagdb,
                    &mut tagdb_dirty,
                    target_index,
                    &mut outcome.warnings,
                )?;
                mgr_dirty = true;

                let ctrl_note = if added_ctrl { ", created default _RecipeControlDefault" } else { "" };
                outcome.changes.push(format!(
                    "created recipe group '{trimmed}' (id={new_group_id}, stream={stream_name}, {} ingredient(s){ctrl_note})",
                    ingredients.len()
                ));
            }
            RecipeEditOp::AddRecipe { group, name, label, values } => {
                if name.is_empty() {
                    return Err(VijeoError::Internal("recipe name cannot be empty".into()));
                }
                let gidx = find_group_idx(&groups, group)?;
                let grp = &mut groups[gidx];
                let ing_count = grp.raw.ingredient_count();

                if values.len() > ing_count {
                    return Err(VijeoError::Internal(format!(
                        "recipe '{name}' in group '{group}' has {} values, but group has only {ing_count} ingredients",
                        values.len()
                    )));
                }
                let mut padded_values = values.clone();
                if padded_values.len() < ing_count {
                    outcome.warnings.push(format!(
                        "recipe '{name}' in group '{group}': padded {} values to {ing_count} ingredients with empty strings",
                        padded_values.len()
                    ));
                    padded_values.resize(ing_count, String::new());
                }

                let rc = grp
                    .raw
                    .recipes()
                    .ok_or_else(|| VijeoError::Internal(format!("group '{group}' has no 0x0CB2 recipes chunk")))?;
                let dup = rc.items.iter().any(|item| {
                    item.iter().any(|(pid, val)| matches!((*pid, val), (0x0CB3, VariantVal::Bstr(s)) if s == name))
                });
                if dup {
                    return Err(VijeoError::Internal(format!("recipe '{name}' already exists in group '{group}'")));
                }

                let max_existing_id = rc
                    .items
                    .iter()
                    .filter_map(|item| {
                        item.iter().find_map(|(pid, val)| match (*pid, val) {
                            (0x0CB4, VariantVal::I4(id)) => Some(*id),
                            _ => None,
                        })
                    })
                    .max()
                    .unwrap_or(0);
                let meta_last_id = grp
                    .raw
                    .meta()
                    .and_then(|m| {
                        m.props.iter().find_map(|(pid, val)| match (*pid, val) {
                            (0x0C88, VariantVal::I4(id)) => Some(*id),
                            _ => None,
                        })
                    })
                    .unwrap_or(0);
                let new_id = max_existing_id.max(meta_last_id).saturating_add(1);

                let label_text = label.as_deref().unwrap_or(name.as_str());
                let label_id = if lang_table.is_some() {
                    lang_dirty = true;
                    set_or_add_lang_label(&mut lang_table, None, label_text)?
                } else if label.is_some() {
                    return Err(VijeoError::Internal("cannot set recipe label: target has no LangManagerData".into()));
                } else {
                    outcome.warnings.push(format!(
                        "recipe '{name}' added without LangManagerData; label LangID set to 0"
                    ));
                    0
                };

                let mut item = Vec::with_capacity(3 + padded_values.len());
                item.push((0x0CB3, VariantVal::Bstr(name.clone())));
                item.push((0x0CB4, VariantVal::I4(new_id)));
                item.push((0x0CB9, VariantVal::I4(label_id)));
                for v in padded_values {
                    item.push((0x0CB5, VariantVal::Bstr(v)));
                }

                if let Some(m) = grp.raw.meta_mut() {
                    for (pid, val) in &mut m.props {
                        if *pid == 0x0C88 {
                            *val = VariantVal::I4(new_id);
                        }
                    }
                }
                let rc_mut = grp.raw.recipes_mut().unwrap();
                rc_mut.items.push(item);
                let new_count = rc_mut.items.len() as u32;
                for (pid, val) in &mut rc_mut.header_props {
                    if *pid == 0x0CB6 {
                        *val = VariantVal::I4(new_count);
                    }
                }

                grp.dirty = true;
                outcome.changes.push(format!("added recipe '{name}' (id={new_id}) to group '{group}'"));
            }
            RecipeEditOp::SetRecipe { group, name, label, values } => {
                let gidx = find_group_idx(&groups, group)?;
                let grp = &mut groups[gidx];
                let ing_count = grp.raw.ingredient_count();

                let padded_values = if let Some(vals) = values {
                    if vals.len() > ing_count {
                        return Err(VijeoError::Internal(format!(
                            "recipe '{name}' in group '{group}' has {} values, but group has only {ing_count} ingredients",
                            vals.len()
                        )));
                    }
                    let mut pv = vals.clone();
                    if pv.len() < ing_count {
                        outcome.warnings.push(format!(
                            "recipe '{name}' in group '{group}': padded {} values to {ing_count} ingredients with empty strings",
                            pv.len()
                        ));
                        pv.resize(ing_count, String::new());
                    }
                    Some(pv)
                } else {
                    None
                };

                let rc_mut = grp
                    .raw
                    .recipes_mut()
                    .ok_or_else(|| VijeoError::Internal(format!("group '{group}' has no 0x0CB2 recipes chunk")))?;
                let item = rc_mut
                    .items
                    .iter_mut()
                    .find(|item| {
                        item.iter().any(|(pid, val)| matches!((*pid, val), (0x0CB3, VariantVal::Bstr(s)) if s == name))
                    })
                    .ok_or_else(|| VijeoError::Internal(format!("recipe '{name}' not found in group '{group}'")))?;

                if let Some(new_label) = label {
                    let existing_lid = item.iter().find_map(|(pid, val)| match (*pid, val) {
                        (0x0CB9, VariantVal::I4(id)) => Some(*id),
                        _ => None,
                    });
                    let lid = set_or_add_lang_label(&mut lang_table, existing_lid, new_label)?;
                    lang_dirty = true;
                    if let Some((_, val)) = item.iter_mut().find(|(pid, _)| *pid == 0x0CB9) {
                        *val = VariantVal::I4(lid);
                    } else {
                        item.push((0x0CB9, VariantVal::I4(lid)));
                    }
                }

                if let Some(pv) = padded_values {
                    item.retain(|(pid, _)| *pid != 0x0CB5);
                    for v in pv {
                        item.push((0x0CB5, VariantVal::Bstr(v)));
                    }
                }

                grp.dirty = true;
                outcome.changes.push(format!("updated recipe '{name}' in group '{group}'"));
            }
            RecipeEditOp::DeleteRecipe { group, name } => {
                let gidx = find_group_idx(&groups, group)?;
                let grp = &mut groups[gidx];
                let rc_mut = grp
                    .raw
                    .recipes_mut()
                    .ok_or_else(|| VijeoError::Internal(format!("group '{group}' has no 0x0CB2 recipes chunk")))?;
                let pos = rc_mut
                    .items
                    .iter()
                    .position(|item| {
                        item.iter().any(|(pid, val)| matches!((*pid, val), (0x0CB3, VariantVal::Bstr(s)) if s == name))
                    })
                    .ok_or_else(|| VijeoError::Internal(format!("recipe '{name}' not found in group '{group}'")))?;
                rc_mut.items.remove(pos);
                let new_count = rc_mut.items.len() as u32;
                for (pid, val) in &mut rc_mut.header_props {
                    if *pid == 0x0CB6 {
                        *val = VariantVal::I4(new_count);
                    }
                }
                grp.dirty = true;
                outcome.changes.push(format!("deleted recipe '{name}' from group '{group}'"));
            }
            RecipeEditOp::RenameGroup { group, new_name, label } => {
                if new_name.is_empty() {
                    return Err(VijeoError::Internal("new group name cannot be empty".into()));
                }
                let gidx = find_group_idx(&groups, group)?;
                if groups
                    .iter()
                    .enumerate()
                    .any(|(i, g)| i != gidx && g.raw.group_name() == Some(new_name.as_str()))
                {
                    return Err(VijeoError::Internal(format!("recipe group '{new_name}' already exists")));
                }

                let grp = &mut groups[gidx];
                let meta = grp
                    .raw
                    .meta_mut()
                    .ok_or_else(|| VijeoError::Internal(format!("group '{group}' has no 0x0C80 metadata chunk")))?;
                if let Some((_, val)) = meta.props.iter_mut().find(|(pid, _)| *pid == 0x0C82) {
                    *val = VariantVal::Bstr(new_name.clone());
                } else {
                    meta.props.push((0x0C82, VariantVal::Bstr(new_name.clone())));
                    meta.declared_prop_count = meta.props.len() as u16;
                }

                if let Some(new_label) = label {
                    let existing_lid = meta.props.iter().find_map(|(pid, val)| match (*pid, val) {
                        (0x0C86, VariantVal::I4(id)) => Some(*id),
                        _ => None,
                    });
                    let lid = set_or_add_lang_label(&mut lang_table, existing_lid, new_label)?;
                    lang_dirty = true;
                    if let Some((_, val)) = meta.props.iter_mut().find(|(pid, _)| *pid == 0x0C86) {
                        *val = VariantVal::I4(lid);
                    } else {
                        meta.props.push((0x0C86, VariantVal::I4(lid)));
                        meta.declared_prop_count = meta.props.len() as u16;
                    }
                }

                grp.dirty = true;
                outcome.changes.push(format!("renamed recipe group '{group}' to '{new_name}'"));
            }
        }
    }

    if !dry_run {
        if !storage_existed && (mgr_dirty || groups.iter().any(|g| g.dirty)) {
            cfb.create_storage_all(&storage_path)
                .map_err(|e| VijeoError::Internal(format!("cannot create {storage_path}: {e}")))?;
        }
        for grp in &groups {
            if grp.dirty {
                let encoded = serialize_recipe_group_raw(&grp.raw);
                swx::write_stream(cfb, &grp.stream_path, &encoded)?;
            }
        }
        if mgr_dirty {
            let encoded_mgr = serialize_recipe_manager_raw(&raw_mgr);
            swx::write_stream(cfb, &mgr_path, &encoded_mgr)?;
        }
        if lang_dirty {
            if let Some((lang_path, table)) = &lang_table {
                swx::write_stream(cfb, lang_path, &table.b)?;
            }
        }
        if tagdb_dirty {
            if let Some(db) = tagdb {
                let (tagdb_bytes, ns_bytes) = db.into_streams();
                swx::write_stream(cfb, "/Services/TagDatabase", &tagdb_bytes)?;
                swx::write_stream(cfb, "/Services/NameServer", &ns_bytes)?;
            }
        }
    }

    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn corpus(rel: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus").join(rel)
    }

    #[test]
    fn add_recipe_group_on_empty_target_and_add_recipe() {
        let p = corpus("McpAlarmas.vdz");
        if !p.exists() {
            return;
        }
        let mut cfb = swx::open_vdz(&p).expect("open McpAlarmas.vdz");
        let initial = read_recipes(&mut cfb, 0).unwrap();
        assert!(initial.groups.is_empty());
        assert!(initial.controls.is_empty());

        // Pick a real non-system variable from McpAlarmas.vdz to bind to an ingredient.
        let (first_var_name, first_var_id) = {
            let tag = swx::stream(&mut cfb, "/Services/TagDatabase").unwrap();
            let ns = swx::stream(&mut cfb, "/Services/NameServer").unwrap();
            let db = TagDb::parse(tag, ns).unwrap();
            let v = db.vars.iter().find(|v| !v.system).expect("non-system var in McpAlarmas");
            (v.name.clone(), v.id)
        };

        // Unknown variable is rejected with a clean InvalidArgument error.
        let bad_ing = vec![NewRecipeIngredient {
            label: "Bad".into(),
            variable: Some("NoSuchVarXYZ".into()),
        }];
        assert!(add_recipe_group(&mut cfb, 0, "BadGroup", None, &bad_ing).is_err());

        let ings = vec![
            NewRecipeIngredient { label: "Temp_SP".into(), variable: Some(first_var_name.clone()) },
            NewRecipeIngredient { label: "Speed_SP".into(), variable: None },
            NewRecipeIngredient { label: "Pressure_SP".into(), variable: None },
        ];
        let stream_name = add_recipe_group(&mut cfb, 0, "BatchMix", Some("Mezcla Lote"), &ings).unwrap();
        assert_eq!(stream_name, "UniqueName0");

        let report = read_recipes(&mut cfb, 0).unwrap();
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.controls.len(), 1, "should auto-create default RecipeControl");
        assert!(!report.controls[0].is_parison);
        assert_eq!(report.controls[0].control_index, 0);

        // Verify _RecipeControlDefault exists in TagDatabase and matches the control IDString.
        {
            let tag = swx::stream(&mut cfb, "/Services/TagDatabase").unwrap();
            let ns = swx::stream(&mut cfb, "/Services/NameServer").unwrap();
            let db = TagDb::parse(tag, ns).unwrap();
            let ctrl_var = db
                .vars
                .iter()
                .find(|v| v.name.eq_ignore_ascii_case("_RecipeControlDefault"))
                .expect("_RecipeControlDefault in TagDb");
            assert_eq!(report.controls[0].name, format!("(1){}", ctrl_var.id));
        }

        let grp = &report.groups[0];
        assert_eq!(grp.stream_name, "UniqueName0");
        assert_eq!(grp.id, 1);
        assert_eq!(grp.name, "BatchMix");
        assert_eq!(grp.label.as_deref(), Some("Mezcla Lote"));
        assert!(!grp.is_parison);
        assert_eq!(grp.ingredients.len(), 3);
        assert_eq!(grp.ingredients[0].label.as_deref(), Some("Temp_SP"));
        assert_eq!(grp.ingredients[1].label.as_deref(), Some("Speed_SP"));
        assert_eq!(grp.ingredients[2].label.as_deref(), Some("Pressure_SP"));
        assert!(grp.recipes.is_empty());

        // Verify byte-exact roundtrip on both manager and new group stream, plus 0x0CE9 binding.
        let storage = find_target_storage(&cfb, 0, "/RecipeGroups").unwrap().unwrap();
        let mgr_bytes = swx::stream(&mut cfb, &format!("{storage}/RecipeGroupManager")).unwrap();
        let raw_mgr = parse_recipe_manager_raw(&mgr_bytes).unwrap();
        assert_eq!(serialize_recipe_manager_raw(&raw_mgr), mgr_bytes);

        let grp_bytes = swx::stream(&mut cfb, &format!("{storage}/{stream_name}")).unwrap();
        let raw_grp = parse_recipe_group_raw(&stream_name, &grp_bytes).unwrap();
        assert_eq!(serialize_recipe_group_raw(&raw_grp), grp_bytes);
        let ing_chunk = raw_grp.sub_chunks.iter().find_map(|c| match c {
            RawRecipeSubChunk::Ingredients(ic) => Some(ic),
            _ => None,
        }).expect("0x0CE4 ingredients chunk");
        let expected_id_str = format!("(1){first_var_id}");
        assert!(
            ing_chunk.items[0].iter().any(|(pid, val)| matches!((*pid, val), (0x0CE8, VariantVal::Bstr(s)) if s == &expected_id_str)),
            "ingredient 0 should have 0x0CE8 binding {expected_id_str}, got {:?}",
            ing_chunk.items[0]
        );
        assert!(
            ing_chunk.items[0].iter().any(|(pid, val)| matches!((*pid, val), (0x0CE9, VariantVal::Bstr(s)) if s == &expected_id_str)),
            "ingredient 0 should have 0x0CE9 binding {expected_id_str}, got {:?}",
            ing_chunk.items[0]
        );

        // Add a recipe to the newly created group via edit_recipes_offline.
        let out = edit_recipes_offline(
            &mut cfb,
            0,
            &[RecipeEditOp::AddRecipe {
                group: "BatchMix".into(),
                name: "FormulaA".into(),
                label: Some("Fórmula A".into()),
                values: vec!["75".into(), "1200".into(), "2.5".into()],
            }],
            false,
        )
        .unwrap();
        assert_eq!(out.changes.len(), 1);
        assert!(out.warnings.is_empty());

        let report2 = read_recipes(&mut cfb, 0).unwrap();
        assert_eq!(report2.groups[0].recipes.len(), 1);
        let r = &report2.groups[0].recipes[0];
        assert_eq!(r.name, "FormulaA");
        assert_eq!(r.id, 1);
        assert_eq!(r.label.as_deref(), Some("Fórmula A"));
        assert_eq!(r.values, vec!["75", "1200", "2.5"]);
    }

    #[test]
    fn add_recipe_group_creates_missing_storage_and_manager_from_scratch() {
        let p = corpus("McpAlarmas.vdz");
        if !p.exists() {
            return;
        }
        let mut cfb = swx::open_vdz(&p).expect("open McpAlarmas.vdz");
        // Remove the existing RecipeGroups storage completely to test creation from scratch.
        let storage = find_target_storage(&cfb, 0, "/RecipeGroups").unwrap().unwrap();
        cfb.remove_storage_all(&storage).expect("remove RecipeGroups");
        assert!(find_target_storage(&cfb, 0, "/RecipeGroups").unwrap().is_none());

        let ings = vec![NewRecipeIngredient { label: "Ing1".into(), variable: None }];
        let sname = add_recipe_group(&mut cfb, 0, "FromScratch", None, &ings).unwrap();
        assert_eq!(sname, "UniqueName0");

        let report = read_recipes(&mut cfb, 0).unwrap();
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.controls.len(), 1);
        assert_eq!(report.groups[0].name, "FromScratch");
        assert_eq!(report.groups[0].label.as_deref(), Some("FromScratch"));
        assert_eq!(report.groups[0].ingredients.len(), 1);
        assert_eq!(report.groups[0].ingredients[0].label.as_deref(), Some("Ing1"));
    }

    #[test]
    fn add_recipe_group_on_target_with_existing_recipes_and_validation() {
        let p = corpus("cosas/cosas.SwxCF");
        if !p.exists() {
            return;
        }
        let mut cfb = swx::open_swx(&p).expect("open cosas.SwxCF");
        assert_eq!(read_recipes(&mut cfb, 0).unwrap().groups.len(), 3);

        // Rejects empty name and duplicate name.
        assert!(add_recipe_group(&mut cfb, 0, "  ", None, &[]).is_err());
        assert!(add_recipe_group(&mut cfb, 0, "RecipeGroup1", None, &[]).is_err());

        // Dry-run does not mutate.
        let dry = edit_recipes_offline(
            &mut cfb,
            0,
            &[RecipeEditOp::AddGroup {
                name: "DryGroup".into(),
                label: None,
                ingredients: vec![NewRecipeIngredient { label: "X".into(), variable: None }],
            }],
            true,
        )
        .unwrap();
        assert_eq!(dry.changes.len(), 1);
        assert_eq!(read_recipes(&mut cfb, 0).unwrap().groups.len(), 3);

        // Add a 4th group alongside the 3 existing groups + 2 controls (should NOT duplicate controls).
        let ings = vec![
            NewRecipeIngredient { label: "Setpoint1".into(), variable: None },
            NewRecipeIngredient { label: "Setpoint2".into(), variable: None },
        ];
        let sname = add_recipe_group(&mut cfb, 0, "RecipeGroup4", Some("Grupo 4"), &ings).unwrap();
        assert_eq!(sname, "UniqueName3");

        let report = read_recipes(&mut cfb, 0).unwrap();
        assert_eq!(report.groups.len(), 4);
        assert_eq!(report.controls.len(), 2);
        let g4 = &report.groups[3];
        assert_eq!(g4.stream_name, "UniqueName3");
        assert_eq!(g4.id, 4);
        assert_eq!(g4.name, "RecipeGroup4");
        assert_eq!(g4.label.as_deref(), Some("Grupo 4"));
        assert_eq!(g4.ingredients.len(), 2);
        assert_eq!(g4.ingredients[0].label.as_deref(), Some("Setpoint1"));
        assert_eq!(g4.ingredients[1].label.as_deref(), Some("Setpoint2"));

        // Add a recipe to the new 4th group and verify readback + manager roundtrip.
        edit_recipes_offline(
            &mut cfb,
            0,
            &[RecipeEditOp::AddRecipe {
                group: "RecipeGroup4".into(),
                name: "Rec1".into(),
                label: Some("Receta 1".into()),
                values: vec!["42".into(), "99".into()],
            }],
            false,
        )
        .unwrap();
        let after = read_recipes(&mut cfb, 0).unwrap();
        assert_eq!(after.groups[3].recipes.len(), 1);
        assert_eq!(after.groups[3].recipes[0].values, vec!["42", "99"]);

        let storage = find_target_storage(&cfb, 0, "/RecipeGroups").unwrap().unwrap();
        let mgr_bytes = swx::stream(&mut cfb, &format!("{storage}/RecipeGroupManager")).unwrap();
        let raw_mgr = parse_recipe_manager_raw(&mgr_bytes).unwrap();
        assert_eq!(serialize_recipe_manager_raw(&raw_mgr), mgr_bytes);
    }
}

