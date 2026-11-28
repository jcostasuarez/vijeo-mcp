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
//!   `version: u16 (8..=9) | key_encrypted: BSTR | header_flags: [u8; 25] | group_count: u8 | group_count × (name: BSTR, flags: [u8; 8]) | user_count: u8 | user_count × (user_id: u32, group_name: BSTR) | u16(0) | PasswordPolicy | 0x1CED50DA | u8`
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

use std::collections::HashMap;
use std::io::Cursor;

use cfb::CompoundFile;
use serde::{Deserialize, Serialize};
use vijeo_core::{VijeoError, VijeoResult};

use crate::langdb;
use crate::swx;
use crate::widgets::bin::{Reader, Writer};
use crate::widgets::expr::Expr;

type Cfb = CompoundFile<Cursor<Vec<u8>>>;

const END_MARK: u32 = 0x1CED_50DA;
const CHUNK_MAGIC: u32 = 0xEFEF_EFEF;

// ============================================================================
// Public data structures
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecurityReport {
    pub enabled: bool,
    pub key_encrypted: String,
    pub groups: Vec<SecurityGroup>,
    pub users: Vec<SecurityUser>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password_policy: Option<PasswordPolicy>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecurityGroup {
    pub name: String,
    pub level: u16,
    pub raw_flags: [u8; 8],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecurityUser {
    pub id: u32,
    pub name: String,
    pub description: String,
    pub password_hash: String,
    pub has_password: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PasswordPolicy {
    pub expire_after_days: u16,
    pub max_attempts: u32,
    pub min_length: u32,
    pub compare_previous: u32,
    pub min_uppercase: u32,
    pub min_lowercase: u32,
    pub min_digits_or_special: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipesReport {
    pub groups: Vec<RecipeGroup>,
    pub controls: Vec<RecipeControl>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeControl {
    pub name: String,
    pub is_parison: bool,
    pub control_index: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeGroup {
    pub stream_name: String,
    pub id: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub is_parison: bool,
    pub ingredients: Vec<RecipeIngredient>,
    pub recipes: Vec<Recipe>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeIngredient {
    pub index: usize,
    pub label_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recipe {
    pub id: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub values: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataLoggingReport {
    pub flush_time: String,
    pub start_of_day: String,
    pub groups: Vec<DataLogGroup>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataLogGroup {
    pub name: String,
    /// `"Periodic"` or `"Trigger"`.
    pub sampling_type: String,
    pub deviation: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_variable: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_variable: Option<String>,
    pub interval_seconds: u32,
    /// `"SRAM"`, `"FILE"`, or `"SRAMANDFILE"`.
    pub storage_type: String,
    pub ram_records: u16,
    /// `"Days"` or `"Records"`.
    pub file_limit: String,
    pub num_days: u16,
    pub num_files_to_keep: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubsystemsReport {
    pub security: SecurityReport,
    pub recipes: RecipesReport,
    pub data_logging: DataLoggingReport,
}

// ============================================================================
// Password hashing (PFUtility.dll :: CPFUtility::GetSecurityHash)
// ============================================================================

/// Computes the exact 40-character lowercase hex password hash used by Vijeo-Designer 6.3
/// (`PFUtility.dll`, `CPFUtility::GetSecurityHash`).
///
/// Empty passwords are stored unhashed as `""`.
pub fn vijeo_password_hash(password: &str) -> String {
    if password.is_empty() {
        return String::new();
    }
    // CPFUtility::GetSecurityHash iterates over UTF-16 code units and feeds the low byte of each.
    let data: Vec<u8> = password.encode_utf16().map(|u| (u & 0xFF) as u8).collect();
    let bit_len = (data.len() as u32).wrapping_mul(8);

    let mut msg = Vec::with_capacity(((data.len() + 9 + 63) / 64) * 64);
    msg.extend_from_slice(&data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    // Vijeo 6.3 uses a 32-bit DWORD for m_bitCount and shifts it right by 56..0 on x86,
    // which wraps mod 32 and writes the 32-bit big-endian bit length twice.
    msg.extend_from_slice(&bit_len.to_be_bytes());
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut h0: u32 = 0x59A5_2301;
    let mut h1: u32 = 0xEFC2_4989;
    let mut h2: u32 = 0x98EA_DCF4;
    let mut h3: u32 = 0x703C_5413;
    let mut h4: u32 = 0xE3D2_EFF0;

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, slot) in w[..16].iter_mut().enumerate() {
            *slot = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    format!("{h0:08x}{h1:08x}{h2:08x}{h3:08x}{h4:08x}")
}

// ============================================================================
// Internal CFB stream discovery helpers
// ============================================================================

fn target_base(cfb: &Cfb, target_index: usize) -> VijeoResult<String> {
    let storage = swx::target_storages(cfb)
        .into_iter()
        .nth(target_index)
        .ok_or_else(|| VijeoError::Internal(format!("target index {target_index} out of range")))?;
    Ok(format!("/Targets/{storage}"))
}

fn find_target_stream(cfb: &Cfb, target_index: usize, suffix: &str) -> VijeoResult<Option<String>> {
    let base = target_base(cfb, target_index)?;
    let Ok(entries) = cfb.walk_storage(&base) else {
        return Ok(None);
    };
    Ok(entries
        .filter(|e| e.is_stream())
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .find(|p| p.ends_with(suffix)))
}

fn find_target_storage(cfb: &Cfb, target_index: usize, suffix: &str) -> VijeoResult<Option<String>> {
    let base = target_base(cfb, target_index)?;
    let Ok(entries) = cfb.walk_storage(&base) else {
        return Ok(None);
    };
    Ok(entries
        .filter(|e| e.is_storage())
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .find(|p| p.ends_with(suffix)))
}

fn write_cstring(w: &mut Writer, s: &str) {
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
fn read_recipe_bstr(r: &mut Reader) -> Result<String, String> {
    let at = r.p;
    let n = r.u32()? as usize;
    if n == 0 {
        return Ok(String::new());
    }
    if n % 2 != 0 || n > 0x10_0000 {
        return Err(format!("Recipe BSTR invalid length {n} at {at:#x}"));
    }
    let raw = r.bytes(n)?;
    let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    // Strip optional trailing NUL if present.
    let trimmed = if units.last() == Some(&0) { &units[..units.len() - 1] } else { &units[..] };
    String::from_utf16(trimmed).map_err(|_| format!("Recipe BSTR invalid UTF-16 at {at:#x}"))
}

// ============================================================================
// 1. Security / Users decoder & editor
// ============================================================================

#[derive(Debug, Clone)]
struct RawUserRecord {
    id: u32,
    name: String,
    description: String,
    password_hash: String,
}

#[derive(Debug, Clone)]
struct ParsedUserDb {
    prefix: Vec<u8>,
    next_user_id: u32,
    users: Vec<RawUserRecord>,
    suffix: Vec<u8>,
}

fn parse_user_db(doc: &[u8]) -> VijeoResult<ParsedUserDb> {
    let mut r = Reader::new(doc);
    // Document header: 16-byte GUID, 6×u32, 4×CString, 3×u32, f32, u32.
    r.bytes(16).map_err(|e| VijeoError::Internal(format!("/Document header: {e}")))?;
    for _ in 0..6 {
        r.u32().map_err(|e| VijeoError::Internal(format!("/Document header: {e}")))?;
    }
    for _ in 0..4 {
        r.cstring().map_err(|e| VijeoError::Internal(format!("/Document header string: {e}")))?;
    }
    for _ in 0..5 {
        r.u32().map_err(|e| VijeoError::Internal(format!("/Document header tail: {e}")))?;
    }

    let prefix = doc[..r.p].to_vec();
    let next_user_id = r.u32().map_err(|e| VijeoError::Internal(format!("/Document next_user_id: {e}")))?;
    let user_count = r.u32().map_err(|e| VijeoError::Internal(format!("/Document user_count: {e}")))? as usize;
    if user_count > 10_000 {
        return Err(VijeoError::Internal(format!("/Document implausible user_count {user_count}")));
    }

    let mut users = Vec::with_capacity(user_count);
    for _ in 0..user_count {
        let id = r.u32().map_err(|e| VijeoError::Internal(format!("/Document user id: {e}")))?;
        let name = r.cstring().map_err(|e| VijeoError::Internal(format!("/Document user name: {e}")))?;
        let description = r.cstring().map_err(|e| VijeoError::Internal(format!("/Document user desc: {e}")))?;
        let password_hash = r.cstring().map_err(|e| VijeoError::Internal(format!("/Document user pass: {e}")))?;
        users.push(RawUserRecord { id, name, description, password_hash });
    }
    let suffix = doc[r.p..].to_vec();

    Ok(ParsedUserDb { prefix, next_user_id, users, suffix })
}

fn serialize_user_db(db: &ParsedUserDb) -> Vec<u8> {
    let mut w = Writer::new();
    w.bytes(&db.prefix);
    w.u32(db.next_user_id);
    w.u32(db.users.len() as u32);
    for u in &db.users {
        w.u32(u.id);
        write_cstring(&mut w, &u.name);
        write_cstring(&mut w, &u.description);
        write_cstring(&mut w, &u.password_hash);
    }
    w.bytes(&db.suffix);
    w.o
}

#[derive(Debug, Clone)]
struct ParsedSecurityManager {
    version: u16,
    key_encrypted: String,
    header_flags: [u8; 25],
    groups: Vec<SecurityGroup>,
    assignments: Vec<(u32, String)>,
    tail: Vec<u8>,
    password_policy: Option<PasswordPolicy>,
}

fn parse_security_manager(data: &[u8]) -> VijeoResult<ParsedSecurityManager> {
    let mut r = Reader::new(data);
    let version = r.u16().map_err(|e| VijeoError::Internal(format!("SecurityManagerStream version: {e}")))?;
    let key_encrypted = r.bstr().map_err(|e| VijeoError::Internal(format!("SecurityManagerStream key: {e}")))?;
    let flags_slice = r.bytes(25).map_err(|e| VijeoError::Internal(format!("SecurityManagerStream flags: {e}")))?;
    let mut header_flags = [0u8; 25];
    header_flags.copy_from_slice(flags_slice);

    let group_count = r.u8().map_err(|e| VijeoError::Internal(format!("SecurityManagerStream group_count: {e}")))? as usize;
    let mut groups = Vec::with_capacity(group_count);
    for _ in 0..group_count {
        let name = r.bstr().map_err(|e| VijeoError::Internal(format!("SecurityManagerStream group name: {e}")))?;
        let raw = r.bytes(8).map_err(|e| VijeoError::Internal(format!("SecurityManagerStream group flags: {e}")))?;
        let mut raw_flags = [0u8; 8];
        raw_flags.copy_from_slice(raw);
        let level = u16::from_le_bytes([raw_flags[0], raw_flags[1]]);
        groups.push(SecurityGroup { name, level, raw_flags });
    }

    let assign_count = r.u8().map_err(|e| VijeoError::Internal(format!("SecurityManagerStream user_count: {e}")))? as usize;
    let mut assignments = Vec::with_capacity(assign_count);
    for _ in 0..assign_count {
        let uid = r.u32().map_err(|e| VijeoError::Internal(format!("SecurityManagerStream user_id: {e}")))?;
        let gname = r.bstr().map_err(|e| VijeoError::Internal(format!("SecurityManagerStream user group: {e}")))?;
        assignments.push((uid, gname));
    }

    let tail = data[r.p..].to_vec();
    let password_policy = parse_password_policy(&tail);

    Ok(ParsedSecurityManager { version, key_encrypted, header_flags, groups, assignments, tail, password_policy })
}

fn parse_password_policy(tail: &[u8]) -> Option<PasswordPolicy> {
    // Layout: u8(0) | u16(0) | u16(1) | u16 expire_after_days | u16(1) | u32 max_attempts |
    //         u32 min_length | u32 compare_previous | u32 min_upper | u32 min_lower | u32 min_digit | 0x1CED50DA | u8
    if tail.len() < 37 {
        return None;
    }
    let mut r = Reader::new(tail);
    let _pad0 = r.u8().ok()?;
    let _pad1 = r.u16().ok()?;
    let _u1 = r.u16().ok()?;
    let expire_after_days = r.u16().ok()?;
    let _u2 = r.u16().ok()?;
    let max_attempts = r.u32().ok()?;
    let min_length = r.u32().ok()?;
    let compare_previous = r.u32().ok()?;
    let min_uppercase = r.u32().ok()?;
    let min_lowercase = r.u32().ok()?;
    let min_digits_or_special = r.u32().ok()?;
    let mark = r.u32().ok()?;
    if mark != END_MARK {
        return None;
    }
    Some(PasswordPolicy {
        expire_after_days,
        max_attempts,
        min_length,
        compare_previous,
        min_uppercase,
        min_lowercase,
        min_digits_or_special,
    })
}

fn serialize_security_manager(mgr: &ParsedSecurityManager) -> Vec<u8> {
    let mut w = Writer::new();
    w.u16(mgr.version);
    w.bstr(&mgr.key_encrypted);
    w.bytes(&mgr.header_flags);
    w.u8(mgr.groups.len() as u8);
    for g in &mgr.groups {
        w.bstr(&g.name);
        w.bytes(&g.raw_flags);
    }
    w.u8(mgr.assignments.len() as u8);
    for (uid, gname) in &mgr.assignments {
        w.u32(*uid);
        w.bstr(gname);
    }
    w.bytes(&mgr.tail);
    w.o
}

/// Reads Security / Users configuration for `target_index`.
///
/// Combines `/Document` (`CUserDatabase`) with `/Targets/Target N/.../SecurityManagerStorage/SecurityManagerStream`.
/// Returns an empty disabled `SecurityReport` if security is not configured in the target.
pub fn read_security(cfb: &mut Cfb, target_index: usize) -> VijeoResult<SecurityReport> {
    let user_db = swx::stream(cfb, "/Document").map(|b| parse_user_db(&b)).transpose()?;
    let mgr_path = find_target_stream(cfb, target_index, "/SecurityManagerStorage/SecurityManagerStream")?;
    let mgr = mgr_path
        .as_deref()
        .and_then(|p| swx::stream(cfb, p))
        .map(|b| parse_security_manager(&b))
        .transpose()?;

    let mut group_by_uid: HashMap<u32, String> = HashMap::new();
    let (key_encrypted, groups, password_policy, mgr_enabled_flag) = match mgr {
        Some(m) => {
            for (uid, gname) in &m.assignments {
                group_by_uid.insert(*uid, gname.clone());
            }
            (m.key_encrypted, m.groups, m.password_policy, m.header_flags[0] != 0)
        }
        None => (String::new(), Vec::new(), None, false),
    };

    let users: Vec<SecurityUser> = user_db
        .map(|db| {
            db.users
                .into_iter()
                .map(|u| {
                    let has_password = !u.password_hash.is_empty();
                    let group = group_by_uid.get(&u.id).cloned();
                    SecurityUser {
                        id: u.id,
                        name: u.name,
                        description: u.description,
                        password_hash: u.password_hash,
                        has_password,
                        group,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let enabled = mgr_enabled_flag || !groups.is_empty() || !users.is_empty();
    Ok(SecurityReport { enabled, key_encrypted, groups, users, password_policy })
}

/// Adds a user to `/Document` (`CUserDatabase`) and optionally assigns them to a security group in
/// `SecurityManagerStream` for `target_index`.
pub fn add_user(
    cfb: &mut Cfb,
    target_index: usize,
    name: &str,
    password: &str,
    description: &str,
    group: Option<&str>,
) -> VijeoResult<SecurityUser> {
    if name.is_empty() {
        return Err(VijeoError::Internal("user name cannot be empty".into()));
    }
    let doc_bytes = swx::stream(cfb, "/Document").ok_or_else(|| VijeoError::Internal("missing /Document stream".into()))?;
    let mut db = parse_user_db(&doc_bytes)?;
    if db.users.iter().any(|u| u.name.eq_ignore_ascii_case(name)) {
        return Err(VijeoError::Internal(format!("user '{name}' already exists")));
    }

    let id = db.next_user_id;
    db.next_user_id = db.next_user_id.saturating_add(1);
    let password_hash = vijeo_password_hash(password);
    db.users.push(RawUserRecord {
        id,
        name: name.to_owned(),
        description: description.to_owned(),
        password_hash: password_hash.clone(),
    });
    swx::write_stream(cfb, "/Document", &serialize_user_db(&db))?;

    if let Some(gname) = group {
        let mgr_path = find_target_stream(cfb, target_index, "/SecurityManagerStorage/SecurityManagerStream")?
            .ok_or_else(|| VijeoError::Internal("target has no SecurityManagerStream".into()))?;
        let mgr_bytes = swx::stream(cfb, &mgr_path).ok_or_else(|| VijeoError::Internal("failed to read SecurityManagerStream".into()))?;
        let mut mgr = parse_security_manager(&mgr_bytes)?;
        if !mgr.groups.iter().any(|g| g.name == gname) {
            return Err(VijeoError::Internal(format!("security group '{gname}' not found")));
        }
        mgr.assignments.push((id, gname.to_owned()));
        swx::write_stream(cfb, &mgr_path, &serialize_security_manager(&mgr))?;
    }

    Ok(SecurityUser {
        id,
        name: name.to_owned(),
        description: description.to_owned(),
        has_password: !password_hash.is_empty(),
        password_hash,
        group: group.map(str::to_owned),
    })
}

/// Updates an existing user's password, description, and/or security group assignment.
///
/// - `password`: `Some("")` clears the password; `Some(pw)` hashes and sets it; `None` keeps existing.
/// - `description`: `Some(desc)` replaces description; `None` keeps existing.
/// - `group`: `Some(Some(g))` assigns group `g`; `Some(None)` removes group assignment; `None` keeps existing.
pub fn set_user(
    cfb: &mut Cfb,
    target_index: usize,
    name: &str,
    password: Option<&str>,
    description: Option<&str>,
    group: Option<Option<&str>>,
) -> VijeoResult<SecurityUser> {
    let doc_bytes = swx::stream(cfb, "/Document").ok_or_else(|| VijeoError::Internal("missing /Document stream".into()))?;
    let mut db = parse_user_db(&doc_bytes)?;
    let rec = db
        .users
        .iter_mut()
        .find(|u| u.name == name)
        .ok_or_else(|| VijeoError::Internal(format!("user '{name}' not found")))?;

    if let Some(pw) = password {
        rec.password_hash = vijeo_password_hash(pw);
    }
    if let Some(desc) = description {
        rec.description = desc.to_owned();
    }
    let updated = rec.clone();
    swx::write_stream(cfb, "/Document", &serialize_user_db(&db))?;

    let mut final_group = None;
    if let Some(mgr_path) = find_target_stream(cfb, target_index, "/SecurityManagerStorage/SecurityManagerStream")? {
        if let Some(mgr_bytes) = swx::stream(cfb, &mgr_path) {
            let mut mgr = parse_security_manager(&mgr_bytes)?;
            if let Some(group_opt) = group {
                mgr.assignments.retain(|(uid, _)| *uid != updated.id);
                if let Some(gname) = group_opt {
                    if !mgr.groups.iter().any(|g| g.name == gname) {
                        return Err(VijeoError::Internal(format!("security group '{gname}' not found")));
                    }
                    mgr.assignments.push((updated.id, gname.to_owned()));
                    final_group = Some(gname.to_owned());
                }
                swx::write_stream(cfb, &mgr_path, &serialize_security_manager(&mgr))?;
            } else {
                final_group = mgr.assignments.iter().find(|(uid, _)| *uid == updated.id).map(|(_, g)| g.clone());
            }
        }
    } else if matches!(group, Some(Some(_))) {
        return Err(VijeoError::Internal("target has no SecurityManagerStream".into()));
    }

    Ok(SecurityUser {
        id: updated.id,
        name: updated.name,
        description: updated.description,
        has_password: !updated.password_hash.is_empty(),
        password_hash: updated.password_hash,
        group: final_group,
    })
}

/// Removes a user from `/Document` and any group assignment in `SecurityManagerStream`.
/// Returns `Ok(true)` if the user existed and was removed, or `Ok(false)` if not found.
pub fn remove_user(cfb: &mut Cfb, target_index: usize, name: &str) -> VijeoResult<bool> {
    let doc_bytes = swx::stream(cfb, "/Document").ok_or_else(|| VijeoError::Internal("missing /Document stream".into()))?;
    let mut db = parse_user_db(&doc_bytes)?;
    let Some(pos) = db.users.iter().position(|u| u.name == name) else {
        return Ok(false);
    };
    let removed = db.users.remove(pos);
    swx::write_stream(cfb, "/Document", &serialize_user_db(&db))?;

    if let Some(mgr_path) = find_target_stream(cfb, target_index, "/SecurityManagerStorage/SecurityManagerStream")? {
        if let Some(mgr_bytes) = swx::stream(cfb, &mgr_path) {
            let mut mgr = parse_security_manager(&mgr_bytes)?;
            let before = mgr.assignments.len();
            mgr.assignments.retain(|(uid, _)| *uid != removed.id);
            if mgr.assignments.len() != before {
                swx::write_stream(cfb, &mgr_path, &serialize_security_manager(&mgr))?;
            }
        }
    }
    Ok(true)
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
// 3. Data Logging decoder
// ============================================================================

fn sampling_type_name(code: u8) -> String {
    match code {
        0 => "Periodic".to_owned(),
        1 => "Trigger".to_owned(),
        other => format!("Unknown({other})"),
    }
}

fn trigger_condition_name(code: u8) -> String {
    match code {
        0 => "WhenTrue".to_owned(),
        1 => "WhenFalse".to_owned(),
        2 => "OnDataChange".to_owned(),
        other => format!("Unknown({other})"),
    }
}

fn storage_type_name(code: u8) -> String {
    match code {
        0 => "SRAM".to_owned(),
        1 => "FILE".to_owned(),
        2 => "SRAMANDFILE".to_owned(),
        other => format!("Unknown({other})"),
    }
}

fn file_limit_name(code: u8) -> String {
    match code {
        0 => "Days".to_owned(),
        1 => "Records".to_owned(),
        other => format!("Unknown({other})"),
    }
}

fn expr_display(expr: &Expr) -> String {
    if !expr.compiled.is_empty() {
        expr.compiled.clone()
    } else {
        expr.raw.clone()
    }
}

fn parse_data_logging(data: &[u8]) -> Result<DataLoggingReport, String> {
    let mut r = Reader::new(data);
    let _ver = r.u8()?;
    let _flags = r.u32()?;
    let group_count = r.u8()? as usize;

    let mut groups = Vec::with_capacity(group_count);
    for _ in 0..group_count {
        let name = r.bstr()?;
        let sampling_code = r.u8()?;
        let deviation = r.f32()?;

        let (trigger_condition, trigger_variable, status_variable) = if sampling_code == 1 {
            let cond = trigger_condition_name(r.u8()?);
            let trig = Expr::parse(&mut r)?;
            let has_status = r.u8()?;
            let status = if has_status != 0 { Some(expr_display(&Expr::parse(&mut r)?)) } else { None };
            (Some(cond), Some(expr_display(&trig)), status)
        } else {
            (None, None, None)
        };

        let interval_seconds = r.u32()?;
        let storage_type = storage_type_name(r.u8()?);
        let ram_records = r.u16()?;
        let file_limit = file_limit_name(r.u8()?);
        let num_days = r.u16()?;
        let num_files_to_keep = r.u16()?;
        let _extra = r.u8()?;
        r.expect_u32(END_MARK, "DataLoggingGroup end mark")?;

        groups.push(DataLogGroup {
            name,
            sampling_type: sampling_type_name(sampling_code),
            deviation,
            trigger_condition,
            trigger_variable,
            status_variable,
            interval_seconds,
            storage_type,
            ram_records,
            file_limit,
            num_days,
            num_files_to_keep,
        });
    }

    let (flush_time, start_of_day) = if r.left() >= 5 {
        let fh = r.u8()?;
        let fm = r.u8()?;
        let _u = r.u8()?;
        let sh = r.u8()?;
        let sm = r.u8()?;
        (format!("{fh:02}:{fm:02}"), format!("{sh:02}:{sm:02}"))
    } else {
        ("00:00".to_owned(), "00:00".to_owned())
    };

    Ok(DataLoggingReport { flush_time, start_of_day, groups })
}

/// Reads Data Logging configuration (`DataLogging/DataLoggingStream`) for `target_index`.
pub fn read_data_logging(cfb: &mut Cfb, target_index: usize) -> VijeoResult<DataLoggingReport> {
    let Some(path) = find_target_stream(cfb, target_index, "/DataLogging/DataLoggingStream")? else {
        return Ok(DataLoggingReport {
            flush_time: "00:00".to_owned(),
            start_of_day: "00:00".to_owned(),
            groups: Vec::new(),
        });
    };
    let Some(bytes) = swx::stream(cfb, &path) else {
        return Ok(DataLoggingReport {
            flush_time: "00:00".to_owned(),
            start_of_day: "00:00".to_owned(),
            groups: Vec::new(),
        });
    };
    parse_data_logging(&bytes).map_err(VijeoError::Internal)
}

// ============================================================================
// 4. Unified helper
// ============================================================================

/// Reads Security, Recipes, and Data Logging subsystems for `target_index` in one call.
pub fn read_subsystems(cfb: &mut Cfb, target_index: usize) -> VijeoResult<SubsystemsReport> {
    Ok(SubsystemsReport {
        security: read_security(cfb, target_index)?,
        recipes: read_recipes(cfb, target_index)?,
        data_logging: read_data_logging(cfb, target_index)?,
    })
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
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
}
