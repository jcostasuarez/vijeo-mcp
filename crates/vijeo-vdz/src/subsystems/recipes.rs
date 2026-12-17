//! Recipes decoder and offline editor.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Cursor;

use cfb::CompoundFile;
use serde::{Deserialize, Serialize};
use vijeo_core::{format_suggestions, Recipe, RecipeControl, RecipeGroup, RecipeIngredient, RecipesReport, VijeoError, VijeoResult};

use crate::langdb;
use crate::swx;
use crate::tagdb::{self, MemberSpec, Prop, Settings as TagSettings, TagDb};
use crate::widgets::bin::{Reader, Writer};

use super::{find_target_storage, read_recipe_bstr, target_base, Cfb, CHUNK_MAGIC};

/// Maximum number of ingredients allowed in a single recipe group by Vijeo-Designer 6.3
/// (`CRecipeGroupUnit::Validate`, `0x400`, Error 2199).
const MAX_INGREDIENTS_PER_GROUP: usize = 1024;

/// Maximum numeric value for `RecipeGroupID` (`0x0C83`) and `AccessRights` (`0x0C84` / `0x0CB8`).
const MAX_U16_SETTING: u32 = 0xFFFF;

/// Specification for a new ingredient when creating a recipe group offline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewRecipeIngredient {
    pub label: String,
    /// Optional variable name in `TagDatabase` bound to this ingredient (`0x0CE8` + `0x0CE9` IDString `"(target)oid"`).
    #[serde(default)]
    pub variable: Option<String>,
}

/// Recipe group send mode (`0x0C85`, `I2` in `0x0C80` metadata chunk).
///
/// Verified against `RecipeGroups.dll` (`g_sendModeMap` @ `0x10091A08`, `CRecipeGroupUnit::Save`).
/// `Conditional` (`1`) is the Vijeo 6.3 default and is omitted from the binary stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeSendMode {
    /// `1` — Send Conditional (default; omitted from `0x0C80`).
    #[default]
    Conditional,
    /// `2` — Send Unconditional (`0x0C85 = I2(2)`).
    Unconditional,
}

impl RecipeSendMode {
    pub fn from_code(code: u16) -> Option<Self> {
        match code {
            1 => Some(Self::Conditional),
            2 => Some(Self::Unconditional),
            _ => None,
        }
    }

    pub fn code(self) -> u16 {
        match self {
            Self::Conditional => 1,
            Self::Unconditional => 2,
        }
    }

    pub fn as_vijeo_str(self) -> &'static str {
        match self {
            Self::Conditional => "Conditional",
            Self::Unconditional => "Unconditional",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace(['_', '-'], " ").as_str() {
            "conditional" | "send conditional" | "1" => Some(Self::Conditional),
            "unconditional" | "send unconditional" | "2" => Some(Self::Unconditional),
            _ => None,
        }
    }
}

/// Recipe group type (`0x0C8B`, `I2` in `0x0C80` metadata chunk).
///
/// Verified against `RecipeGroups.dll` (`g_groupTypeMap` @ `0x100919F8`, `CRecipeGroupUnit::Save`).
/// `Normal` (`0`) is the Vijeo 6.3 default and is omitted from the binary stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeGroupType {
    /// `0` — Normal recipe group (default; omitted from `0x0C80`).
    #[default]
    Normal,
    /// `1` — Parison recipe group (`0x0C8B = I2(1)`).
    Parison,
}

impl RecipeGroupType {
    pub fn from_code(code: u16) -> Option<Self> {
        match code {
            0 => Some(Self::Normal),
            1 => Some(Self::Parison),
            _ => None,
        }
    }

    pub fn code(self) -> u16 {
        match self {
            Self::Normal => 0,
            Self::Parison => 1,
        }
    }

    pub fn as_vijeo_str(self) -> &'static str {
        match self {
            Self::Normal => "NormalRecipe",
            Self::Parison => "ParisonRecipe",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace(['_', '-'], " ").as_str() {
            "normal" | "normalrecipe" | "normal recipe" | "0" => Some(Self::Normal),
            "parison" | "parisonrecipe" | "parison recipe" | "1" => Some(Self::Parison),
            _ => None,
        }
    }
}

/// Target-level recipe storage/download drive (`0x0C25`, `I2` in `RecipeGroupManager` `0x0C1C`).
///
/// Verified against `RecipeGroups.dll` (`CDownloadTo`, `Main.ENU` `0x1FF1..0x1FF4`).
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeDownloadLocation {
    /// `0` — Main Drive.
    MainDrive,
    /// `1` — Secondary Drive (default in `CRecipeGroupManager` constructor).
    #[default]
    SecondaryDrive,
    /// `2` — Optional Drive.
    OptionalDrive,
}

impl RecipeDownloadLocation {
    pub fn from_code(code: u16) -> Option<Self> {
        match code {
            0 => Some(Self::MainDrive),
            1 => Some(Self::SecondaryDrive),
            2 => Some(Self::OptionalDrive),
            _ => None,
        }
    }

    pub fn code(self) -> u16 {
        match self {
            Self::MainDrive => 0,
            Self::SecondaryDrive => 1,
            Self::OptionalDrive => 2,
        }
    }

    pub fn as_vijeo_str(self) -> &'static str {
        match self {
            Self::MainDrive => "MainDrive",
            Self::SecondaryDrive => "SecondaryDrive",
            Self::OptionalDrive => "OptionalDrive",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace(['_', '-'], " ").as_str() {
            "main" | "maindrive" | "main drive" | "0" => Some(Self::MainDrive),
            "secondary" | "secondarydrive" | "secondary drive" | "1" => Some(Self::SecondaryDrive),
            "optional" | "optionaldrive" | "optional drive" | "2" => Some(Self::OptionalDrive),
            _ => None,
        }
    }
}

/// Full decoded Recipes report including manager-level settings (`project_identifier`, `download_to`),
/// per-group header settings (`send_mode`, `access_rights`, `group_type`, `recipe_control_id`),
/// and full ingredient metadata (`variable`, `data_type`, `min`, `max`, `editable`, `sub_index`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipesDetailedReport {
    pub project_identifier: String,
    pub download_to: RecipeDownloadLocation,
    pub groups: Vec<RecipeGroupDetails>,
    pub controls: Vec<RecipeControl>,
}

/// Detailed recipe group representation including all verified `0x0C80` header properties.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeGroupDetails {
    pub stream_name: String,
    pub id: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub group_type: RecipeGroupType,
    pub is_parison: bool,
    pub send_mode: RecipeSendMode,
    pub access_rights: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipe_control_id: Option<i16>,
    pub folder_id: u32,
    pub ingredients: Vec<RecipeIngredientDetails>,
    pub recipes: Vec<RecipeDetails>,
}

/// Detailed ingredient representation including all verified `0x0CE4` properties and TagDatabase resolution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeIngredientDetails {
    pub index: usize,
    pub label_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variable_id_str: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variable: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<String>,
    pub editable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub_index: Option<u32>,
}

/// Detailed recipe row representation including per-recipe `access_rights` (`0x0CB8`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeDetails {
    pub id: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub access_rights: u32,
    pub values: Vec<String>,
}

/// Identifies an ingredient inside a recipe group by 0-based index or label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum IngredientSelector {
    Index(usize),
    Label(String),
}

/// Specification for adding an ingredient to an existing recipe group.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AddIngredientSpec {
    /// Ingredient label stored in `LangManagerData` (`0x0CEA`). Must be non-empty and unique in the group.
    pub label: String,
    /// Optional variable name in `TagDatabase` bound to this ingredient (`0x0CE8` + `0x0CE9`).
    #[serde(default)]
    pub variable: Option<String>,
    /// Optional expected data type (e.g. `"INT"`, `"DINT"`, `"REAL"`, `"STRING"`, `"BOOL"`).
    /// Validates the variable's type when it exists, or creates an internal variable of this type
    /// when `create_variable` is `true`.
    #[serde(default)]
    pub data_type: Option<String>,
    /// When `true` and `variable` does not exist in `TagDatabase`, auto-create it as an internal
    /// variable of `data_type`.
    #[serde(default)]
    pub create_variable: bool,
    /// Value inserted into every existing recipe row for the new ingredient column.
    /// Defaults to `"0"` for numeric/BOOL variables and `""` for STRING or unbound ingredients.
    #[serde(default)]
    pub default_value: Option<String>,
    /// Optional minimum limit string (`0x0CE5`).
    #[serde(default)]
    pub min: Option<String>,
    /// Optional maximum limit string (`0x0CE6`).
    #[serde(default)]
    pub max: Option<String>,
    /// Whether the ingredient value is editable at runtime (`0x0CEC`; default `true`).
    #[serde(default)]
    pub editable: Option<bool>,
    /// Optional 0-based insertion index; appends to the end when `None`.
    #[serde(default)]
    pub insert_at: Option<usize>,
}

/// Partial update for an existing ingredient in a recipe group.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct IngredientChanges {
    /// New label text (updates `LangManagerData` entry in place or allocates a new LangID).
    #[serde(default)]
    pub label: Option<String>,
    /// `Some(Some(var_name))` binds/rebinds variable; `Some(None)` unbinds variable (`0x0CE8` + `0x0CE9`).
    #[serde(default)]
    pub variable: Option<Option<String>>,
    /// Optional expected data type validation for the bound variable.
    #[serde(default)]
    pub data_type: Option<String>,
    /// `Some(Some(val))` sets `0x0CE5` minimum limit; `Some(None)` clears it.
    #[serde(default)]
    pub min: Option<Option<String>>,
    /// `Some(Some(val))` sets `0x0CE6` maximum limit; `Some(None)` clears it.
    #[serde(default)]
    pub max: Option<Option<String>>,
    /// Sets runtime editability (`0x0CEC`: `true` omits property, `false` writes `I1(0)`).
    #[serde(default)]
    pub editable: Option<bool>,
}

/// Partial update for recipe group header settings (`0x0C80`) and optional manager `data_location`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RecipeGroupChanges {
    /// New internal group name (`0x0C82`). Must be non-empty and unique across groups.
    #[serde(default)]
    pub name: Option<String>,
    /// New localized label (`0x0C86` -> `LangManagerData`).
    #[serde(default)]
    pub label: Option<String>,
    /// New numeric `RecipeGroupID` (`0x0C83`, `1..=65535`, unique across groups).
    #[serde(default)]
    pub id: Option<u32>,
    /// New `SendMode` (`0x0C85`: `Conditional` = 1 [default], `Unconditional` = 2).
    #[serde(default)]
    pub send_mode: Option<RecipeSendMode>,
    /// New `AccessRights` (`0x0C84`, `0..=65535`; `0` omits property).
    #[serde(default)]
    pub access_rights: Option<u32>,
    /// New `RecipeGroupType` (`0x0C8B`: `Normal` = 0 [default], `Parison` = 1).
    #[serde(default)]
    pub group_type: Option<RecipeGroupType>,
    /// `Some(Some(ctrl_id))` binds `0x0C8C` to a specific control index; `Some(None)` clears it.
    #[serde(default)]
    pub recipe_control_id: Option<Option<i16>>,
    /// Convenience alias for updating the target-level recipe `DownloadTo` drive (`0x0C25` on `RecipeGroupManager`).
    #[serde(default)]
    pub data_location: Option<RecipeDownloadLocation>,
}

/// Partial update for target-level `RecipeGroupManager` (`0x0C1C`) settings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RecipeManagerChanges {
    /// `ProjectIdentifier` (`0x0C1D`, letters/digits/`_` only; empty string clears it).
    #[serde(default)]
    pub project_identifier: Option<String>,
    /// `DownloadTo` storage drive (`0x0C25`: `MainDrive` = 0, `SecondaryDrive` = 1, `OptionalDrive` = 2).
    #[serde(default)]
    pub download_to: Option<RecipeDownloadLocation>,
}

/// Summary returned by [`delete_recipe_group`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeGroupDeleted {
    pub name: String,
    pub stream_name: String,
    pub id: u32,
    pub removed_recipes: usize,
    pub removed_ingredients: usize,
    pub removed_lang_ids: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed_tagdb_folder: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RecipeEditOp {
    AddGroup {
        name: String,
        label: Option<String>,
        ingredients: Vec<NewRecipeIngredient>,
    },
    DeleteGroup {
        group: String,
    },
    EditGroup {
        group: String,
        changes: RecipeGroupChanges,
    },
    EditManager {
        changes: RecipeManagerChanges,
    },
    AddIngredient {
        group: String,
        ingredient: AddIngredientSpec,
    },
    RemoveIngredient {
        group: String,
        ingredient: IngredientSelector,
    },
    EditIngredient {
        group: String,
        ingredient: IngredientSelector,
        changes: IngredientChanges,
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum VariantVal {
    I1(u8),
    I2(u16),
    I4(u32),
    /// Compound property with two consecutive `VT_I4` values (`0x0CEB` / `0x0CED` in `0x0CE4`).
    I4Pair(u32, u32),
    Bstr(String),
}

fn read_variant_prop(r: &mut Reader) -> Result<(u16, VariantVal), String> {
    let prop_id = r.u16()?;
    let vt = r.u8()?;
    let val = match vt {
        0x01 => VariantVal::I1(r.u8()?),
        0x02 => VariantVal::I2(r.u16()?),
        0x03 => VariantVal::I4(r.u32()?),
        0x08 => VariantVal::Bstr(read_recipe_bstr(r)?),
        other => return Err(format!("unknown recipe VARIANT type {other:#x} for prop {prop_id:#x} at {:#x}", r.p - 1)),
    };
    Ok((prop_id, val))
}

/// Reads a single property inside a `0x0CE4` ingredient record, handling compound `0x0CEB` / `0x0CED`
/// properties that write two consecutive `INDESaveLONG` (`vt=3`) values under one property count.
fn read_ingredient_prop(r: &mut Reader) -> Result<(u16, VariantVal), String> {
    let (prop_id, first) = read_variant_prop(r)?;
    if matches!(prop_id, 0x0CEB | 0x0CED) {
        if let VariantVal::I4(a) = first {
            let vt2 = r.u8()?;
            if vt2 != 0x03 {
                return Err(format!(
                    "expected second VT_I4 (0x03) for compound ingredient prop {prop_id:#x}, got {vt2:#x} at {:#x}",
                    r.p - 1
                ));
            }
            let b = r.u32()?;
            return Ok((prop_id, VariantVal::I4Pair(a, b)));
        }
    }
    Ok((prop_id, first))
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

pub(crate) struct ParsedManagerHeader {
    pub(crate) declared_groups: Option<u16>,
    project_identifier: String,
    download_to: RecipeDownloadLocation,
    pub(crate) group_streams: Vec<String>,
    pub(crate) controls: Vec<RecipeControl>,
}

pub(crate) fn parse_recipe_manager_full(data: &[u8]) -> Result<ParsedManagerHeader, String> {
    let mut r = Reader::new(data);
    let (cid, body) = read_chunk(&mut r)?;
    if cid != 0x0C1C {
        return Err(format!("RecipeGroupManager: unexpected chunk {cid:#x}"));
    }
    let mut br = Reader::new(body);
    let _version = br.u16()?;
    let prop_count = br.u16()? as usize;

    let mut project_identifier = String::new();
    let mut download_to = RecipeDownloadLocation::default();
    let mut declared_groups = None;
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
            (0x0C1D, VariantVal::Bstr(s)) => project_identifier = s,
            (0x0C20, VariantVal::I2(count)) => declared_groups = Some(count),
            (0x0C21, VariantVal::Bstr(stream_name)) => group_streams.push(stream_name),
            (0x0C25, VariantVal::I2(code)) => {
                if let Some(loc) = RecipeDownloadLocation::from_code(code) {
                    download_to = loc;
                }
            }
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

    Ok(ParsedManagerHeader { declared_groups, project_identifier, download_to, group_streams, controls })
}

/// Parses an IDString like `"(1)42"` into `(target_1based, var_oid)`.
pub(crate) fn parse_var_id_str(s: &str) -> Option<(usize, u32)> {
    let rest = s.strip_prefix('(')?;
    let (target_str, oid_str) = rest.split_once(')')?;
    let target_1based: usize = target_str.parse().ok()?;
    let oid: u32 = oid_str.parse().ok()?;
    Some((target_1based, oid))
}

fn resolve_var_info(tagdb: Option<&TagDb>, id_str: &str) -> (Option<String>, Option<String>) {
    let Some(db) = tagdb else {
        return (None, None);
    };
    let Some((_, oid)) = parse_var_id_str(id_str) else {
        return (None, None);
    };
    let Some(var) = db.vars.iter().find(|v| v.id == oid) else {
        return (None, None);
    };
    let type_code = var.props.iter().find(|p| p.id == tagdb::prop::TYPE).and_then(Prop::int);
    let data_type = db.data_type_name(type_code);
    (Some(var.name.clone()), Some(data_type))
}

fn parse_recipe_group_detailed(
    stream_name: &str,
    data: &[u8],
    lang_lookup: &HashMap<u32, String>,
    tagdb: Option<&TagDb>,
) -> Result<RecipeGroupDetails, String> {
    decode_recipe_group(stream_name, data, lang_lookup, tagdb, &mut RecipeLayout::default())
}

#[derive(Default)]
pub(crate) struct RecipeLayout {
    pub columns: Option<usize>,
    pub chunks: [usize; 3],
}

pub(crate) fn decode_recipe_group(
    stream_name: &str,
    data: &[u8],
    lang_lookup: &HashMap<u32, String>,
    tagdb: Option<&TagDb>,
    layout: &mut RecipeLayout,
) -> Result<RecipeGroupDetails, String> {
    let mut r = Reader::new(data);
    let (outer_id, outer_body) = read_chunk(&mut r)?;
    if outer_id != 0x0D34 {
        return Err(format!("{stream_name}: unexpected outer chunk {outer_id:#x}"));
    }

    let mut id = 0u32;
    let mut name = String::new();
    let mut label_id: Option<u32> = None;
    let mut group_type = RecipeGroupType::Normal;
    let mut send_mode = RecipeSendMode::Conditional;
    let mut access_rights = 0u32;
    let mut recipe_control_id: Option<i16> = None;
    let mut folder_id = 0u32;
    let mut recipes = Vec::new();
    let mut ingredients = Vec::new();

    let mut cr = Reader::new(outer_body);
    while cr.left() >= 12 {
        let (cid, body) = read_chunk(&mut cr)?;
        match cid {
            0x0C80 => {
                layout.chunks[0] += 1;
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
                        (0x0C84, VariantVal::I4(v)) => access_rights = v,
                        (0x0C85, VariantVal::I2(v)) => {
                            if let Some(sm) = RecipeSendMode::from_code(v) {
                                send_mode = sm;
                            }
                        }
                        (0x0C86, VariantVal::I4(v)) if v != u32::MAX => label_id = Some(v),
                        (0x0C8A, VariantVal::I4(v)) => folder_id = v,
                        (0x0C8B, VariantVal::I2(v)) => {
                            if let Some(gt) = RecipeGroupType::from_code(v) {
                                group_type = gt;
                            }
                        }
                        (0x0C8C, VariantVal::I2(v)) => {
                            let signed = v as i16;
                            if signed >= 0 {
                                recipe_control_id = Some(signed);
                            }
                        }
                        _ => {}
                    }
                }
            }
            0x0CB2 => {
                layout.chunks[1] += 1;
                let mut br = Reader::new(body);
                let _ver = br.u16()?;
                let mut recipe_count = 0usize;
                // Header properties: 0x0CB6 (recipe_count), 0x0CB7 (ingredient_count)
                for _ in 0..2 {
                    let (pid, val) = read_variant_prop(&mut br)?;
                    match (pid, val) {
                        (0x0CB6, VariantVal::I4(v)) => recipe_count = v as usize,
                        (0x0CB7, VariantVal::I4(v)) => layout.columns = Some(v as usize),
                        _ => {}
                    }
                }
                for _ in 0..recipe_count {
                    let item_props = br.u32()? as usize;
                    let mut r_name = String::new();
                    let mut r_id = 0u32;
                    let mut r_access_rights = 0u32;
                    let mut r_label_id: Option<u32> = None;
                    let mut values = Vec::new();
                    for _ in 0..item_props {
                        let (pid, val) = read_variant_prop(&mut br)?;
                        match (pid, val) {
                            (0x0CB3, VariantVal::Bstr(s)) => r_name = s,
                            (0x0CB4, VariantVal::I4(v)) => r_id = v,
                            (0x0CB8, VariantVal::I4(v)) => r_access_rights = v,
                            (0x0CB9, VariantVal::I4(v)) if v != u32::MAX => r_label_id = Some(v),
                            (0x0CB5, VariantVal::Bstr(s)) => values.push(s),
                            _ => {}
                        }
                    }
                    let label = r_label_id.and_then(|lid| lang_lookup.get(&lid).cloned());
                    recipes.push(RecipeDetails {
                        id: r_id,
                        name: r_name,
                        label_id: r_label_id,
                        label,
                        access_rights: r_access_rights,
                        values,
                    });
                }
            }
            0x0CE4 => {
                layout.chunks[2] += 1;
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
                    let mut min: Option<String> = None;
                    let mut max: Option<String> = None;
                    let mut var_id_str: Option<String> = None;
                    let mut editable = true;
                    let mut sub_index: Option<u32> = None;
                    for _ in 0..sub_props {
                        let (spid, sval) = read_ingredient_prop(&mut br)?;
                        match (spid, sval) {
                            (0x0CE5, VariantVal::Bstr(s)) if !s.is_empty() => min = Some(s),
                            (0x0CE6, VariantVal::Bstr(s)) if !s.is_empty() => max = Some(s),
                            (0x0CE8, VariantVal::Bstr(s)) if !s.is_empty() => var_id_str = Some(s),
                            (0x0CE9, VariantVal::Bstr(s)) if var_id_str.is_none() && !s.is_empty() => var_id_str = Some(s),
                            (0x0CEA, VariantVal::I4(v)) if v != u32::MAX => ing_label_id = v,
                            (0x0CEC, VariantVal::I1(v)) => editable = v != 0,
                            (0x0CEB | 0x0CED, VariantVal::I4Pair(_, sub)) => sub_index = Some(sub),
                            _ => {}
                        }
                    }
                    let label = lang_lookup.get(&ing_label_id).cloned();
                    let (variable, data_type) = match var_id_str.as_deref() {
                        Some(id_s) => resolve_var_info(tagdb, id_s),
                        None => (None, None),
                    };
                    ingredients.push(RecipeIngredientDetails {
                        index: idx,
                        label_id: ing_label_id,
                        label,
                        variable_id_str: var_id_str,
                        variable,
                        data_type,
                        min,
                        max,
                        editable,
                        sub_index,
                    });
                }
            }
            _ => {}
        }
    }

    let label = label_id.and_then(|lid| lang_lookup.get(&lid).cloned());
    let is_parison = group_type == RecipeGroupType::Parison;
    Ok(RecipeGroupDetails {
        stream_name: stream_name.to_owned(),
        id,
        name,
        label_id,
        label,
        group_type,
        is_parison,
        send_mode,
        access_rights,
        recipe_control_id,
        folder_id,
        ingredients,
        recipes,
    })
}

/// Reads full detailed Recipes configuration (`RecipeGroupManager` + `UniqueName*` + `LangManagerData`
/// + `TagDatabase` variable resolution) for `target_index`.
pub fn read_recipes_detailed(cfb: &mut Cfb, target_index: usize) -> VijeoResult<RecipesDetailedReport> {
    let Some(storage_path) = find_target_storage(cfb, target_index, "/RecipeGroups")? else {
        return Ok(RecipesDetailedReport {
            project_identifier: String::new(),
            download_to: RecipeDownloadLocation::default(),
            groups: Vec::new(),
            controls: Vec::new(),
        });
    };
    let mgr_path = format!("{storage_path}/RecipeGroupManager");
    let Some(mgr_bytes) = swx::stream(cfb, &mgr_path) else {
        return Ok(RecipesDetailedReport {
            project_identifier: String::new(),
            download_to: RecipeDownloadLocation::default(),
            groups: Vec::new(),
            controls: Vec::new(),
        });
    };

    let mgr = parse_recipe_manager_full(&mgr_bytes).map_err(VijeoError::Internal)?;

    let mut lang_lookup: HashMap<u32, String> = HashMap::new();
    if let Some((_, Ok(table))) = langdb::load(cfb, target_index) {
        for e in &table.entries {
            lang_lookup.insert(e.id, e.text.clone());
        }
    }

    let tagdb: Option<TagDb> = match (swx::stream(cfb, "/Services/TagDatabase"), swx::stream(cfb, "/Services/NameServer")) {
        (Some(tag_bytes), Some(ns_bytes)) => TagDb::parse(tag_bytes, ns_bytes).ok().and_then(|mut db| {
            db.select(target_index).ok()?;
            Some(db)
        }),
        _ => None,
    };

    let mut groups = Vec::with_capacity(mgr.group_streams.len());
    for sname in mgr.group_streams {
        let spath = format!("{storage_path}/{sname}");
        if let Some(bytes) = swx::stream(cfb, &spath) {
            let group = parse_recipe_group_detailed(&sname, &bytes, &lang_lookup, tagdb.as_ref())
                .map_err(VijeoError::Internal)?;
            groups.push(group);
        }
    }

    Ok(RecipesDetailedReport {
        project_identifier: mgr.project_identifier,
        download_to: mgr.download_to,
        groups,
        controls: mgr.controls,
    })
}

/// Reads Recipes configuration (`RecipeGroups/RecipeGroupManager` + `UniqueName*`) for `target_index`.
pub fn read_recipes(cfb: &mut Cfb, target_index: usize) -> VijeoResult<RecipesReport> {
    let det = read_recipes_detailed(cfb, target_index)?;
    Ok(RecipesReport {
        project_identifier: (!det.project_identifier.is_empty()).then_some(det.project_identifier),
        download_to: Some(match det.download_to {
            RecipeDownloadLocation::MainDrive => "main_drive".to_owned(),
            RecipeDownloadLocation::SecondaryDrive => "secondary_drive".to_owned(),
            RecipeDownloadLocation::OptionalDrive => "optional_drive".to_owned(),
        }),
        groups: det
            .groups
            .into_iter()
            .map(|g| RecipeGroup {
                stream_name: g.stream_name,
                id: g.id,
                name: g.name,
                label: g.label,
                is_parison: g.is_parison,
                group_type: Some(match g.group_type {
                    RecipeGroupType::Normal => "normal".to_owned(),
                    RecipeGroupType::Parison => "parison".to_owned(),
                }),
                send_mode: Some(match g.send_mode {
                    RecipeSendMode::Conditional => "conditional".to_owned(),
                    RecipeSendMode::Unconditional => "unconditional".to_owned(),
                }),
                access_rights: Some(g.access_rights),
                recipe_control_id: g.recipe_control_id,
                folder_id: Some(g.folder_id),
                ingredients: g
                    .ingredients
                    .into_iter()
                    .map(|i| RecipeIngredient {
                        index: i.index,
                        label_id: i.label_id,
                        label: i.label,
                        variable_id_str: i.variable_id_str,
                        variable: i.variable,
                        data_type: i.data_type,
                        min: i.min,
                        max: i.max,
                        editable: Some(i.editable),
                        sub_index: i.sub_index,
                    })
                    .collect(),
                recipes: g
                    .recipes
                    .into_iter()
                    .map(|r| Recipe {
                        id: r.id,
                        name: r.name,
                        label: r.label,
                        access_rights: Some(r.access_rights),
                        values: r.values,
                    })
                    .collect(),
            })
            .collect(),
        controls: det.controls,
    })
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
        VariantVal::I1(v) => {
            w.u8(0x01);
            w.u8(*v);
        }
        VariantVal::I2(v) => {
            w.u8(0x02);
            w.u16(*v);
        }
        VariantVal::I4(v) => {
            w.u8(0x03);
            w.u32(*v);
        }
        VariantVal::I4Pair(a, b) => {
            w.u8(0x03);
            w.u32(*a);
            w.u8(0x03);
            w.u32(*b);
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
                        props.push(read_ingredient_prop(&mut br)?);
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

    fn ingredients(&self) -> Option<&RawIngredientsChunk> {
        self.sub_chunks.iter().find_map(|c| match c {
            RawRecipeSubChunk::Ingredients(i) => Some(i),
            _ => None,
        })
    }

    fn ingredients_mut(&mut self) -> Option<&mut RawIngredientsChunk> {
        self.sub_chunks.iter_mut().find_map(|c| match c {
            RawRecipeSubChunk::Ingredients(i) => Some(i),
            _ => None,
        })
    }

    fn group_name(&self) -> Option<&str> {
        self.meta()?.props.iter().find_map(|(pid, val)| match (*pid, val) {
            (0x0C82, VariantVal::Bstr(s)) => Some(s.as_str()),
            _ => None,
        })
    }

    fn group_id(&self) -> u32 {
        self.meta()
            .and_then(|m| {
                m.props.iter().find_map(|(pid, val)| match (*pid, val) {
                    (0x0C83, VariantVal::I4(id)) => Some(*id),
                    _ => None,
                })
            })
            .unwrap_or(0)
    }

    fn ingredient_count(&self) -> usize {
        if let Some(rc) = self.recipes() {
            for (pid, val) in &rc.header_props {
                if let (0x0CB7, VariantVal::I4(n)) = (*pid, val) {
                    return *n as usize;
                }
            }
        }
        self.ingredients().map(|ic| ic.items.len()).unwrap_or(0)
    }

    /// Collects all valid `LangManagerData` string IDs referenced by this group (group label,
    /// ingredient labels, and recipe labels).
    fn referenced_lang_ids(&self) -> Vec<u32> {
        let mut out = Vec::new();
        if let Some(m) = self.meta() {
            for (pid, val) in &m.props {
                if let (0x0C86, VariantVal::I4(id)) = (*pid, val) {
                    if *id != 0 && *id != u32::MAX {
                        out.push(*id);
                    }
                }
            }
        }
        if let Some(ic) = self.ingredients() {
            for item in &ic.items {
                for (pid, val) in item {
                    if let (0x0CEA, VariantVal::I4(id)) = (*pid, val) {
                        if *id != 0 && *id != u32::MAX {
                            out.push(*id);
                        }
                    }
                }
            }
        }
        if let Some(rc) = self.recipes() {
            for item in &rc.items {
                for (pid, val) in item {
                    if let (0x0CB9, VariantVal::I4(id)) = (*pid, val) {
                        if *id != 0 && *id != u32::MAX {
                            out.push(*id);
                        }
                    }
                }
            }
        }
        out
    }
}

/// Canonical serialization order of `0x0C80` metadata properties (`CRecipeGroupUnit::Save`).
fn meta_prop_rank(pid: u16) -> u8 {
    match pid {
        0x0C87 => 0,
        0x0C82 => 1,
        0x0C83 => 2,
        0x0C84 => 3,
        0x0C85 => 4,
        0x0C86 => 5,
        0x0C88 => 6,
        0x0C8A => 7,
        0x0C8B => 8,
        0x0C8C => 9,
        _ => 10,
    }
}

fn sort_and_sync_meta(meta: &mut RawGroupMeta) {
    meta.props.sort_by_key(|(pid, _)| meta_prop_rank(*pid));
    meta.declared_prop_count = meta.props.len() as u16;
}

/// Canonical serialization order of `0x0CE4` ingredient properties (`CRecipeGroupUnit::SaveIngredients`).
fn ingredient_prop_rank(pid: u16) -> u8 {
    match pid {
        0x0CE5 => 0,
        0x0CE6 => 1,
        0x0CE8 => 2,
        0x0CE9 => 3,
        0x0CEC => 4,
        0x0CEA => 5,
        0x0CEB => 6,
        0x0CED => 7,
        _ => 8,
    }
}

fn sort_ingredient_props(props: &mut [(u16, VariantVal)]) {
    props.sort_by_key(|(pid, _)| ingredient_prop_rank(*pid));
}

fn set_or_remove_prop(props: &mut Vec<(u16, VariantVal)>, pid: u16, value: Option<VariantVal>) {
    match value {
        Some(v) => {
            if let Some((_, existing)) = props.iter_mut().find(|(id, _)| *id == pid) {
                *existing = v;
            } else {
                props.push((pid, v));
            }
        }
        None => {
            props.retain(|(id, _)| *id != pid);
        }
    }
}

fn update_manager_trailing_group_count(mgr: &mut RawRecipeManager, group_count: usize) {
    if mgr.trailing_body.len() == 46
        && mgr.trailing_body[0..4] == CHUNK_MAGIC.to_le_bytes()
        && mgr.trailing_body[4..8] == 0x0C4Eu32.to_le_bytes()
    {
        mgr.trailing_body[38..42].copy_from_slice(&(group_count as u32).to_le_bytes());
    }
}

fn unregister_group_from_manager(mgr: &mut RawRecipeManager, stream_name: &str, remaining_count: usize) {
    // 1. Remove the matching 0x0C21 stream entry.
    mgr.props.retain(|p| !matches!(p, RawManagerProp::Prop(0x0C21, VariantVal::Bstr(s)) if s == stream_name));

    // 2. Update 0x0C20 (group count as I2) or omit it completely when 0 groups remain
    //    (verified against CRecipeGroupManager::Save in RecipeGroups.dll).
    if remaining_count == 0 {
        mgr.props.retain(|p| !matches!(p, RawManagerProp::Prop(0x0C20, _)));
    } else if let Some(RawManagerProp::Prop(_, val)) =
        mgr.props.iter_mut().find(|p| matches!(p, RawManagerProp::Prop(0x0C20, _)))
    {
        *val = VariantVal::I2(remaining_count as u16);
    }

    mgr.declared_prop_count = mgr.props.len() as u16;
    update_manager_trailing_group_count(mgr, remaining_count);
}

fn bump_manager_max_group_id(mgr: &mut RawRecipeManager, group_id: u32) {
    if let Some(RawManagerProp::Prop(_, VariantVal::I4(cur))) =
        mgr.props.iter_mut().find(|p| matches!(p, RawManagerProp::Prop(0x0C1F, VariantVal::I4(_))))
    {
        if group_id > *cur {
            *cur = group_id;
        }
    } else if group_id > 1 {
        let pos = mgr
            .props
            .iter()
            .position(|p| matches!(p, RawManagerProp::Prop(0x0C1D, _)))
            .or_else(|| mgr.props.iter().position(|p| matches!(p, RawManagerProp::Prop(0x0C1E, _))))
            .map(|i| i + 1)
            .unwrap_or(0);
        mgr.props.insert(pos, RawManagerProp::Prop(0x0C1F, VariantVal::I4(group_id)));
        mgr.declared_prop_count = mgr.props.len() as u16;
    }
}

fn set_manager_project_identifier(mgr: &mut RawRecipeManager, project_id: &str) -> VijeoResult<()> {
    if !project_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(VijeoError::invalid(
            "project_identifier",
            format!("invalid project identifier '{project_id}': only ASCII letters, digits, and '_' are allowed"),
        ));
    }
    if project_id.is_empty() {
        mgr.props.retain(|p| !matches!(p, RawManagerProp::Prop(0x0C1D, _)));
    } else if let Some(RawManagerProp::Prop(_, val)) =
        mgr.props.iter_mut().find(|p| matches!(p, RawManagerProp::Prop(0x0C1D, _)))
    {
        *val = VariantVal::Bstr(project_id.to_owned());
    } else {
        let pos = mgr
            .props
            .iter()
            .position(|p| matches!(p, RawManagerProp::Prop(0x0C1E, _)))
            .map(|i| i + 1)
            .unwrap_or(0);
        mgr.props.insert(pos, RawManagerProp::Prop(0x0C1D, VariantVal::Bstr(project_id.to_owned())));
    }
    mgr.declared_prop_count = mgr.props.len() as u16;
    Ok(())
}

fn set_manager_download_to(mgr: &mut RawRecipeManager, loc: RecipeDownloadLocation) {
    if let Some(RawManagerProp::Prop(_, val)) =
        mgr.props.iter_mut().find(|p| matches!(p, RawManagerProp::Prop(0x0C25, _)))
    {
        *val = VariantVal::I2(loc.code());
    } else {
        mgr.props.push(RawManagerProp::Prop(0x0C25, VariantVal::I2(loc.code())));
        mgr.declared_prop_count = mgr.props.len() as u16;
    }
}

fn normalize_data_type_name(s: &str) -> String {
    match s.trim().to_ascii_uppercase().as_str() {
        "INTEGER" => "INTEGER".into(),
        other => other.to_owned(),
    }
}

fn data_types_match(actual: &str, expected: &str) -> bool {
    let a = normalize_data_type_name(actual);
    let e = normalize_data_type_name(expected);
    a == e || (a == "INTEGER" && e == "DINT") || (a == "DINT" && e == "INTEGER")
}

fn is_allowable_scalar_ingredient_type(dt: &str) -> bool {
    matches!(
        dt.trim().to_ascii_uppercase().as_str(),
        "BOOL" | "INT" | "UINT" | "DINT" | "UDINT" | "INTEGER" | "REAL" | "STRING"
    )
}

fn default_cell_value_for_type(dt: Option<&str>) -> String {
    match dt.map(|s| s.trim().to_ascii_uppercase()).as_deref() {
        Some("STRING") | None => String::new(),
        Some(_) => "0".to_owned(),
    }
}

fn resolve_ingredient_index(
    ic: &RawIngredientsChunk,
    lang_table: &Option<(String, langdb::LangTable)>,
    selector: &IngredientSelector,
    group_name: &str,
) -> VijeoResult<usize> {
    match selector {
        IngredientSelector::Index(idx) => {
            if *idx < ic.items.len() {
                Ok(*idx)
            } else {
                Err(VijeoError::invalid(
                    "ingredient",
                    format!("ingredient index {idx} out of range for group '{group_name}' ({} ingredient(s))", ic.items.len()),
                ))
            }
        }
        IngredientSelector::Label(label_query) => {
            let trimmed = label_query.trim();
            let resolved_labels: Vec<Option<String>> = ic
                .items
                .iter()
                .map(|item| {
                    let lid = item.iter().find_map(|(pid, val)| match (*pid, val) {
                        (0x0CEA, VariantVal::I4(id)) if *id != u32::MAX => Some(*id),
                        _ => None,
                    })?;
                    lang_table.as_ref().and_then(|(_, t)| t.text(lid).map(str::to_owned))
                })
                .collect();
            if let Some(pos) = resolved_labels.iter().position(|l| l.as_deref() == Some(trimmed)) {
                return Ok(pos);
            }
            if let Some(pos) = resolved_labels
                .iter()
                .position(|l| l.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(trimmed)))
            {
                return Ok(pos);
            }
            let hint = format_suggestions(trimmed, resolved_labels.iter().filter_map(|l| l.as_deref()));
            Err(VijeoError::invalid(
                "ingredient",
                format!("ingredient '{trimmed}' not found in group '{group_name}'{hint}"),
            ))
        }
    }
}

fn resolve_ingredient_variable(
    tagdb: &mut Option<TagDb>,
    tagdb_dirty: &mut bool,
    target_index: usize,
    var_name: &str,
    expected_data_type: Option<&str>,
    create_variable: bool,
    ingredient_label: &str,
) -> VijeoResult<(String, String)> {
    let db = tagdb.as_mut().ok_or_else(|| {
        VijeoError::Internal(format!(
            "cannot bind ingredient variable '{var_name}': target has no TagDatabase"
        ))
    })?;

    let (var_id, actual_dt) = if let Some(var) = db.find_var(var_name) {
        let type_code = var.props.iter().find(|p| p.id == tagdb::prop::TYPE).and_then(Prop::int);
        let dt = db.data_type_name(type_code);
        if !is_allowable_scalar_ingredient_type(&dt) {
            return Err(VijeoError::invalid(
                "variable",
                format!(
                    "variable '{var_name}' has unsupported ingredient data type '{dt}' for ingredient '{ingredient_label}'"
                ),
            ));
        }
        if let Some(exp) = expected_data_type.map(str::trim).filter(|s| !s.is_empty()) {
            if !data_types_match(&dt, exp) {
                return Err(VijeoError::invalid(
                    "data_type",
                    format!(
                        "variable '{var_name}' has data type '{dt}', which does not match requested data_type '{exp}'"
                    ),
                ));
            }
        }
        (var.id, dt)
    } else if create_variable {
        let dt = expected_data_type
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                VijeoError::invalid(
                    "data_type",
                    format!("data_type is required when create_variable is true for new variable '{var_name}'"),
                )
            })?;
        if !is_allowable_scalar_ingredient_type(dt) {
            return Err(VijeoError::invalid(
                "data_type",
                format!("unsupported ingredient data type '{dt}' for variable '{var_name}'"),
            ));
        }
        db.add_variable(var_name, dt, &TagSettings::default()).map_err(VijeoError::Internal)?;
        *tagdb_dirty = true;
        let created = db.find_var(var_name).ok_or_else(|| {
            VijeoError::Internal(format!("newly created variable '{var_name}' not found in TagDatabase"))
        })?;
        let type_code = created.props.iter().find(|p| p.id == tagdb::prop::TYPE).and_then(Prop::int);
        (created.id, db.data_type_name(type_code))
    } else {
        let hint = format_suggestions(var_name, db.vars.iter().filter(|v| !v.system).map(|v| v.name.as_str()));
        return Err(VijeoError::invalid(
            "variable",
            format!("variable '{var_name}' does not exist for ingredient '{ingredient_label}'{hint}"),
        ));
    };

    Ok((format!("({}){var_id}", target_index + 1), actual_dt))
}

fn check_duplicate_ingredient_label(
    ic: &RawIngredientsChunk,
    lang_table: &Option<(String, langdb::LangTable)>,
    candidate: &str,
    skip_idx: Option<usize>,
    group_name: &str,
) -> VijeoResult<()> {
    let Some((_, table)) = lang_table.as_ref() else {
        return Ok(());
    };
    for (idx, item) in ic.items.iter().enumerate() {
        if skip_idx == Some(idx) {
            continue;
        }
        let lid = item.iter().find_map(|(pid, val)| match (*pid, val) {
            (0x0CEA, VariantVal::I4(id)) if *id != u32::MAX => Some(*id),
            _ => None,
        });
        if let Some(existing) = lid.and_then(|id| table.text(id)) {
            if existing.eq_ignore_ascii_case(candidate) {
                return Err(VijeoError::invalid(
                    "label",
                    format!(
                        "ingredient label '{candidate}' already exists in recipe group '{group_name}' (Error 2055: duplicate labels are not allowed)"
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn insert_recipe_cell_at(item: &mut Vec<(u16, VariantVal)>, col_idx: usize, old_ing_count: usize, value: String) {
    let existing_vals = item.iter().filter(|(pid, _)| *pid == 0x0CB5).count();
    for _ in existing_vals..old_ing_count {
        item.push((0x0CB5, VariantVal::Bstr(String::new())));
    }
    if col_idx >= old_ing_count {
        item.push((0x0CB5, VariantVal::Bstr(value)));
        return;
    }
    let mut seen = 0usize;
    for (pos, (pid, _)) in item.iter().enumerate() {
        if *pid == 0x0CB5 {
            if seen == col_idx {
                item.insert(pos, (0x0CB5, VariantVal::Bstr(value)));
                return;
            }
            seen += 1;
        }
    }
    item.push((0x0CB5, VariantVal::Bstr(value)));
}

fn remove_recipe_cell_at(item: &mut Vec<(u16, VariantVal)>, col_idx: usize) {
    let mut seen = 0usize;
    let mut remove_pos = None;
    for (pos, (pid, _)) in item.iter().enumerate() {
        if *pid == 0x0CB5 {
            if seen == col_idx {
                remove_pos = Some(pos);
                break;
            }
            seen += 1;
        }
    }
    if let Some(pos) = remove_pos {
        item.remove(pos);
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

/// Deletes a recipe group cleanly from `RecipeGroupManager`, removes its `UniqueName*` stream,
/// removes owned `LangManagerData` labels not referenced by remaining recipe groups, and removes
/// an empty auto-created `_<GroupName>` folder from `TagDatabase` + `NameServer` when present.
pub fn delete_recipe_group(cfb: &mut Cfb, target_index: usize, group: &str) -> VijeoResult<RecipeGroupDeleted> {
    let (_, deleted) = edit_recipes_offline_inner(
        cfb,
        target_index,
        &[RecipeEditOp::DeleteGroup { group: group.to_owned() }],
        false,
    )?;
    deleted
        .into_iter()
        .next()
        .ok_or_else(|| VijeoError::Internal(format!("recipe group '{group}' deletion produced no summary")))
}

/// Adds (appends or inserts) an ingredient to an existing recipe group and extends every existing
/// recipe row in that group with the default value so column counts remain valid.
pub fn add_ingredient(
    cfb: &mut Cfb,
    target_index: usize,
    group: &str,
    spec: &AddIngredientSpec,
) -> VijeoResult<RecipeIngredientDetails> {
    let insert_at = spec.insert_at;
    edit_recipes_offline(
        cfb,
        target_index,
        &[RecipeEditOp::AddIngredient { group: group.to_owned(), ingredient: spec.clone() }],
        false,
    )?;
    let report = read_recipes_detailed(cfb, target_index)?;
    let grp = report
        .groups
        .into_iter()
        .find(|g| g.name == group || g.stream_name == group)
        .ok_or_else(|| VijeoError::Internal(format!("recipe group '{group}' not found on readback")))?;
    let idx = insert_at.unwrap_or_else(|| grp.ingredients.len().saturating_sub(1));
    grp.ingredients
        .into_iter()
        .nth(idx)
        .ok_or_else(|| VijeoError::Internal(format!("newly added ingredient at index {idx} not found on readback")))
}

/// Removes an ingredient from an existing recipe group and drops its column from every existing
/// recipe row. Refuses to remove the last remaining ingredient (Vijeo-Designer Error 2057).
pub fn remove_ingredient(
    cfb: &mut Cfb,
    target_index: usize,
    group: &str,
    ingredient: &IngredientSelector,
) -> VijeoResult<RecipeEditOutcome> {
    edit_recipes_offline(
        cfb,
        target_index,
        &[RecipeEditOp::RemoveIngredient { group: group.to_owned(), ingredient: ingredient.clone() }],
        false,
    )
}

/// Edits an existing ingredient's label, bound variable, limits (`min`/`max`), or editability in place.
pub fn edit_ingredient(
    cfb: &mut Cfb,
    target_index: usize,
    group: &str,
    ingredient: &IngredientSelector,
    changes: &IngredientChanges,
) -> VijeoResult<RecipeIngredientDetails> {
    // Capture the target index before applying changes (in case the label is renamed).
    let pre = read_recipes_detailed(cfb, target_index)?;
    let pre_grp = pre
        .groups
        .iter()
        .find(|g| g.name == group || g.stream_name == group)
        .ok_or_else(|| VijeoError::Internal(format!("recipe group '{group}' not found")))?;
    let target_idx = match ingredient {
        IngredientSelector::Index(i) => *i,
        IngredientSelector::Label(lbl) => {
            let trimmed = lbl.trim();
            pre_grp
                .ingredients
                .iter()
                .position(|i| i.label.as_deref() == Some(trimmed))
                .or_else(|| {
                    pre_grp
                        .ingredients
                        .iter()
                        .position(|i| i.label.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(trimmed)))
                })
                .ok_or_else(|| VijeoError::invalid("ingredient", format!("ingredient '{trimmed}' not found in group '{group}'")))?
        }
    };

    edit_recipes_offline(
        cfb,
        target_index,
        &[RecipeEditOp::EditIngredient {
            group: group.to_owned(),
            ingredient: IngredientSelector::Index(target_idx),
            changes: changes.clone(),
        }],
        false,
    )?;

    let post = read_recipes_detailed(cfb, target_index)?;
    let post_grp = post
        .groups
        .into_iter()
        .find(|g| g.name == group || g.stream_name == group)
        .ok_or_else(|| VijeoError::Internal(format!("recipe group '{group}' not found on readback")))?;
    post_grp
        .ingredients
        .into_iter()
        .nth(target_idx)
        .ok_or_else(|| VijeoError::Internal(format!("edited ingredient at index {target_idx} not found on readback")))
}

/// Edits header settings (`name`, `label`, `id`, `send_mode`, `access_rights`, `group_type`,
/// `recipe_control_id`, and optional manager `data_location`) on an existing recipe group.
pub fn edit_recipe_group(
    cfb: &mut Cfb,
    target_index: usize,
    group: &str,
    changes: &RecipeGroupChanges,
) -> VijeoResult<RecipeGroupDetails> {
    let lookup_name = changes.name.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(group).to_owned();
    edit_recipes_offline(
        cfb,
        target_index,
        &[RecipeEditOp::EditGroup { group: group.to_owned(), changes: changes.clone() }],
        false,
    )?;
    let report = read_recipes_detailed(cfb, target_index)?;
    report
        .groups
        .into_iter()
        .find(|g| g.name == lookup_name || g.stream_name == group)
        .ok_or_else(|| VijeoError::Internal(format!("edited recipe group '{lookup_name}' not found on readback")))
}

/// Edits target-level `RecipeGroupManager` settings (`project_identifier`, `download_to`).
pub fn edit_recipe_manager(
    cfb: &mut Cfb,
    target_index: usize,
    changes: &RecipeManagerChanges,
) -> VijeoResult<RecipeEditOutcome> {
    edit_recipes_offline(cfb, target_index, &[RecipeEditOp::EditManager { changes: changes.clone() }], false)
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
    let (outcome, _) = edit_recipes_offline_inner(cfb, target_index, ops, dry_run)?;
    Ok(outcome)
}

fn edit_recipes_offline_inner(
    cfb: &mut CompoundFile<Cursor<Vec<u8>>>,
    target_index: usize,
    ops: &[RecipeEditOp],
    dry_run: bool,
) -> VijeoResult<(RecipeEditOutcome, Vec<RecipeGroupDeleted>)> {
    let can_init_storage = ops
        .iter()
        .any(|op| matches!(op, RecipeEditOp::AddGroup { .. } | RecipeEditOp::EditManager { .. }));
    let needs_tagdb = ops.iter().any(|op| {
        matches!(
            op,
            RecipeEditOp::AddGroup { .. }
                | RecipeEditOp::DeleteGroup { .. }
                | RecipeEditOp::AddIngredient { .. }
                | RecipeEditOp::EditIngredient { .. }
        )
    });

    let (storage_path, storage_existed) = if can_init_storage {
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
        None if can_init_storage => (default_recipe_manager(), true),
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

    let mut tagdb: Option<TagDb> = if needs_tagdb {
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

    let mut streams_to_remove: Vec<String> = Vec::new();
    let mut deleted_summaries: Vec<RecipeGroupDeleted> = Vec::new();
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
                                format!("variable '{var_name}' does not exist for ingredient '{}'{}", ing.label, hint),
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
            RecipeEditOp::DeleteGroup { group } => {
                let gidx = find_group_idx(&groups, group)?;
                let removed = groups.remove(gidx);
                let grp_name = removed.raw.group_name().unwrap_or(&removed.stream_name).to_owned();
                let grp_id = removed.raw.group_id();
                let removed_recipes = removed.raw.recipes().map(|r| r.items.len()).unwrap_or(0);
                let removed_ingredients = removed.raw.ingredients().map(|i| i.items.len()).unwrap_or(0);
                let owned_lang_ids = removed.raw.referenced_lang_ids();

                streams_to_remove.push(removed.stream_path);
                unregister_group_from_manager(&mut raw_mgr, &removed.stream_name, groups.len());
                mgr_dirty = true;

                // Remove owned LangManagerData labels that are not referenced by any remaining recipe group.
                let remaining_lang_ids: HashSet<u32> = groups
                    .iter()
                    .flat_map(|g| g.raw.referenced_lang_ids())
                    .collect();
                let mut removed_lang_ids = Vec::new();
                let mut seen_lids = HashSet::new();
                if let Some((_, table)) = lang_table.as_mut() {
                    for lid in owned_lang_ids {
                        if seen_lids.insert(lid)
                            && !remaining_lang_ids.contains(&lid)
                            && table.has(lid)
                            && table.remove(lid).is_ok()
                        {
                            removed_lang_ids.push(lid);
                            lang_dirty = true;
                        }
                    }
                }

                // Clean up an empty auto-created `_<GroupName>` top-level folder in TagDatabase + NameServer if present.
                let mut del_warnings = Vec::new();
                let mut removed_tagdb_folder = None;
                if let Some(db) = tagdb.as_mut() {
                    let auto_folder_name = format!("_{grp_name}");
                    let matching_path = db
                        .folders
                        .iter()
                        .find(|f| f.parent == 0 && f.name.eq_ignore_ascii_case(&auto_folder_name))
                        .map(|f| f.path.clone());
                    if let Some(fpath) = matching_path {
                        match db.delete_folder(&fpath) {
                            Ok(()) => {
                                tagdb_dirty = true;
                                removed_tagdb_folder = Some(fpath);
                            }
                            Err(reason) => {
                                let w = format!(
                                    "kept TagDatabase folder '{fpath}' for deleted recipe group '{grp_name}': {reason}"
                                );
                                del_warnings.push(w.clone());
                                outcome.warnings.push(w);
                            }
                        }
                    }
                }

                outcome.changes.push(format!(
                    "deleted recipe group '{grp_name}' (id={grp_id}, stream={}, {removed_recipes} recipe(s), {removed_ingredients} ingredient(s), {} label(s))",
                    removed.stream_name,
                    removed_lang_ids.len()
                ));
                deleted_summaries.push(RecipeGroupDeleted {
                    name: grp_name,
                    stream_name: removed.stream_name,
                    id: grp_id,
                    removed_recipes,
                    removed_ingredients,
                    removed_lang_ids,
                    removed_tagdb_folder,
                    warnings: del_warnings,
                });
            }
            RecipeEditOp::EditGroup { group, changes } => {
                let gidx = find_group_idx(&groups, group)?;

                if let Some(new_name) = &changes.name {
                    let trimmed = new_name.trim();
                    if trimmed.is_empty() {
                        return Err(VijeoError::invalid("name", "recipe group name cannot be empty"));
                    }
                    if groups
                        .iter()
                        .enumerate()
                        .any(|(i, g)| i != gidx && g.raw.group_name() == Some(trimmed))
                    {
                        return Err(VijeoError::invalid("name", format!("recipe group '{trimmed}' already exists")));
                    }
                }

                if let Some(new_id) = changes.id {
                    if new_id == 0 || new_id > MAX_U16_SETTING {
                        return Err(VijeoError::invalid(
                            "id",
                            format!("recipe group id {new_id} out of range (must be 1..={MAX_U16_SETTING})"),
                        ));
                    }
                    if groups.iter().enumerate().any(|(i, g)| i != gidx && g.raw.group_id() == new_id) {
                        return Err(VijeoError::invalid("id", format!("recipe group id {new_id} is already in use")));
                    }
                }

                if let Some(ar) = changes.access_rights {
                    if ar > MAX_U16_SETTING {
                        return Err(VijeoError::invalid(
                            "access_rights",
                            format!("access_rights {ar} out of range (must be 0..={MAX_U16_SETTING})"),
                        ));
                    }
                }

                if let Some(Some(ctrl_id)) = changes.recipe_control_id {
                    if ctrl_id < 0 {
                        return Err(VijeoError::invalid(
                            "recipe_control_id",
                            format!("recipe_control_id {ctrl_id} must be non-negative (pass null to clear)"),
                        ));
                    }
                    let known_ctrl = raw_mgr.props.iter().any(|p| match p {
                        RawManagerProp::Control { inline_tail, .. } => {
                            let idx = u32::from_le_bytes(inline_tail[18..22].try_into().unwrap());
                            idx == ctrl_id as u32
                        }
                        _ => false,
                    });
                    if !known_ctrl {
                        outcome.warnings.push(format!(
                            "recipe group '{group}': recipe_control_id {ctrl_id} does not match any control in RecipeGroupManager"
                        ));
                    }
                }

                let grp = &mut groups[gidx];
                let meta = grp
                    .raw
                    .meta_mut()
                    .ok_or_else(|| VijeoError::Internal(format!("group '{group}' has no 0x0C80 metadata chunk")))?;
                let mut edited_fields = Vec::new();

                if let Some(new_name) = &changes.name {
                    let trimmed = new_name.trim().to_owned();
                    set_or_remove_prop(&mut meta.props, 0x0C82, Some(VariantVal::Bstr(trimmed.clone())));
                    edited_fields.push(format!("name='{trimmed}'"));
                }

                if let Some(new_label) = &changes.label {
                    let existing_lid = meta.props.iter().find_map(|(pid, val)| match (*pid, val) {
                        (0x0C86, VariantVal::I4(id)) if *id != u32::MAX => Some(*id),
                        _ => None,
                    });
                    let lid = set_or_add_lang_label(&mut lang_table, existing_lid, new_label)?;
                    lang_dirty = true;
                    set_or_remove_prop(&mut meta.props, 0x0C86, Some(VariantVal::I4(lid)));
                    edited_fields.push(format!("label='{new_label}'"));
                }

                if let Some(new_id) = changes.id {
                    set_or_remove_prop(&mut meta.props, 0x0C83, Some(VariantVal::I4(new_id)));
                    bump_manager_max_group_id(&mut raw_mgr, new_id);
                    mgr_dirty = true;
                    edited_fields.push(format!("id={new_id}"));
                }

                if let Some(ar) = changes.access_rights {
                    // 0 is default and omitted from 0x0C80 (`CRecipeGroupUnit::Save`).
                    set_or_remove_prop(&mut meta.props, 0x0C84, (ar != 0).then_some(VariantVal::I4(ar)));
                    edited_fields.push(format!("access_rights={ar}"));
                }

                if let Some(sm) = changes.send_mode {
                    // Conditional (1) is default and omitted from 0x0C80 (`CRecipeGroupUnit::Save`).
                    let val = (sm != RecipeSendMode::Conditional).then_some(VariantVal::I2(sm.code()));
                    set_or_remove_prop(&mut meta.props, 0x0C85, val);
                    edited_fields.push(format!("send_mode={}", sm.as_vijeo_str()));
                }

                if let Some(gt) = changes.group_type {
                    // Normal (0) is default and omitted from 0x0C80 (`CRecipeGroupUnit::Save`).
                    let val = (gt != RecipeGroupType::Normal).then_some(VariantVal::I2(gt.code()));
                    set_or_remove_prop(&mut meta.props, 0x0C8B, val);
                    edited_fields.push(format!("group_type={}", gt.as_vijeo_str()));
                }

                if let Some(ctrl_opt) = changes.recipe_control_id {
                    // -1 (None) is default and omitted from 0x0C80 (`CRecipeGroupUnit::Save`).
                    let val = ctrl_opt.map(|cid| VariantVal::I2(cid as u16));
                    set_or_remove_prop(&mut meta.props, 0x0C8C, val);
                    edited_fields.push(format!("recipe_control_id={ctrl_opt:?}"));
                }

                if !edited_fields.is_empty() {
                    sort_and_sync_meta(meta);
                    grp.dirty = true;
                }

                if let Some(loc) = changes.data_location {
                    set_manager_download_to(&mut raw_mgr, loc);
                    mgr_dirty = true;
                    edited_fields.push(format!("data_location={}", loc.as_vijeo_str()));
                }

                if edited_fields.is_empty() {
                    outcome.warnings.push(format!("edit_recipe_group on '{group}' had no fields to change"));
                } else {
                    outcome.changes.push(format!(
                        "updated recipe group '{group}': {}",
                        edited_fields.join(", ")
                    ));
                }
            }
            RecipeEditOp::EditManager { changes } => {
                let mut edited = Vec::new();
                if let Some(pid) = &changes.project_identifier {
                    set_manager_project_identifier(&mut raw_mgr, pid)?;
                    mgr_dirty = true;
                    edited.push(format!("project_identifier='{pid}'"));
                }
                if let Some(loc) = changes.download_to {
                    set_manager_download_to(&mut raw_mgr, loc);
                    mgr_dirty = true;
                    edited.push(format!("download_to={}", loc.as_vijeo_str()));
                }
                if edited.is_empty() {
                    outcome.warnings.push("edit_recipe_manager had no fields to change".into());
                } else {
                    outcome.changes.push(format!("updated RecipeGroupManager: {}", edited.join(", ")));
                }
            }
            RecipeEditOp::AddIngredient { group, ingredient } => {
                let label_trimmed = ingredient.label.trim();
                if label_trimmed.is_empty() {
                    return Err(VijeoError::invalid("label", "ingredient label cannot be empty"));
                }

                let gidx = find_group_idx(&groups, group)?;
                let grp_name = groups[gidx].raw.group_name().unwrap_or(group).to_owned();

                let old_ing_count = {
                    let ic = groups[gidx]
                        .raw
                        .ingredients()
                        .ok_or_else(|| VijeoError::Internal(format!("group '{grp_name}' has no 0x0CE4 ingredients chunk")))?;
                    if ic.items.len() >= MAX_INGREDIENTS_PER_GROUP {
                        return Err(VijeoError::invalid(
                            "ingredient",
                            format!(
                                "recipe group '{grp_name}' already has the maximum of {MAX_INGREDIENTS_PER_GROUP} ingredients"
                            ),
                        ));
                    }
                    check_duplicate_ingredient_label(ic, &lang_table, label_trimmed, None, &grp_name)?;
                    ic.items.len()
                };

                let insert_pos = match ingredient.insert_at {
                    Some(pos) if pos > old_ing_count => {
                        return Err(VijeoError::invalid(
                            "insert_at",
                            format!("insert_at {pos} exceeds ingredient count {old_ing_count} in group '{grp_name}'"),
                        ));
                    }
                    Some(pos) => pos,
                    None => old_ing_count,
                };

                // Resolve variable binding and validate/create in TagDatabase if requested.
                let (var_id_str, resolved_dt) =
                    if let Some(var_name) = ingredient.variable.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        let (id_str, dt) = resolve_ingredient_variable(
                            &mut tagdb,
                            &mut tagdb_dirty,
                            target_index,
                            var_name,
                            ingredient.data_type.as_deref(),
                            ingredient.create_variable,
                            label_trimmed,
                        )?;
                        (Some(id_str), Some(dt))
                    } else {
                        if ingredient.create_variable {
                            return Err(VijeoError::invalid(
                                "variable",
                                "variable name is required when create_variable is true",
                            ));
                        }
                        outcome.warnings.push(format!(
                            "ingredient '{label_trimmed}' added to group '{grp_name}' without a bound variable (Vijeo requires a variable to build without Error 4309)"
                        ));
                        (None, ingredient.data_type.clone())
                    };

                let label_id = if lang_table.is_some() {
                    lang_dirty = true;
                    set_or_add_lang_label(&mut lang_table, None, label_trimmed)?
                } else {
                    outcome.warnings.push(format!(
                        "ingredient '{label_trimmed}' added without LangManagerData; label LangID set to 0"
                    ));
                    0
                };

                // Build canonical 0x0CE4 property list for the new ingredient.
                let mut ing_props: Vec<(u16, VariantVal)> = Vec::new();
                if let Some(min) = ingredient.min.as_deref().filter(|s| !s.is_empty()) {
                    ing_props.push((0x0CE5, VariantVal::Bstr(min.to_owned())));
                }
                if let Some(max) = ingredient.max.as_deref().filter(|s| !s.is_empty()) {
                    ing_props.push((0x0CE6, VariantVal::Bstr(max.to_owned())));
                }
                if let Some(vid) = var_id_str {
                    ing_props.push((0x0CE8, VariantVal::Bstr(vid.clone())));
                    ing_props.push((0x0CE9, VariantVal::Bstr(vid)));
                }
                if ingredient.editable == Some(false) {
                    ing_props.push((0x0CEC, VariantVal::I1(0)));
                }
                ing_props.push((0x0CEA, VariantVal::I4(label_id)));
                sort_ingredient_props(&mut ing_props);

                let cell_default = ingredient
                    .default_value
                    .clone()
                    .unwrap_or_else(|| default_cell_value_for_type(resolved_dt.as_deref()));

                let grp = &mut groups[gidx];
                let new_ing_count = {
                    let ic = grp
                        .raw
                        .ingredients_mut()
                        .ok_or_else(|| VijeoError::Internal(format!("group '{grp_name}' has no 0x0CE4 ingredients chunk")))?;
                    ic.items.insert(insert_pos, ing_props);
                    ic.count_val = VariantVal::I4(ic.items.len() as u32);
                    ic.items.len()
                };

                let extended_rows = if let Some(rc) = grp.raw.recipes_mut() {
                    for (pid, val) in &mut rc.header_props {
                        if *pid == 0x0CB7 {
                            *val = VariantVal::I4(new_ing_count as u32);
                        }
                    }
                    for row in &mut rc.items {
                        insert_recipe_cell_at(row, insert_pos, old_ing_count, cell_default.clone());
                    }
                    rc.items.len()
                } else {
                    0
                };

                grp.dirty = true;
                outcome.changes.push(format!(
                    "added ingredient '{label_trimmed}' at index {insert_pos} to group '{grp_name}' (extended {extended_rows} recipe row(s) with default '{cell_default}')"
                ));
            }
            RecipeEditOp::RemoveIngredient { group, ingredient } => {
                let gidx = find_group_idx(&groups, group)?;
                let grp_name = groups[gidx].raw.group_name().unwrap_or(group).to_owned();

                let (ing_idx, removed_label_id, new_ing_count) = {
                    let ic = groups[gidx]
                        .raw
                        .ingredients_mut()
                        .ok_or_else(|| VijeoError::Internal(format!("group '{grp_name}' has no 0x0CE4 ingredients chunk")))?;
                    let idx = resolve_ingredient_index(ic, &lang_table, ingredient, &grp_name)?;
                    if ic.items.len() <= 1 {
                        return Err(VijeoError::invalid(
                            "ingredient",
                            format!(
                                "cannot remove the last ingredient from recipe group '{grp_name}': Vijeo-Designer requires at least 1 ingredient per group (Error 2057)"
                            ),
                        ));
                    }
                    let removed_props = ic.items.remove(idx);
                    ic.count_val = VariantVal::I4(ic.items.len() as u32);
                    let lid = removed_props.iter().find_map(|(pid, val)| match (*pid, val) {
                        (0x0CEA, VariantVal::I4(id)) if *id != 0 && *id != u32::MAX => Some(*id),
                        _ => None,
                    });
                    (idx, lid, ic.items.len())
                };

                let updated_rows = if let Some(rc) = groups[gidx].raw.recipes_mut() {
                    for (pid, val) in &mut rc.header_props {
                        if *pid == 0x0CB7 {
                            *val = VariantVal::I4(new_ing_count as u32);
                        }
                    }
                    for row in &mut rc.items {
                        remove_recipe_cell_at(row, ing_idx);
                    }
                    rc.items.len()
                } else {
                    0
                };

                groups[gidx].dirty = true;

                // Clean up owned LangManagerData entry if no remaining group/ingredient/recipe references it.
                if let Some(lid) = removed_label_id {
                    let still_referenced = groups.iter().any(|g| g.raw.referenced_lang_ids().contains(&lid));
                    if !still_referenced {
                        if let Some((_, table)) = lang_table.as_mut() {
                            if table.has(lid) && table.remove(lid).is_ok() {
                                lang_dirty = true;
                            }
                        }
                    }
                }

                outcome.changes.push(format!(
                    "removed ingredient at index {ing_idx} from group '{grp_name}' (updated {updated_rows} recipe row(s), {new_ing_count} ingredient(s) remaining)"
                ));
            }
            RecipeEditOp::EditIngredient { group, ingredient, changes } => {
                let gidx = find_group_idx(&groups, group)?;
                let grp_name = groups[gidx].raw.group_name().unwrap_or(group).to_owned();

                let ing_idx = {
                    let ic = groups[gidx]
                        .raw
                        .ingredients()
                        .ok_or_else(|| VijeoError::Internal(format!("group '{grp_name}' has no 0x0CE4 ingredients chunk")))?;
                    let idx = resolve_ingredient_index(ic, &lang_table, ingredient, &grp_name)?;
                    if let Some(new_label) = &changes.label {
                        let trimmed = new_label.trim();
                        if trimmed.is_empty() {
                            return Err(VijeoError::invalid("label", "ingredient label cannot be empty"));
                        }
                        check_duplicate_ingredient_label(ic, &lang_table, trimmed, Some(idx), &grp_name)?;
                    }
                    idx
                };

                let current_label = {
                    let ic = groups[gidx].raw.ingredients().unwrap();
                    let lid = ic.items[ing_idx].iter().find_map(|(pid, val)| match (*pid, val) {
                        (0x0CEA, VariantVal::I4(id)) if *id != u32::MAX => Some(*id),
                        _ => None,
                    });
                    changes
                        .label
                        .as_deref()
                        .map(str::trim)
                        .map(str::to_owned)
                        .or_else(|| lid.and_then(|id| lang_table.as_ref().and_then(|(_, t)| t.text(id).map(str::to_owned))))
                        .unwrap_or_else(|| format!("#{ing_idx}"))
                };

                // Pre-validate variable binding or standalone data_type check before mutating.
                let new_var_binding: Option<Option<String>> = match &changes.variable {
                    Some(Some(var_name)) => {
                        let trimmed = var_name.trim();
                        if trimmed.is_empty() {
                            Some(None)
                        } else {
                            let (id_str, _) = resolve_ingredient_variable(
                                &mut tagdb,
                                &mut tagdb_dirty,
                                target_index,
                                trimmed,
                                changes.data_type.as_deref(),
                                false,
                                &current_label,
                            )?;
                            Some(Some(id_str))
                        }
                    }
                    Some(None) => Some(None),
                    None => {
                        if let Some(exp_dt) = changes.data_type.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            let ic = groups[gidx].raw.ingredients().unwrap();
                            let existing_vid = ic.items[ing_idx].iter().find_map(|(pid, val)| match (*pid, val) {
                                (0x0CE8 | 0x0CE9, VariantVal::Bstr(s)) if !s.is_empty() => Some(s.as_str()),
                                _ => None,
                            });
                            let Some(vid) = existing_vid else {
                                return Err(VijeoError::invalid(
                                    "data_type",
                                    format!(
                                        "cannot validate data_type '{exp_dt}' on unbound ingredient '{current_label}'; bind a variable first"
                                    ),
                                ));
                            };
                            let (vname, actual_dt) = resolve_var_info(tagdb.as_ref(), vid);
                            let actual_dt = actual_dt.ok_or_else(|| {
                                VijeoError::Internal(format!(
                                    "cannot resolve existing variable '{vid}' in TagDatabase for ingredient '{current_label}'"
                                ))
                            })?;
                            if !data_types_match(&actual_dt, exp_dt) {
                                return Err(VijeoError::invalid(
                                    "data_type",
                                    format!(
                                        "ingredient '{current_label}' variable '{}' has data type '{actual_dt}', which does not match '{exp_dt}'",
                                        vname.as_deref().unwrap_or(vid)
                                    ),
                                ));
                            }
                        }
                        None
                    }
                };

                let ic = groups[gidx].raw.ingredients_mut().unwrap();
                let item = &mut ic.items[ing_idx];
                let mut edited_fields = Vec::new();

                if let Some(new_label) = &changes.label {
                    let trimmed = new_label.trim();
                    let existing_lid = item.iter().find_map(|(pid, val)| match (*pid, val) {
                        (0x0CEA, VariantVal::I4(id)) if *id != u32::MAX => Some(*id),
                        _ => None,
                    });
                    let lid = set_or_add_lang_label(&mut lang_table, existing_lid, trimmed)?;
                    lang_dirty = true;
                    set_or_remove_prop(item, 0x0CEA, Some(VariantVal::I4(lid)));
                    edited_fields.push(format!("label='{trimmed}'"));
                }

                if let Some(binding_opt) = new_var_binding {
                    match binding_opt {
                        Some(id_str) => {
                            set_or_remove_prop(item, 0x0CE8, Some(VariantVal::Bstr(id_str.clone())));
                            set_or_remove_prop(item, 0x0CE9, Some(VariantVal::Bstr(id_str.clone())));
                            edited_fields.push(format!("variable='{id_str}'"));
                        }
                        None => {
                            set_or_remove_prop(item, 0x0CE8, None);
                            set_or_remove_prop(item, 0x0CE9, None);
                            outcome.warnings.push(format!(
                                "ingredient '{current_label}' in group '{grp_name}' unbound from variable (Vijeo requires a variable to build without Error 4309)"
                            ));
                            edited_fields.push("variable=none".into());
                        }
                    }
                }

                if let Some(min_opt) = &changes.min {
                    let val = min_opt.as_deref().filter(|s| !s.is_empty()).map(|s| VariantVal::Bstr(s.to_owned()));
                    set_or_remove_prop(item, 0x0CE5, val);
                    edited_fields.push(format!("min={min_opt:?}"));
                }

                if let Some(max_opt) = &changes.max {
                    let val = max_opt.as_deref().filter(|s| !s.is_empty()).map(|s| VariantVal::Bstr(s.to_owned()));
                    set_or_remove_prop(item, 0x0CE6, val);
                    edited_fields.push(format!("max={max_opt:?}"));
                }

                if let Some(ed) = changes.editable {
                    // Editable=true is default and omitted from 0x0CE4; false writes 0x0CEC = I1(0).
                    set_or_remove_prop(item, 0x0CEC, (!ed).then_some(VariantVal::I1(0)));
                    edited_fields.push(format!("editable={ed}"));
                }

                if edited_fields.is_empty() {
                    outcome.warnings.push(format!(
                        "edit_ingredient on '{current_label}' in group '{grp_name}' had no fields to change"
                    ));
                } else {
                    sort_ingredient_props(item);
                    groups[gidx].dirty = true;
                    outcome.changes.push(format!(
                        "updated ingredient #{ing_idx} ('{current_label}') in group '{grp_name}': {}",
                        edited_fields.join(", ")
                    ));
                }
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
        for path in &streams_to_remove {
            // Do not remove a stream if a later op in the same batch recreated a group at the same path.
            if !groups.iter().any(|g| &g.stream_path == path) && cfb.exists(path) {
                cfb.remove_stream(path)
                    .map_err(|e| VijeoError::Internal(format!("cannot remove deleted recipe group stream {path}: {e}")))?;
            }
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

    Ok((outcome, deleted_summaries))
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
        if !p.is_file() {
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
        if !p.is_file() {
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
        if !p.is_file() {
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

    #[test]
    fn read_recipes_detailed_decodes_group_and_manager_settings() {
        let p = corpus("cosas/cosas.SwxCF");
        if !p.is_file() {
            return;
        }
        let mut cfb = swx::open_swx(&p).expect("open cosas.SwxCF");
        let det = read_recipes_detailed(&mut cfb, 0).expect("read_recipes_detailed");
        assert_eq!(det.project_identifier, "");
        assert_eq!(det.download_to, RecipeDownloadLocation::SecondaryDrive);
        assert_eq!(det.groups.len(), 3);
        assert_eq!(det.controls.len(), 2);

        let g1 = &det.groups[0];
        assert_eq!(g1.name, "RecipeGroup1");
        assert_eq!(g1.id, 1);
        assert_eq!(g1.group_type, RecipeGroupType::Normal);
        assert!(!g1.is_parison);
        assert_eq!(g1.send_mode, RecipeSendMode::Conditional);
        assert_eq!(g1.access_rights, 0);
        assert_eq!(g1.recipe_control_id, None);
        assert_eq!(g1.folder_id, 1);
        assert_eq!(g1.ingredients.len(), 5);
        assert!(g1.ingredients.iter().all(|i| i.editable));
        assert_eq!(g1.recipes.len(), 7);

        let g3 = &det.groups[2];
        assert_eq!(g3.name, "ParisonGroup3");
        assert_eq!(g3.group_type, RecipeGroupType::Parison);
        assert!(g3.is_parison);
        assert_eq!(g3.recipe_control_id, Some(1));
    }

    #[test]
    fn delete_recipe_group_cleans_manager_stream_lang_and_tagdb_folder() {
        let p = corpus("cosas/cosas.SwxCF");
        if !p.is_file() {
            return;
        }
        let mut cfb = swx::open_swx(&p).expect("open cosas.SwxCF");
        let storage = find_target_storage(&cfb, 0, "/RecipeGroups").unwrap().unwrap();

        // Dry-run must not mutate anything.
        let dry = edit_recipes_offline(
            &mut cfb,
            0,
            &[RecipeEditOp::DeleteGroup { group: "RecipeGroup2".into() }],
            true,
        )
        .unwrap();
        assert_eq!(dry.changes.len(), 1);
        assert_eq!(read_recipes(&mut cfb, 0).unwrap().groups.len(), 3);
        assert!(cfb.exists(format!("{storage}/UniqueName1")));

        // Delete the middle group (RecipeGroup2 -> UniqueName1).
        let del = delete_recipe_group(&mut cfb, 0, "RecipeGroup2").expect("delete RecipeGroup2");
        assert_eq!(del.name, "RecipeGroup2");
        assert_eq!(del.stream_name, "UniqueName1");
        assert_eq!(del.id, 2);
        assert_eq!(del.removed_recipes, 1);
        assert_eq!(del.removed_ingredients, 1);
        assert!(!del.removed_lang_ids.is_empty(), "owned LangManagerData labels should be removed");
        assert!(!cfb.exists(format!("{storage}/UniqueName1")), "deleted stream must be removed from CFB");

        // Verify remaining groups and LangTable integrity.
        let after = read_recipes_detailed(&mut cfb, 0).unwrap();
        let names: Vec<&str> = after.groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, vec!["RecipeGroup1", "ParisonGroup3"]);
        let (_, table) = langdb::load(&mut cfb, 0).unwrap();
        let table = table.unwrap();
        for lid in &del.removed_lang_ids {
            assert!(!table.has(*lid), "deleted label LangID {lid} should be gone");
        }
        assert!(table.has(after.groups[0].label_id.unwrap()));

        // Verify RecipeGroupManager byte-exact roundtrip and 0x0C4E group count = 2.
        let mgr_bytes = swx::stream(&mut cfb, &format!("{storage}/RecipeGroupManager")).unwrap();
        let raw_mgr = parse_recipe_manager_raw(&mgr_bytes).unwrap();
        assert_eq!(serialize_recipe_manager_raw(&raw_mgr), mgr_bytes);
        assert_eq!(u32::from_le_bytes(raw_mgr.trailing_body[38..42].try_into().unwrap()), 2);

        // Delete remaining two groups -> 0 groups: 0x0C20 must be omitted and 0x0C4E count = 0.
        delete_recipe_group(&mut cfb, 0, "RecipeGroup1").unwrap();
        delete_recipe_group(&mut cfb, 0, "ParisonGroup3").unwrap();
        let empty_report = read_recipes_detailed(&mut cfb, 0).unwrap();
        assert!(empty_report.groups.is_empty());
        assert_eq!(empty_report.controls.len(), 2, "RecipeControls must be preserved");

        let mgr_empty = swx::stream(&mut cfb, &format!("{storage}/RecipeGroupManager")).unwrap();
        let raw_empty = parse_recipe_manager_raw(&mgr_empty).unwrap();
        assert_eq!(serialize_recipe_manager_raw(&raw_empty), mgr_empty);
        assert!(
            !raw_empty.props.iter().any(|p| matches!(p, RawManagerProp::Prop(0x0C20 | 0x0C21, _))),
            "0x0C20 and 0x0C21 must be omitted when 0 groups remain"
        );
        assert_eq!(u32::from_le_bytes(raw_empty.trailing_body[38..42].try_into().unwrap()), 0);
    }

    #[test]
    fn ingredient_crud_add_edit_remove_and_row_sync() {
        let p = corpus("cosas/cosas.SwxCF");
        if !p.is_file() {
            return;
        }
        let mut cfb = swx::open_swx(&p).expect("open cosas.SwxCF");

        // Discover an existing non-system scalar variable in cosas.SwxCF.
        let (var_name, var_dt) = {
            let tag = swx::stream(&mut cfb, "/Services/TagDatabase").unwrap();
            let ns = swx::stream(&mut cfb, "/Services/NameServer").unwrap();
            let mut db = TagDb::parse(tag, ns).unwrap();
            db.select(0).unwrap();
            let v = db
                .vars
                .iter()
                .find(|v| {
                    !v.system
                        && is_allowable_scalar_ingredient_type(
                            &db.data_type_name(v.props.iter().find(|p| p.id == tagdb::prop::TYPE).and_then(Prop::int)),
                        )
                })
                .expect("scalar var in cosas.SwxCF");
            let dt = db.data_type_name(v.props.iter().find(|p| p.id == tagdb::prop::TYPE).and_then(Prop::int));
            (v.name.clone(), dt)
        };

        // 1. Type mismatch on existing variable must fail cleanly.
        let wrong_dt = if var_dt.eq_ignore_ascii_case("STRING") { "INT" } else { "STRING" };
        let bad_spec = AddIngredientSpec {
            label: "BadType".into(),
            variable: Some(var_name.clone()),
            data_type: Some(wrong_dt.into()),
            ..Default::default()
        };
        assert!(add_ingredient(&mut cfb, 0, "RecipeGroup1", &bad_spec).is_err());

        // 2. Duplicate label in same group must fail cleanly (Error 2055).
        let dup_spec = AddIngredientSpec { label: "New1".into(), ..Default::default() };
        assert!(add_ingredient(&mut cfb, 0, "RecipeGroup1", &dup_spec).is_err());

        // 3. Insert an ingredient at index 2 with limits, editable=false, variable binding, and default_value.
        let before = read_recipes_detailed(&mut cfb, 0).unwrap();
        let orig_row0 = before.groups[0].recipes[0].values.clone();
        assert_eq!(orig_row0.len(), 5);

        let inserted = add_ingredient(
            &mut cfb,
            0,
            "RecipeGroup1",
            &AddIngredientSpec {
                label: "Pressure_SP".into(),
                variable: Some(var_name.clone()),
                data_type: Some(var_dt.clone()),
                create_variable: false,
                default_value: Some("42".into()),
                min: Some("0".into()),
                max: Some("100".into()),
                editable: Some(false),
                insert_at: Some(2),
            },
        )
        .expect("insert ingredient");
        assert_eq!(inserted.index, 2);
        assert_eq!(inserted.label.as_deref(), Some("Pressure_SP"));
        assert_eq!(inserted.variable.as_deref(), Some(var_name.as_str()));
        assert_eq!(inserted.data_type.as_deref(), Some(var_dt.as_str()));
        assert_eq!(inserted.min.as_deref(), Some("0"));
        assert_eq!(inserted.max.as_deref(), Some("100"));
        assert!(!inserted.editable);

        // Every existing recipe row in RecipeGroup1 must now have 6 values with "42" at column 2.
        let mid = read_recipes_detailed(&mut cfb, 0).unwrap();
        assert_eq!(mid.groups[0].ingredients.len(), 6);
        for row in &mid.groups[0].recipes {
            assert_eq!(row.values.len(), 6);
            assert_eq!(row.values[2], "42");
        }
        assert_eq!(mid.groups[0].recipes[0].values[0], orig_row0[0]);
        assert_eq!(mid.groups[0].recipes[0].values[1], orig_row0[1]);
        assert_eq!(mid.groups[0].recipes[0].values[3], orig_row0[2]);

        // 4. Append an ingredient with create_variable=true (auto-creating a new INT variable).
        let appended = add_ingredient(
            &mut cfb,
            0,
            "RecipeGroup1",
            &AddIngredientSpec {
                label: "AutoSpeed".into(),
                variable: Some("AutoRecipeSpeed".into()),
                data_type: Some("INT".into()),
                create_variable: true,
                default_value: None, // should default to "0" for INT
                min: None,
                max: None,
                editable: None,
                insert_at: None,
            },
        )
        .expect("append ingredient with auto variable");
        assert_eq!(appended.index, 6);
        assert_eq!(appended.variable.as_deref(), Some("AutoRecipeSpeed"));
        assert_eq!(appended.data_type.as_deref(), Some("INT"));
        assert!(appended.editable);

        let after_append = read_recipes_detailed(&mut cfb, 0).unwrap();
        for row in &after_append.groups[0].recipes {
            assert_eq!(row.values.len(), 7);
            assert_eq!(row.values[6], "0");
        }

        // 5. Edit ingredient in place: rename label, update min/max, toggle editable=true, rebind variable.
        let edited = edit_ingredient(
            &mut cfb,
            0,
            "RecipeGroup1",
            &IngredientSelector::Label("Pressure_SP".into()),
            &IngredientChanges {
                label: Some("Pressure_Limit".into()),
                variable: Some(Some("AutoRecipeSpeed".into())),
                data_type: Some("INT".into()),
                min: Some(Some("10".into())),
                max: Some(None),
                editable: Some(true),
            },
        )
        .expect("edit ingredient");
        assert_eq!(edited.index, 2);
        assert_eq!(edited.label.as_deref(), Some("Pressure_Limit"));
        assert_eq!(edited.variable.as_deref(), Some("AutoRecipeSpeed"));
        assert_eq!(edited.min.as_deref(), Some("10"));
        assert_eq!(edited.max, None);
        assert!(edited.editable);

        // Verify byte-exact roundtrip of modified UniqueName0 stream.
        let storage = find_target_storage(&cfb, 0, "/RecipeGroups").unwrap().unwrap();
        let grp_bytes = swx::stream(&mut cfb, &format!("{storage}/UniqueName0")).unwrap();
        let raw_grp = parse_recipe_group_raw("UniqueName0", &grp_bytes).unwrap();
        assert_eq!(serialize_recipe_group_raw(&raw_grp), grp_bytes);

        // 6. Remove the two added ingredients (one by label, one by index) -> rows return to exact original 5 values!
        remove_ingredient(&mut cfb, 0, "RecipeGroup1", &IngredientSelector::Label("Pressure_Limit".into()))
            .expect("remove by label");
        remove_ingredient(&mut cfb, 0, "RecipeGroup1", &IngredientSelector::Index(5))
            .expect("remove by index");
        let restored = read_recipes_detailed(&mut cfb, 0).unwrap();
        assert_eq!(restored.groups[0].ingredients.len(), 5);
        assert_eq!(restored.groups[0].recipes[0].values, orig_row0);

        // 7. Refusing to remove the last ingredient from RecipeGroup2 (which has only 1 ingredient -> Error 2057).
        let err = remove_ingredient(&mut cfb, 0, "RecipeGroup2", &IngredientSelector::Index(0)).unwrap_err();
        assert!(err.to_string().contains("2057") || err.to_string().contains("at least 1"));
    }

    #[test]
    fn edit_recipe_group_and_manager_settings_roundtrip() {
        let p = corpus("cosas/cosas.SwxCF");
        if !p.is_file() {
            return;
        }
        let mut cfb = swx::open_swx(&p).expect("open cosas.SwxCF");

        // Validation guards.
        assert!(edit_recipe_group(
            &mut cfb,
            0,
            "RecipeGroup1",
            &RecipeGroupChanges { access_rights: Some(70_000), ..Default::default() }
        )
        .is_err());
        assert!(edit_recipe_group(
            &mut cfb,
            0,
            "RecipeGroup1",
            &RecipeGroupChanges { id: Some(2), ..Default::default() } // collides with RecipeGroup2
        )
        .is_err());
        assert!(edit_recipe_manager(
            &mut cfb,
            0,
            &RecipeManagerChanges { project_identifier: Some("Bad-Id!".into()), ..Default::default() }
        )
        .is_err());

        // Edit group settings: name, label, id, send_mode=Unconditional, access_rights=5,
        // group_type=Parison, recipe_control_id=Some(0), data_location=OptionalDrive.
        let updated = edit_recipe_group(
            &mut cfb,
            0,
            "RecipeGroup1",
            &RecipeGroupChanges {
                name: Some("BatchGroupA".into()),
                label: Some("Batch Group A".into()),
                id: Some(10),
                send_mode: Some(RecipeSendMode::Unconditional),
                access_rights: Some(5),
                group_type: Some(RecipeGroupType::Parison),
                recipe_control_id: Some(Some(0)),
                data_location: Some(RecipeDownloadLocation::OptionalDrive),
            },
        )
        .expect("edit RecipeGroup1");

        assert_eq!(updated.name, "BatchGroupA");
        assert_eq!(updated.label.as_deref(), Some("Batch Group A"));
        assert_eq!(updated.id, 10);
        assert_eq!(updated.send_mode, RecipeSendMode::Unconditional);
        assert_eq!(updated.access_rights, 5);
        assert_eq!(updated.group_type, RecipeGroupType::Parison);
        assert!(updated.is_parison);
        assert_eq!(updated.recipe_control_id, Some(0));

        // Verify manager settings edit + readback.
        edit_recipe_manager(
            &mut cfb,
            0,
            &RecipeManagerChanges {
                project_identifier: Some("Line01_Prod".into()),
                download_to: Some(RecipeDownloadLocation::MainDrive),
            },
        )
        .expect("edit manager");

        let det = read_recipes_detailed(&mut cfb, 0).unwrap();
        assert_eq!(det.project_identifier, "Line01_Prod");
        assert_eq!(det.download_to, RecipeDownloadLocation::MainDrive);

        // Reset optional group fields back to defaults -> 0x0C84, 0x0C85, 0x0C8B, 0x0C8C must be omitted.
        let reset = edit_recipe_group(
            &mut cfb,
            0,
            "BatchGroupA",
            &RecipeGroupChanges {
                send_mode: Some(RecipeSendMode::Conditional),
                access_rights: Some(0),
                group_type: Some(RecipeGroupType::Normal),
                recipe_control_id: Some(None),
                ..Default::default()
            },
        )
        .expect("reset defaults");
        assert_eq!(reset.send_mode, RecipeSendMode::Conditional);
        assert_eq!(reset.access_rights, 0);
        assert_eq!(reset.group_type, RecipeGroupType::Normal);
        assert!(!reset.is_parison);
        assert_eq!(reset.recipe_control_id, None);

        let storage = find_target_storage(&cfb, 0, "/RecipeGroups").unwrap().unwrap();
        let grp_bytes = swx::stream(&mut cfb, &format!("{storage}/UniqueName0")).unwrap();
        let raw_grp = parse_recipe_group_raw("UniqueName0", &grp_bytes).unwrap();
        assert_eq!(serialize_recipe_group_raw(&raw_grp), grp_bytes);
        let meta = raw_grp.meta().unwrap();
        for omitted_pid in [0x0C84u16, 0x0C85, 0x0C8B, 0x0C8C] {
            assert!(
                !meta.props.iter().any(|(pid, _)| *pid == omitted_pid),
                "default property {omitted_pid:#x} must be omitted from 0x0C80"
            );
        }

        // Verify manager roundtrip byte-exact as well.
        let mgr_bytes = swx::stream(&mut cfb, &format!("{storage}/RecipeGroupManager")).unwrap();
        let raw_mgr = parse_recipe_manager_raw(&mgr_bytes).unwrap();
        assert_eq!(serialize_recipe_manager_raw(&raw_mgr), mgr_bytes);
    }

    #[test]
    fn compound_ingredient_props_i1_and_i4pair_roundtrip_byte_exact() {
        let raw = RawRecipeGroup {
            sub_chunks: vec![
                RawRecipeSubChunk::Meta(RawGroupMeta {
                    version: 4,
                    declared_prop_count: 2,
                    props: vec![
                        (0x0C87, VariantVal::I4(1)),
                        (0x0C82, VariantVal::Bstr("ArrGroup".into())),
                    ],
                    trailing: DEFAULT_META_TRAILING.to_vec(),
                }),
                RawRecipeSubChunk::Recipes(RawRecipesChunk {
                    version: 4,
                    header_props: vec![
                        (0x0CB6, VariantVal::I4(0)),
                        (0x0CB7, VariantVal::I4(2)),
                    ],
                    items: Vec::new(),
                    trailing: Vec::new(),
                }),
                RawRecipeSubChunk::Ingredients(RawIngredientsChunk {
                    version: 4,
                    count_prop_id: 0x0CE7,
                    count_val: VariantVal::I4(2),
                    items: vec![
                        vec![
                            (0x0CE5, VariantVal::Bstr("0".into())),
                            (0x0CE6, VariantVal::Bstr("100".into())),
                            (0x0CEC, VariantVal::I1(0)),
                            (0x0CEA, VariantVal::I4(10)),
                            (0x0CEB, VariantVal::I4Pair(4, 3)),
                        ],
                        vec![
                            (0x0CEA, VariantVal::I4(11)),
                            (0x0CED, VariantVal::I4Pair(0x12, 7)),
                        ],
                    ],
                    trailing: Vec::new(),
                }),
            ],
            outer_trailing: Vec::new(),
            stream_tail: DEFAULT_STREAM_TAIL.to_vec(),
        };

        let bytes = serialize_recipe_group_raw(&raw);
        let parsed = parse_recipe_group_raw("UniqueName0", &bytes).expect("parse synthetic");
        assert_eq!(serialize_recipe_group_raw(&parsed), bytes);

        let mut lang = HashMap::new();
        lang.insert(10, "ArrInt".into());
        lang.insert(11, "ArrStr".into());
        let det = parse_recipe_group_detailed("UniqueName0", &bytes, &lang, None).expect("detailed");
        assert_eq!(det.ingredients.len(), 2);
        assert_eq!(det.ingredients[0].min.as_deref(), Some("0"));
        assert_eq!(det.ingredients[0].max.as_deref(), Some("100"));
        assert!(!det.ingredients[0].editable);
        assert_eq!(det.ingredients[0].sub_index, Some(3));
        assert!(det.ingredients[1].editable);
        assert_eq!(det.ingredients[1].sub_index, Some(7));
    }

    #[test]
    fn enum_parse_and_code_roundtrips() {
        for sm in [RecipeSendMode::Conditional, RecipeSendMode::Unconditional] {
            assert_eq!(RecipeSendMode::from_code(sm.code()), Some(sm));
            assert_eq!(RecipeSendMode::parse_str(sm.as_vijeo_str()), Some(sm));
        }
        assert_eq!(RecipeSendMode::from_code(0), None);
        assert_eq!(RecipeSendMode::from_code(3), None);

        for gt in [RecipeGroupType::Normal, RecipeGroupType::Parison] {
            assert_eq!(RecipeGroupType::from_code(gt.code()), Some(gt));
            assert_eq!(RecipeGroupType::parse_str(gt.as_vijeo_str()), Some(gt));
        }
        assert_eq!(RecipeGroupType::from_code(2), None);

        for loc in [
            RecipeDownloadLocation::MainDrive,
            RecipeDownloadLocation::SecondaryDrive,
            RecipeDownloadLocation::OptionalDrive,
        ] {
            assert_eq!(RecipeDownloadLocation::from_code(loc.code()), Some(loc));
            assert_eq!(RecipeDownloadLocation::parse_str(loc.as_vijeo_str()), Some(loc));
        }
        assert_eq!(RecipeDownloadLocation::from_code(3), None);
    }
}

