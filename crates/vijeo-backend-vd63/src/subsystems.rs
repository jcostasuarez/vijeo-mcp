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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RecipeEditOp {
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DataLogEditOp {
    AddGroup {
        name: String,
        sampling_type: Option<String>,
        interval_sec: Option<u32>,
        deviation: Option<f32>,
        storage_type: Option<String>,
        ram_records: Option<u16>,
        file_limit: Option<String>,
        num_days: Option<u16>,
        num_files_to_keep: Option<u16>,
    },
    SetGroup {
        name: String,
        new_name: Option<String>,
        sampling_type: Option<String>,
        interval_sec: Option<u32>,
        deviation: Option<f32>,
        storage_type: Option<String>,
        ram_records: Option<u16>,
        file_limit: Option<String>,
        num_days: Option<u16>,
        num_files_to_keep: Option<u16>,
    },
    DeleteGroup {
        name: String,
    },
    SetSchedule {
        flush_time: Option<String>,
        start_of_day: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataLogEditOutcome {
    pub changes: Vec<String>,
    pub warnings: Vec<String>,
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
    /// Value of the `/Document` user-database presence flag (`0` when no project-level
    /// `CUserDatabase` is serialized, `1` when present, `None` for truncated headers).
    user_db_flag: Option<u32>,
    has_user_db: bool,
    next_user_id: u32,
    users: Vec<RawUserRecord>,
    suffix: Vec<u8>,
}

fn parse_user_db(doc: &[u8]) -> VijeoResult<ParsedUserDb> {
    let mut r = Reader::new(doc);
    // Document header: 16-byte GUID, 6×u32, 4×CString, 3×u32, f32, u32(has_user_db).
    let header_ok = (|| -> Result<u32, String> {
        r.bytes(16)?;
        for _ in 0..6 {
            r.u32()?;
        }
        for _ in 0..4 {
            r.cstring()?;
        }
        for _ in 0..4 {
            r.u32()?;
        }
        r.u32()
    })();

    let flag = match header_ok {
        Ok(f) => f,
        Err(_) => {
            // Truncated /Document header without serialized user database.
            return Ok(ParsedUserDb {
                prefix: doc.to_vec(),
                user_db_flag: None,
                has_user_db: false,
                next_user_id: 0,
                users: Vec::new(),
                suffix: Vec::new(),
            });
        }
    };

    let prefix = doc[..r.p - 4].to_vec();
    // When has_user_db == 0 (e.g. projects without project-level UserDatabase, where /Document
    // ends at 0x50 with a single trailing u32) or when EOF occurs before next_user_id + user_count,
    // treat as an empty user database rather than failing.
    if flag == 0 || r.left() < 8 {
        return Ok(ParsedUserDb {
            prefix,
            user_db_flag: Some(flag),
            has_user_db: false,
            next_user_id: 0,
            users: Vec::new(),
            suffix: doc[r.p..].to_vec(),
        });
    }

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

    Ok(ParsedUserDb { prefix, user_db_flag: Some(flag), has_user_db: true, next_user_id, users, suffix })
}

fn serialize_user_db(db: &ParsedUserDb) -> Vec<u8> {
    let mut w = Writer::new();
    w.bytes(&db.prefix);
    if !db.has_user_db && db.users.is_empty() {
        if let Some(flag) = db.user_db_flag {
            w.u32(flag);
        }
        w.bytes(&db.suffix);
        return w.o;
    }
    w.u32(db.user_db_flag.filter(|&f| f != 0).unwrap_or(1));
    w.u32(db.next_user_id);
    w.u32(db.users.len() as u32);
    for u in &db.users {
        w.u32(u.id);
        write_cstring(&mut w, &u.name);
        write_cstring(&mut w, &u.description);
        write_cstring(&mut w, &u.password_hash);
    }
    if !db.has_user_db {
        // Upgraded from empty/absent UserDatabase: emit fp_count = 0 before original trailing bytes.
        w.u32(0);
    }
    w.bytes(&db.suffix);
    w.o
}

#[derive(Debug, Clone)]
struct InlineSecurityUser {
    name: String,
    password_hash: String,
    group: String,
}

#[derive(Debug, Clone)]
struct ParsedSecurityManager {
    version: u16,
    key_encrypted: String,
    header_flags: [u8; 25],
    /// `true` when users are stored inline inside `SecurityManagerStream` (target-level security,
    /// where each group carries 7 flag bytes and `/Document` has no `CUserDatabase`);
    /// `false` when users live in `/Document` (project-level security, 8 flag bytes per group).
    inline_users_mode: bool,
    groups: Vec<SecurityGroup>,
    assignments: Vec<(u32, String)>,
    inline_users: Vec<InlineSecurityUser>,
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

    let inline_users_mode = header_flags[0] == 0;
    let group_flag_len = if inline_users_mode { 7 } else { 8 };

    let group_count = r.u8().map_err(|e| VijeoError::Internal(format!("SecurityManagerStream group_count: {e}")))? as usize;
    let mut groups = Vec::with_capacity(group_count);
    for _ in 0..group_count {
        let name = r.bstr().map_err(|e| VijeoError::Internal(format!("SecurityManagerStream group name: {e}")))?;
        let raw = r
            .bytes(group_flag_len)
            .map_err(|e| VijeoError::Internal(format!("SecurityManagerStream group flags: {e}")))?;
        let mut raw_flags = [0u8; 8];
        raw_flags[..group_flag_len].copy_from_slice(raw);
        let level = u16::from_le_bytes([raw_flags[0], raw_flags[1]]);
        groups.push(SecurityGroup { name, level, raw_flags });
    }

    let user_count = r.u8().map_err(|e| VijeoError::Internal(format!("SecurityManagerStream user_count: {e}")))? as usize;
    let mut assignments = Vec::new();
    let mut inline_users = Vec::new();
    if inline_users_mode {
        inline_users.reserve(user_count);
        for _ in 0..user_count {
            let name = r.bstr().map_err(|e| VijeoError::Internal(format!("SecurityManagerStream inline user name: {e}")))?;
            let password_hash = r
                .bstr()
                .map_err(|e| VijeoError::Internal(format!("SecurityManagerStream inline user password: {e}")))?;
            let group = r
                .bstr()
                .map_err(|e| VijeoError::Internal(format!("SecurityManagerStream inline user group: {e}")))?;
            inline_users.push(InlineSecurityUser { name, password_hash, group });
        }
    } else {
        assignments.reserve(user_count);
        for _ in 0..user_count {
            let uid = r.u32().map_err(|e| VijeoError::Internal(format!("SecurityManagerStream user_id: {e}")))?;
            let gname = r.bstr().map_err(|e| VijeoError::Internal(format!("SecurityManagerStream user group: {e}")))?;
            assignments.push((uid, gname));
        }
    }

    let tail = data[r.p..].to_vec();
    let password_policy = parse_password_policy(&tail);

    Ok(ParsedSecurityManager {
        version,
        key_encrypted,
        header_flags,
        inline_users_mode,
        groups,
        assignments,
        inline_users,
        tail,
        password_policy,
    })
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
    let group_flag_len = if mgr.inline_users_mode { 7 } else { 8 };
    w.u8(mgr.groups.len() as u8);
    for g in &mgr.groups {
        w.bstr(&g.name);
        w.bytes(&g.raw_flags[..group_flag_len]);
    }
    if mgr.inline_users_mode {
        w.u8(mgr.inline_users.len() as u8);
        for u in &mgr.inline_users {
            w.bstr(&u.name);
            w.bstr(&u.password_hash);
            w.bstr(&u.group);
        }
    } else {
        w.u8(mgr.assignments.len() as u8);
        for (uid, gname) in &mgr.assignments {
            w.u32(*uid);
            w.bstr(gname);
        }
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
    let (key_encrypted, groups, password_policy, mgr_enabled_flag, inline_users) = match mgr {
        Some(m) => {
            for (uid, gname) in &m.assignments {
                group_by_uid.insert(*uid, gname.clone());
            }
            let inline = if m.inline_users_mode && !m.inline_users.is_empty() {
                Some(m.inline_users)
            } else {
                None
            };
            (m.key_encrypted, m.groups, m.password_policy, m.header_flags[0] != 0, inline)
        }
        None => (String::new(), Vec::new(), None, false, None),
    };

    let users: Vec<SecurityUser> = if let Some(inlines) = inline_users {
        inlines
            .into_iter()
            .enumerate()
            .map(|(idx, u)| {
                let has_password = !u.password_hash.is_empty();
                let group = if u.group.is_empty() { None } else { Some(u.group) };
                SecurityUser {
                    id: idx as u32,
                    name: u.name,
                    description: String::new(),
                    password_hash: u.password_hash,
                    has_password,
                    group,
                }
            })
            .collect()
    } else {
        user_db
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
            .unwrap_or_default()
    };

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
struct RawRecipeManager {
    version: u16,
    declared_prop_count: u16,
    props: Vec<RawManagerProp>,
    trailing_body: Vec<u8>,
    stream_tail: Vec<u8>,
}

fn parse_recipe_manager_raw(data: &[u8]) -> Result<RawRecipeManager, String> {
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

fn serialize_recipe_manager_raw(mgr: &RawRecipeManager) -> Vec<u8> {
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
struct RawRecipeGroup {
    sub_chunks: Vec<RawRecipeSubChunk>,
    outer_trailing: Vec<u8>,
    stream_tail: Vec<u8>,
}

fn parse_recipe_group_raw(stream_name: &str, data: &[u8]) -> Result<RawRecipeGroup, String> {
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

fn serialize_recipe_group_raw(grp: &RawRecipeGroup) -> Vec<u8> {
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
    let storage_path = find_target_storage(cfb, target_index, "/RecipeGroups")?
        .ok_or_else(|| VijeoError::Internal(format!("target {target_index} has no RecipeGroups storage")))?;
    let mgr_path = format!("{storage_path}/RecipeGroupManager");
    let mgr_bytes = swx::stream(cfb, &mgr_path)
        .ok_or_else(|| VijeoError::Internal(format!("missing {mgr_path}")))?;

    let raw_mgr = parse_recipe_manager_raw(&mgr_bytes).map_err(VijeoError::Internal)?;
    if serialize_recipe_manager_raw(&raw_mgr) != mgr_bytes {
        return Err(VijeoError::Internal("RecipeGroupManager failed byte-exact roundtrip verification".into()));
    }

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
        for grp in &groups {
            if grp.dirty {
                let encoded = serialize_recipe_group_raw(&grp.raw);
                swx::write_stream(cfb, &grp.stream_path, &encoded)?;
            }
        }
        if lang_dirty {
            if let Some((lang_path, table)) = &lang_table {
                swx::write_stream(cfb, lang_path, &table.b)?;
            }
        }
    }

    Ok(outcome)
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
// 3b. Data Logging lossless codec & offline CRUD
// ============================================================================

#[derive(Debug, Clone)]
struct RawDataLogTrigger {
    cond: u8,
    trigger_expr: Expr,
    has_status: u8,
    status_expr: Option<Expr>,
}

#[derive(Debug, Clone)]
struct RawDataLogGroup {
    name: String,
    sampling_code: u8,
    deviation_bits: u32,
    trigger: Option<RawDataLogTrigger>,
    interval_seconds: u32,
    storage_code: u8,
    ram_records: u16,
    file_limit_code: u8,
    num_days: u16,
    num_files_to_keep: u16,
    extra: u8,
}

#[derive(Debug, Clone)]
enum RawDataLogTail {
    Structured {
        flush_hour: u8,
        flush_min: u8,
        mid: u8,
        start_hour: u8,
        start_min: u8,
        rest: Vec<u8>,
    },
    Raw(Vec<u8>),
}

#[derive(Debug, Clone)]
struct ParsedDataLogging {
    version: u8,
    flags: u32,
    groups: Vec<RawDataLogGroup>,
    tail: RawDataLogTail,
}

fn parse_data_logging_raw(data: &[u8]) -> Result<ParsedDataLogging, String> {
    let mut r = Reader::new(data);
    let version = r.u8()?;
    let flags = r.u32()?;
    let group_count = r.u8()? as usize;

    let mut groups = Vec::with_capacity(group_count);
    for _ in 0..group_count {
        let name = r.bstr()?;
        let sampling_code = r.u8()?;
        let deviation_bits = r.u32()?;
        let trigger = if sampling_code == 1 {
            let cond = r.u8()?;
            let trigger_expr = Expr::parse(&mut r)?;
            let has_status = r.u8()?;
            let status_expr = if has_status != 0 { Some(Expr::parse(&mut r)?) } else { None };
            Some(RawDataLogTrigger { cond, trigger_expr, has_status, status_expr })
        } else {
            None
        };
        let interval_seconds = r.u32()?;
        let storage_code = r.u8()?;
        let ram_records = r.u16()?;
        let file_limit_code = r.u8()?;
        let num_days = r.u16()?;
        let num_files_to_keep = r.u16()?;
        let extra = r.u8()?;
        r.expect_u32(END_MARK, "DataLoggingGroup end mark")?;

        groups.push(RawDataLogGroup {
            name,
            sampling_code,
            deviation_bits,
            trigger,
            interval_seconds,
            storage_code,
            ram_records,
            file_limit_code,
            num_days,
            num_files_to_keep,
            extra,
        });
    }

    let tail = if r.left() >= 5 {
        let flush_hour = r.u8()?;
        let flush_min = r.u8()?;
        let mid = r.u8()?;
        let start_hour = r.u8()?;
        let start_min = r.u8()?;
        let rest = data[r.p..].to_vec();
        RawDataLogTail::Structured { flush_hour, flush_min, mid, start_hour, start_min, rest }
    } else {
        RawDataLogTail::Raw(data[r.p..].to_vec())
    };

    Ok(ParsedDataLogging { version, flags, groups, tail })
}

fn serialize_data_logging_raw(dl: &ParsedDataLogging) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(dl.version);
    w.u32(dl.flags);
    w.u8(dl.groups.len() as u8);
    for g in &dl.groups {
        w.bstr(&g.name);
        w.u8(g.sampling_code);
        w.u32(g.deviation_bits);
        if g.sampling_code == 1 {
            if let Some(t) = &g.trigger {
                w.u8(t.cond);
                t.trigger_expr.write(&mut w);
                w.u8(t.has_status);
                if let Some(se) = &t.status_expr {
                    se.write(&mut w);
                }
            }
        }
        w.u32(g.interval_seconds);
        w.u8(g.storage_code);
        w.u16(g.ram_records);
        w.u8(g.file_limit_code);
        w.u16(g.num_days);
        w.u16(g.num_files_to_keep);
        w.u8(g.extra);
        w.u32(END_MARK);
    }
    match &dl.tail {
        RawDataLogTail::Structured { flush_hour, flush_min, mid, start_hour, start_min, rest } => {
            w.u8(*flush_hour);
            w.u8(*flush_min);
            w.u8(*mid);
            w.u8(*start_hour);
            w.u8(*start_min);
            w.bytes(rest);
        }
        RawDataLogTail::Raw(raw) => w.bytes(raw),
    }
    w.o
}

fn parse_sampling_type_code(s: &str) -> VijeoResult<u8> {
    match s.to_ascii_lowercase().as_str() {
        "periodic" => Ok(0),
        "trigger" => Ok(1),
        _ => Err(VijeoError::Internal(format!(
            "invalid sampling_type '{s}': expected 'Periodic' or 'Trigger'"
        ))),
    }
}

fn parse_storage_type_code(s: &str) -> VijeoResult<u8> {
    match s.to_ascii_lowercase().as_str() {
        "sram" => Ok(0),
        "file" => Ok(1),
        "sramandfile" | "sram_and_file" | "sram+file" => Ok(2),
        _ => Err(VijeoError::Internal(format!(
            "invalid storage_type '{s}': expected 'SRAM', 'FILE', or 'SRAMANDFILE'"
        ))),
    }
}

fn parse_file_limit_code(s: &str) -> VijeoResult<u8> {
    match s.to_ascii_lowercase().as_str() {
        "days" => Ok(0),
        "records" => Ok(1),
        _ => Err(VijeoError::Internal(format!(
            "invalid file_limit '{s}': expected 'Days' or 'Records'"
        ))),
    }
}

fn parse_hhmm(s: &str) -> VijeoResult<(u8, u8)> {
    let (h_str, m_str) = s
        .split_once(':')
        .ok_or_else(|| VijeoError::Internal(format!("invalid time '{s}': expected HH:MM")))?;
    let h: u8 = h_str
        .parse()
        .map_err(|_| VijeoError::Internal(format!("invalid hour in time '{s}'")))?;
    let m: u8 = m_str
        .parse()
        .map_err(|_| VijeoError::Internal(format!("invalid minute in time '{s}'")))?;
    if h > 23 || m > 59 {
        return Err(VijeoError::Internal(format!(
            "time '{s}' out of range (expected 00:00..23:59)"
        )));
    }
    Ok((h, m))
}

/// Applies offline CRUD operations to Data Logging (`DataLogging/DataLoggingStream`) for `target_index`.
///
/// Verifies byte-exact roundtrip of `DataLoggingStream` before applying any edits.
/// When `dry_run` is `true`, validates and computes all changes without writing to `cfb`.
pub fn edit_data_logging_offline(
    cfb: &mut CompoundFile<Cursor<Vec<u8>>>,
    target_index: usize,
    ops: &[DataLogEditOp],
    dry_run: bool,
) -> VijeoResult<DataLogEditOutcome> {
    let stream_path = find_target_stream(cfb, target_index, "/DataLogging/DataLoggingStream")?
        .ok_or_else(|| VijeoError::Internal(format!("target {target_index} has no DataLoggingStream")))?;
    let orig_bytes = swx::stream(cfb, &stream_path)
        .ok_or_else(|| VijeoError::Internal(format!("missing {stream_path}")))?;

    let mut parsed = parse_data_logging_raw(&orig_bytes).map_err(VijeoError::Internal)?;
    if serialize_data_logging_raw(&parsed) != orig_bytes {
        return Err(VijeoError::Internal(
            "DataLoggingStream failed byte-exact roundtrip verification".into(),
        ));
    }

    let mut outcome = DataLogEditOutcome { changes: Vec::new(), warnings: Vec::new() };
    let mut dirty = false;

    for op in ops {
        match op {
            DataLogEditOp::AddGroup {
                name,
                sampling_type,
                interval_sec,
                deviation,
                storage_type,
                ram_records,
                file_limit,
                num_days,
                num_files_to_keep,
            } => {
                if name.is_empty() {
                    return Err(VijeoError::Internal("data logging group name cannot be empty".into()));
                }
                if parsed.groups.len() >= u8::MAX as usize {
                    return Err(VijeoError::Internal("maximum number of data logging groups (255) reached".into()));
                }
                if parsed.groups.iter().any(|g| g.name == *name) {
                    return Err(VijeoError::Internal(format!("data logging group '{name}' already exists")));
                }

                let sampling_code = match sampling_type.as_deref() {
                    Some(s) => parse_sampling_type_code(s)?,
                    None => 0,
                };
                if sampling_code == 1 {
                    return Err(VijeoError::Internal(format!(
                        "cannot add group '{name}' with Trigger sampling without a trigger expression"
                    )));
                }
                let storage_code = match storage_type.as_deref() {
                    Some(s) => parse_storage_type_code(s)?,
                    None => 2, // SRAMANDFILE
                };
                let file_limit_code = match file_limit.as_deref() {
                    Some(s) => parse_file_limit_code(s)?,
                    None => 0, // Days
                };

                parsed.groups.push(RawDataLogGroup {
                    name: name.clone(),
                    sampling_code,
                    deviation_bits: deviation.unwrap_or(0.0).to_bits(),
                    trigger: None,
                    interval_seconds: interval_sec.unwrap_or(60),
                    storage_code,
                    ram_records: ram_records.unwrap_or(100),
                    file_limit_code,
                    num_days: num_days.unwrap_or(7),
                    num_files_to_keep: num_files_to_keep.unwrap_or(10),
                    extra: 0,
                });
                dirty = true;
                outcome.changes.push(format!("added data logging group '{name}'"));
            }
            DataLogEditOp::SetGroup {
                name,
                new_name,
                sampling_type,
                interval_sec,
                deviation,
                storage_type,
                ram_records,
                file_limit,
                num_days,
                num_files_to_keep,
            } => {
                let idx = parsed
                    .groups
                    .iter()
                    .position(|g| g.name == *name)
                    .ok_or_else(|| VijeoError::Internal(format!("data logging group '{name}' not found")))?;

                if let Some(nn) = new_name {
                    if nn.is_empty() {
                        return Err(VijeoError::Internal("new data logging group name cannot be empty".into()));
                    }
                    if parsed.groups.iter().enumerate().any(|(i, g)| i != idx && g.name == *nn) {
                        return Err(VijeoError::Internal(format!("data logging group '{nn}' already exists")));
                    }
                }

                let new_sampling = sampling_type.as_deref().map(parse_sampling_type_code).transpose()?;
                let new_storage = storage_type.as_deref().map(parse_storage_type_code).transpose()?;
                let new_file_limit = file_limit.as_deref().map(parse_file_limit_code).transpose()?;

                let grp = &mut parsed.groups[idx];
                if let Some(sc) = new_sampling {
                    if sc == 1 && grp.trigger.is_none() {
                        return Err(VijeoError::Internal(format!(
                            "cannot switch group '{name}' to Trigger sampling without a trigger expression"
                        )));
                    }
                    if sc == 0 && grp.sampling_code == 1 {
                        grp.trigger = None;
                        outcome.warnings.push(format!(
                            "group '{name}' switched from Trigger to Periodic; trigger expression removed"
                        ));
                    }
                    grp.sampling_code = sc;
                }
                if let Some(nn) = new_name {
                    grp.name = nn.clone();
                }
                if let Some(iv) = interval_sec {
                    grp.interval_seconds = *iv;
                }
                if let Some(dev) = deviation {
                    grp.deviation_bits = dev.to_bits();
                }
                if let Some(st) = new_storage {
                    grp.storage_code = st;
                }
                if let Some(rr) = ram_records {
                    grp.ram_records = *rr;
                }
                if let Some(fl) = new_file_limit {
                    grp.file_limit_code = fl;
                }
                if let Some(nd) = num_days {
                    grp.num_days = *nd;
                }
                if let Some(nf) = num_files_to_keep {
                    grp.num_files_to_keep = *nf;
                }
                dirty = true;
                outcome.changes.push(format!("updated data logging group '{name}'"));
            }
            DataLogEditOp::DeleteGroup { name } => {
                let pos = parsed
                    .groups
                    .iter()
                    .position(|g| g.name == *name)
                    .ok_or_else(|| VijeoError::Internal(format!("data logging group '{name}' not found")))?;
                parsed.groups.remove(pos);
                dirty = true;
                outcome.changes.push(format!("deleted data logging group '{name}'"));
            }
            DataLogEditOp::SetSchedule { flush_time, start_of_day } => {
                let parsed_flush = flush_time.as_deref().map(parse_hhmm).transpose()?;
                let parsed_start = start_of_day.as_deref().map(parse_hhmm).transpose()?;
                match &mut parsed.tail {
                    RawDataLogTail::Structured { flush_hour, flush_min, start_hour, start_min, .. } => {
                        if let Some((h, m)) = parsed_flush {
                            *flush_hour = h;
                            *flush_min = m;
                            dirty = true;
                            outcome.changes.push(format!("set flush_time to {h:02}:{m:02}"));
                        }
                        if let Some((h, m)) = parsed_start {
                            *start_hour = h;
                            *start_min = m;
                            dirty = true;
                            outcome.changes.push(format!("set start_of_day to {h:02}:{m:02}"));
                        }
                    }
                    RawDataLogTail::Raw(_) => {
                        return Err(VijeoError::Internal(
                            "DataLoggingStream tail is too short to hold schedule fields".into(),
                        ));
                    }
                }
            }
        }
    }

    if !dry_run && dirty {
        let encoded = serialize_data_logging_raw(&parsed);
        swx::write_stream(cfb, &stream_path, &encoded)?;
    }

    Ok(outcome)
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
    }
}
