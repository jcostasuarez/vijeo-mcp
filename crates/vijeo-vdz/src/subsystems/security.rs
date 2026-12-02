//! Security / Users decoder, password hashing, and editor.

use std::collections::HashMap;

use vijeo_core::{
    PasswordPolicy, SecurityConfig, SecurityGroup, SecurityReport, SecurityUser, VijeoError, VijeoResult,
    SECURITY_PANEL_LOGIN,
};

use crate::swx;
use crate::widgets::bin::{Reader, Writer};

use super::{find_target_storage, find_target_stream, target_base, write_cstring, Cfb, END_MARK};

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

    let mut msg = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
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

    for chunk in msg.as_chunks::<64>().0 {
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
// 1. Security / Users decoder & editor
// ============================================================================

#[derive(Debug, Clone)]
pub(super) struct RawUserRecord {
    id: u32,
    name: String,
    description: String,
    password_hash: String,
}

#[derive(Debug, Clone)]
pub(super) struct ParsedUserDb {
    prefix: Vec<u8>,
    /// Value of the `/Document` user-database presence flag (`0` when no project-level
    /// `CUserDatabase` is serialized, `1` when present, `None` for truncated headers).
    user_db_flag: Option<u32>,
    pub(super) has_user_db: bool,
    next_user_id: u32,
    pub(super) users: Vec<RawUserRecord>,
    suffix: Vec<u8>,
}

pub(super) fn parse_user_db(doc: &[u8]) -> VijeoResult<ParsedUserDb> {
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

pub(super) fn serialize_user_db(db: &ParsedUserDb) -> Vec<u8> {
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
pub(super) struct InlineSecurityUser {
    name: String,
    password_hash: String,
    group: String,
}

#[derive(Debug, Clone)]
pub(super) struct ParsedSecurityManager {
    version: u16,
    key_encrypted: String,
    header_flags: [u8; 25],
    /// `true` when users are stored inline inside `SecurityManagerStream` (target-level security,
    /// where each group carries 7 flag bytes and `/Document` has no `CUserDatabase`);
    /// `false` when users live in `/Document` (project-level security, 8 flag bytes per group).
    pub(super) inline_users_mode: bool,
    groups: Vec<SecurityGroup>,
    assignments: Vec<(u32, String)>,
    inline_users: Vec<InlineSecurityUser>,
    tail: Vec<u8>,
    password_policy: Option<PasswordPolicy>,
}

pub(super) fn parse_security_manager(data: &[u8]) -> VijeoResult<ParsedSecurityManager> {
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

pub(super) fn serialize_security_manager(mgr: &ParsedSecurityManager) -> Vec<u8> {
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

fn decode_security_config(hf: &[u8; 25]) -> SecurityConfig {
    let target_security_enabled = hf[4] != 0;
    let inactivity_timeout_enabled = (hf[5] & 1) != 0;
    let mode = if hf[6] == 1 { "level" } else { "group" }.to_owned();
    let inactivity_timeout_minutes = u16::from_le_bytes([hf[7], hf[8]]);
    let unsecured_raw = u32::from_le_bytes([hf[9], hf[10], hf[11], hf[12]]);
    let secured_raw = u32::from_le_bytes([hf[13], hf[14], hf[15], hf[16]]);
    let obj_raw = u32::from_le_bytes([hf[17], hf[18], hf[19], hf[20]]);

    let (secured_panel_action, secured_panel_id) = if secured_raw == SECURITY_PANEL_LOGIN || secured_raw == 0 {
        ("login_panel".to_owned(), None)
    } else {
        ("panel".to_owned(), Some(secured_raw))
    };
    let (unsecured_panel_action, unsecured_panel_id) = match unsecured_raw {
        SECURITY_PANEL_LOGIN => ("login_panel".to_owned(), None),
        0 => ("no_change".to_owned(), None),
        id => ("panel".to_owned(), Some(id)),
    };
    let (secured_object_action, secured_object_panel_id) = match obj_raw {
        SECURITY_PANEL_LOGIN => ("login_panel".to_owned(), None),
        0 => ("no_change".to_owned(), None),
        id => ("panel".to_owned(), Some(id)),
    };
    SecurityConfig {
        target_security_enabled,
        mode,
        inactivity_timeout_enabled,
        inactivity_timeout_minutes,
        secured_panel_action,
        secured_panel_id,
        unsecured_panel_action,
        unsecured_panel_id,
        secured_object_action,
        secured_object_panel_id,
    }
}

/// Requested updates to target-level security settings (`SecurityManagerStream` `header_flags[4..21]`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecurityConfigChanges {
    pub target_security_enabled: Option<bool>,
    pub mode: Option<String>,
    pub inactivity_timeout_enabled: Option<bool>,
    pub inactivity_timeout_minutes: Option<u16>,
    pub secured_panel_action: Option<String>,
    pub secured_panel_id: Option<u32>,
    pub unsecured_panel_action: Option<String>,
    pub unsecured_panel_id: Option<u32>,
    pub secured_object_action: Option<String>,
    pub secured_object_panel_id: Option<u32>,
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
    let (key_encrypted, groups, config, password_policy, mgr_enabled_flag, inline_users) = match mgr {
        Some(m) => {
            for (uid, gname) in &m.assignments {
                group_by_uid.insert(*uid, gname.clone());
            }
            let inline = if m.inline_users_mode && !m.inline_users.is_empty() {
                Some(m.inline_users)
            } else {
                None
            };
            let cfg = decode_security_config(&m.header_flags);
            let active = m.header_flags[0] != 0 || cfg.target_security_enabled;
            (m.key_encrypted, m.groups, Some(cfg), m.password_policy, active, inline)
        }
        None => (String::new(), Vec::new(), None, None, false, None),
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
    Ok(SecurityReport { enabled, key_encrypted, groups, users, config, password_policy })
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

    let id = if !db.has_user_db && db.next_user_id == 0 { 1 } else { db.next_user_id };
    db.next_user_id = id.saturating_add(1);
    let password_hash = vijeo_password_hash(password);
    db.users.push(RawUserRecord {
        id,
        name: name.to_owned(),
        description: description.to_owned(),
        password_hash: password_hash.clone(),
    });
    swx::write_stream(cfb, "/Document", &serialize_user_db(&db))?;

    let mut assigned_group = None;
    if let Some(gname) = group {
        let mgr_path = find_target_stream(cfb, target_index, "/SecurityManagerStorage/SecurityManagerStream")?
            .ok_or_else(|| VijeoError::Internal("target has no SecurityManagerStream".into()))?;
        let mgr_bytes = swx::stream(cfb, &mgr_path).ok_or_else(|| VijeoError::Internal("failed to read SecurityManagerStream".into()))?;
        let mut mgr = parse_security_manager(&mgr_bytes)?;
        let canonical = mgr
            .groups
            .iter()
            .find(|g| g.name.eq_ignore_ascii_case(gname))
            .map(|g| g.name.clone())
            .ok_or_else(|| {
                let hint = vijeo_core::format_suggestions(gname, mgr.groups.iter().map(|g| g.name.as_str()));
                VijeoError::Internal(format!("security group '{gname}' not found{hint}"))
            })?;
        mgr.assignments.push((id, canonical.clone()));
        swx::write_stream(cfb, &mgr_path, &serialize_security_manager(&mgr))?;
        assigned_group = Some(canonical);
    }

    Ok(SecurityUser {
        id,
        name: name.to_owned(),
        description: description.to_owned(),
        has_password: !password_hash.is_empty(),
        password_hash,
        group: assigned_group,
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

fn default_security_manager() -> ParsedSecurityManager {
    let mut header_flags = [0u8; 25];
    // header_flags[0] = 1 -> project-level security enabled (users stored in /Document, 8-byte group flags).
    header_flags[0] = 1;

    let mut w = Writer::new();
    w.u8(0); // pad0
    w.u16(0); // pad1
    w.u16(1); // u1
    w.u16(0); // expire_after_days
    w.u16(1); // u2
    w.u32(0); // max_attempts
    w.u32(0); // min_length
    w.u32(0); // compare_previous
    w.u32(0); // min_uppercase
    w.u32(0); // min_lowercase
    w.u32(0); // min_digits_or_special
    w.u32(END_MARK);
    w.u8(0);
    let tail = w.o;
    let password_policy = parse_password_policy(&tail);

    ParsedSecurityManager {
        version: 9,
        key_encrypted: String::new(),
        header_flags,
        inline_users_mode: false,
        groups: Vec::new(),
        assignments: Vec::new(),
        inline_users: Vec::new(),
        tail,
        password_policy,
    }
}

fn ensure_security_manager(cfb: &mut Cfb, target_index: usize) -> VijeoResult<(String, ParsedSecurityManager)> {
    if let Some(mgr_path) = find_target_stream(cfb, target_index, "/SecurityManagerStorage/SecurityManagerStream")? {
        if let Some(mgr_bytes) = swx::stream(cfb, &mgr_path) {
            return Ok((mgr_path, parse_security_manager(&mgr_bytes)?));
        }
    }

    let base = target_base(cfb, target_index)?;
    // Prefer the component storage that already hosts HMI managers (DataLogging / RecipeGroups),
    // falling back to the first `Component *` storage or target root for minimal CFBs.
    let parent = if let Some(dl) = find_target_stream(cfb, target_index, "/DataLogging/DataLoggingStream")? {
        dl.strip_suffix("/DataLogging/DataLoggingStream").unwrap_or(&base).to_owned()
    } else if let Some(rg) = find_target_storage(cfb, target_index, "/RecipeGroups")? {
        rg.strip_suffix("/RecipeGroups").unwrap_or(&base).to_owned()
    } else if let Ok(entries) = cfb.read_storage(&base) {
        entries
            .filter(|e| e.is_storage() && e.name().starts_with("Component "))
            .map(|e| format!("{base}/{}", e.name()))
            .next()
            .unwrap_or_else(|| base.clone())
    } else {
        base.clone()
    };

    let storage_path = format!("{parent}/SecurityManagerStorage");
    if !cfb.is_storage(&storage_path) {
        cfb.create_storage_all(&storage_path)
            .map_err(|e| VijeoError::Internal(format!("could not create {storage_path}: {e}")))?;
    }
    let stream_path = format!("{storage_path}/SecurityManagerStream");
    Ok((stream_path, default_security_manager()))
}

/// Adds a security group to `SecurityManagerStream` for `target_index`, initializing the stream
/// in project-level mode if security was not yet configured on the target.
pub fn add_group(cfb: &mut Cfb, target_index: usize, name: &str, level: Option<u16>) -> VijeoResult<SecurityGroup> {
    let name = name.trim();
    if name.is_empty() {
        return Err(VijeoError::Internal("security group name cannot be empty".into()));
    }
    let (mgr_path, mut mgr) = ensure_security_manager(cfb, target_index)?;
    if mgr.groups.iter().any(|g| g.name.eq_ignore_ascii_case(name)) {
        return Err(VijeoError::Internal(format!("security group '{name}' already exists")));
    }
    if mgr.groups.len() >= usize::from(u8::MAX) {
        return Err(VijeoError::Internal("maximum number of security groups (255) reached".into()));
    }
    // Upgrade an empty disabled stream from inline-users mode to project-level mode so /Document users can be assigned.
    if mgr.inline_users_mode && mgr.inline_users.is_empty() && mgr.groups.is_empty() {
        mgr.inline_users_mode = false;
        mgr.header_flags[0] = 1;
    }

    let lvl = level.unwrap_or(1);
    let mut raw_flags = [0u8; 8];
    raw_flags[0..2].copy_from_slice(&lvl.to_le_bytes());
    let group = SecurityGroup { name: name.to_owned(), level: lvl, raw_flags };
    mgr.groups.push(group.clone());
    swx::write_stream(cfb, &mgr_path, &serialize_security_manager(&mgr))?;
    Ok(group)
}

/// Removes a security group from `SecurityManagerStream` for `target_index` and clears any user
/// assignments referencing it. Returns `Ok(true)` if the group existed and was removed.
pub fn remove_group(cfb: &mut Cfb, target_index: usize, name: &str) -> VijeoResult<bool> {
    let name = name.trim();
    let Some(mgr_path) = find_target_stream(cfb, target_index, "/SecurityManagerStorage/SecurityManagerStream")? else {
        return Ok(false);
    };
    let Some(mgr_bytes) = swx::stream(cfb, &mgr_path) else {
        return Ok(false);
    };
    let mut mgr = parse_security_manager(&mgr_bytes)?;
    let Some(pos) = mgr.groups.iter().position(|g| g.name.eq_ignore_ascii_case(name)) else {
        return Ok(false);
    };
    let removed = mgr.groups.remove(pos);
    mgr.assignments.retain(|(_, g)| !g.eq_ignore_ascii_case(&removed.name));
    for u in &mut mgr.inline_users {
        if u.group.eq_ignore_ascii_case(&removed.name) {
            u.group.clear();
        }
    }
    swx::write_stream(cfb, &mgr_path, &serialize_security_manager(&mgr))?;
    Ok(true)
}

fn resolve_panel_action_field(
    field_name: &str,
    action: Option<&str>,
    panel_id: Option<u32>,
    allow_no_change: bool,
    valid_base_ids: &[u32],
) -> VijeoResult<Option<u32>> {
    if action.is_none() && panel_id.is_none() {
        return Ok(None);
    }
    let check_panel = |id: u32| -> VijeoResult<u32> {
        if id == 0 || id >= 10_000 {
            return Err(VijeoError::invalid(
                field_name,
                format!("panel ID {id} is not a valid base panel ID (expected 1..9999)"),
            ));
        }
        if !valid_base_ids.is_empty() && !valid_base_ids.contains(&id) {
            return Err(VijeoError::invalid(
                field_name,
                format!("base panel P{id} does not exist in target (available: {valid_base_ids:?})"),
            ));
        }
        Ok(id)
    };
    match (action.map(|a| a.trim().to_ascii_lowercase()), panel_id) {
        (Some(a), None) => match a.as_str() {
            "login_panel" | "loginpanel" | "login" => Ok(Some(SECURITY_PANEL_LOGIN)),
            "no_change" | "nochange" | "none" if allow_no_change => Ok(Some(0)),
            "panel" => Err(VijeoError::invalid(
                field_name,
                format!("{field_name} action 'panel' requires a panel ID"),
            )),
            other => {
                let allowed = if allow_no_change { "login_panel, no_change, panel" } else { "login_panel, panel" };
                Err(VijeoError::invalid(field_name, format!("invalid action '{other}' (expected: {allowed})")))
            }
        },
        (None, Some(id)) => Ok(Some(check_panel(id)?)),
        (Some(a), Some(id)) => match a.as_str() {
            "panel" => Ok(Some(check_panel(id)?)),
            other => Err(VijeoError::invalid(
                field_name,
                format!("cannot specify panel ID {id} with action '{other}' (use action 'panel' or omit action)"),
            )),
        },
        (None, None) => Ok(None),
    }
}

/// Updates target-level security settings in `SecurityManagerStream` (`header_flags[4..21]`):
/// `target_security_enabled`, `mode`, `inactivity_timeout_enabled`/`minutes`, and logout/touch panels
/// (`secured_panel_id`, `unsecured_panel_id`, `secured_object_panel_id`).
/// Validates any specified base panel ID against the target's existing base panels.
pub fn set_security_config(
    cfb: &mut Cfb,
    target_index: usize,
    changes: &SecurityConfigChanges,
) -> VijeoResult<(SecurityConfig, Vec<String>)> {
    let valid_base_ids: Vec<u32> = crate::screens::list_screens(cfb, target_index, false)
        .into_iter()
        .filter(|s| s.group == crate::screens::BASE)
        .map(|s| s.id)
        .collect();

    let (mgr_path, mut mgr) = ensure_security_manager(cfb, target_index)?;
    let before = decode_security_config(&mgr.header_flags);
    let mut log = Vec::new();

    if let Some(en) = changes.target_security_enabled {
        mgr.header_flags[4] = u8::from(en);
        if before.target_security_enabled != en {
            log.push(format!("target_security_enabled: {} → {en}", before.target_security_enabled));
        }
    }
    if let Some(m) = &changes.mode {
        let val: u8 = match m.trim().to_ascii_lowercase().as_str() {
            "group" | "0" => 0,
            "level" | "1" => 1,
            other => return Err(VijeoError::invalid("mode", format!("invalid security mode '{other}' (expected 'group' or 'level')"))),
        };
        let label = if val == 1 { "level" } else { "group" };
        mgr.header_flags[6] = val;
        if before.mode != label {
            log.push(format!("mode: {} → {label}", before.mode));
        }
    }
    if let Some(en) = changes.inactivity_timeout_enabled {
        mgr.header_flags[5] = (mgr.header_flags[5] & !1) | u8::from(en);
        if before.inactivity_timeout_enabled != en {
            log.push(format!("inactivity_timeout_enabled: {} → {en}", before.inactivity_timeout_enabled));
        }
    }
    if let Some(mins) = changes.inactivity_timeout_minutes {
        if !(1..=1440).contains(&mins) {
            return Err(VijeoError::invalid(
                "inactivity_timeout_minutes",
                format!("inactivity_timeout_minutes {mins} out of range (1..=1440)"),
            ));
        }
        mgr.header_flags[7..9].copy_from_slice(&mins.to_le_bytes());
        if before.inactivity_timeout_minutes != mins {
            log.push(format!("inactivity_timeout_minutes: {} → {mins}", before.inactivity_timeout_minutes));
        }
    }
    if let Some(raw) = resolve_panel_action_field(
        "unsecured_panel",
        changes.unsecured_panel_action.as_deref(),
        changes.unsecured_panel_id,
        true,
        &valid_base_ids,
    )? {
        let old = u32::from_le_bytes(mgr.header_flags[9..13].try_into().unwrap());
        mgr.header_flags[9..13].copy_from_slice(&raw.to_le_bytes());
        if old != raw {
            log.push(format!("unsecured_panel (logout): {old} → {raw}"));
        }
    }
    if let Some(raw) = resolve_panel_action_field(
        "secured_panel",
        changes.secured_panel_action.as_deref(),
        changes.secured_panel_id,
        false,
        &valid_base_ids,
    )? {
        let old = u32::from_le_bytes(mgr.header_flags[13..17].try_into().unwrap());
        mgr.header_flags[13..17].copy_from_slice(&raw.to_le_bytes());
        if old != raw {
            log.push(format!("secured_panel (logout): {old} → {raw}"));
        }
    }
    if let Some(raw) = resolve_panel_action_field(
        "secured_object_panel",
        changes.secured_object_action.as_deref(),
        changes.secured_object_panel_id,
        true,
        &valid_base_ids,
    )? {
        let old = u32::from_le_bytes(mgr.header_flags[17..21].try_into().unwrap());
        mgr.header_flags[17..21].copy_from_slice(&raw.to_le_bytes());
        if old != raw {
            log.push(format!("secured_object_panel: {old} → {raw}"));
        }
    }

    let encoded = serialize_security_manager(&mgr);
    let rt = parse_security_manager(&encoded)?;
    let after = decode_security_config(&rt.header_flags);
    swx::write_stream(cfb, &mgr_path, &encoded)?;
    Ok((after, log))
}

