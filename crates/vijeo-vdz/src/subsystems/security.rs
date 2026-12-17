//! Security / Users decoder, password hashing, and editor.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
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

/// Minimal authorization metadata. Keep account names and credentials inside the decoder.
pub(crate) struct AccessPolicy {
    pub config: SecurityConfig,
    pub mode: u8,
    pub groups: Vec<SecurityGroup>,
    pub users: Option<std::collections::BTreeSet<u32>>,
    pub duplicate_users: bool,
    pub links: Vec<(u32, String)>,
}

pub(crate) fn access_policy(raw: &[u8], doc: Option<&[u8]>) -> Option<AccessPolicy> {
    let mgr = parse_security_manager(raw).ok()?;
    let mut links = mgr.assignments;
    let accounts = if mgr.inline_users_mode {
        let mut users = Vec::new();
        for (i, u) in mgr.inline_users.into_iter().enumerate() {
            links.push((i as u32, u.group));
            users.push((i as u32, u.name));
        }
        Some(users)
    } else {
        doc.and_then(|bytes| parse_user_db(bytes).ok())
            .filter(|db| db.user_db_flag == Some(0) || db.has_user_db)
            .map(|db| db.users.into_iter().map(|u| (u.id, u.name)).collect())
    };
    let mut duplicate_users = false;
    let users = accounts.map(|entries| {
        let mut names = std::collections::BTreeSet::new();
        let mut ids = std::collections::BTreeSet::new();
        for (id, name) in entries {
            duplicate_users |= !ids.insert(id) || name.is_empty() || !names.insert(name.to_ascii_lowercase());
        }
        ids
    });
    Some(AccessPolicy {
        config: decode_security_config(&mgr.header_flags),
        mode: mgr.header_flags[6],
        groups: mgr.groups,
        users,
        duplicate_users,
        links,
    })
}

pub(crate) fn security_group_names(data: &[u8]) -> Option<Vec<String>> {
    let mgr = parse_security_manager(data).ok()?;
    Some(mgr.groups.into_iter().map(|g| g.name.to_ascii_lowercase()).collect())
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
    // Verified layout from HMIManagers.dll (`CSecurityManager::Load` / `Save`, versions 8..=9):
    //   [0]      u8  usb_media_install (this+0xa0)
    //   [1..3]   u16 password_manager_enabled (this+0xac)
    //   [3..5]   u16 expire_after_enabled (this+0xb0)
    //   [5..7]   u16 expire_after_days (this+0xb4)
    //   [7..9]   u16 max_attempts_enabled (this+0xb8)
    //   [9..11]  u16 max_attempts (this+0xbc)
    //   [11..13] u16 password_strength_enabled (this+0xc0)
    //   [13..15] u16 min_length (this+0xc4)
    //   [15..17] u16 compare_previous_enabled (this+0xc8)
    //   [17..19] u16 compare_previous (this+0xcc)
    //   [19..21] u16 min_uppercase_enabled (this+0xd0)
    //   [21..23] u16 min_uppercase (this+0xd4)
    //   [23..25] u16 min_lowercase_enabled (this+0xd8)
    //   [25..27] u16 min_lowercase (this+0xdc)
    //   [27..29] u16 min_digits_enabled (this+0xe0)
    //   [29..31] u16 min_digits_or_special (this+0xe4)
    //   [31]     u8  remote_mobile_security (this+0x8c)
    //   [32]     u8  air_plus_security (this+0x90)
    //   [33..37] u32 END_MARK (0x1CED_50DA)
    //   [37..]   optional trailing padding byte(s) (1×u8(0) in VD 6.3 streams)
    if tail.len() < 37 {
        return None;
    }
    let mark = u32::from_le_bytes([tail[33], tail[34], tail[35], tail[36]]);
    if mark != END_MARK {
        return None;
    }
    let expire_after_days = u16::from_le_bytes([tail[5], tail[6]]);
    let max_attempts = u32::from(u16::from_le_bytes([tail[9], tail[10]]));
    let min_length = u32::from(u16::from_le_bytes([tail[13], tail[14]]));
    let compare_previous = u32::from(u16::from_le_bytes([tail[17], tail[18]]));
    let min_uppercase = u32::from(u16::from_le_bytes([tail[21], tail[22]]));
    let min_lowercase = u32::from(u16::from_le_bytes([tail[25], tail[26]]));
    let min_digits_or_special = u32::from(u16::from_le_bytes([tail[29], tail[30]]));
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

/// Decoded target-level security flags stored in `SecurityManagerStream` `header_flags[21..25]`
/// (plus `usb_media_install` from `tail[0]`).
///
/// Verified against `HMIManagers.dll` (`CSecurityManager::Load`/`Save`/`LoadXML`):
/// - `header_flags[21]` (`+0x84`, `eSM_SECURED_OBJECT`): `0=Normal`, `1=LockIcon`, `2=GrayOut`, `3=Invisible`
/// - `header_flags[22]` (`+0x88`, `eSM_GLOBAL_VIEW`): `0=SecurityDisabled`, `1=UseSecurity`
/// - `header_flags[23]` (`+0x94`, `eSM_GLOBAL_TRANSFER`): `0=DenyAccess`, `1=UseSecurity`, `2=Anonymous`
/// - `header_flags[24]` (`+0x9c`, `eSM_GLOBAL_DOWNLOAD`): `0=SecurityDisabled`, `1=UseSecurity`
/// - `tail[0]` (`+0xa0`): `USBMediaInstall` (`0=false`, `1=true`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityTargetFlags {
    /// Display behavior of secured objects (`header_flags[21]`): `"normal"`, `"lock_icon"`, `"gray_out"`, or `"invisible"`.
    pub secured_object_display: String,
    /// Target-level WebGate security enabled (`header_flags[22] != 0`).
    pub webgate_security: bool,
    /// Target-level Data Manager security (`header_flags[23]`): `"deny_access"`, `"use_security"`, or `"anonymous"`.
    pub data_manager_security: String,
    /// Target-level Download security enabled (`header_flags[24] != 0`).
    pub download_security: bool,
    /// USB Media Install security flag (`tail[0] != 0`).
    pub usb_media_install: bool,
}

fn secured_object_display_label(v: u8) -> &'static str {
    match v {
        1 => "lock_icon",
        2 => "gray_out",
        3 => "invisible",
        _ => "normal",
    }
}

fn parse_secured_object_display(raw: &str) -> VijeoResult<u8> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "normal" | "0" => Ok(0),
        "lock_icon" | "lockicon" | "lock" | "1" => Ok(1),
        "gray_out" | "grayout" | "gray" | "grey_out" | "greyout" | "2" => Ok(2),
        "invisible" | "hidden" | "3" => Ok(3),
        other => Err(VijeoError::invalid(
            "secured_object_display",
            format!("invalid secured_object_display '{other}' (expected: normal, lock_icon, gray_out, invisible)"),
        )),
    }
}

fn target_data_manager_label(v: u8) -> &'static str {
    match v {
        1 => "use_security",
        2 => "anonymous",
        _ => "deny_access",
    }
}

fn parse_target_data_manager_security(raw: &str) -> VijeoResult<u8> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "deny_access" | "denyaccess" | "deny" | "denied" | "0" => Ok(0),
        "use_security" | "usesecurity" | "security" | "1" => Ok(1),
        "anonymous" | "allow_anonymous" | "2" => Ok(2),
        other => Err(VijeoError::invalid(
            "data_manager_security",
            format!("invalid target data_manager_security '{other}' (expected: deny_access, use_security, anonymous)"),
        )),
    }
}

fn group_webgate_label(v: u8) -> &'static str {
    match v {
        1 => "read",
        2 => "read_write",
        _ => "denied",
    }
}

fn parse_group_webgate_security(raw: &str) -> VijeoResult<u8> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "denied" | "none" | "0" => Ok(0),
        "read" | "readonly" | "read_only" | "1" => Ok(1),
        "read_write" | "readwrite" | "rw" | "2" => Ok(2),
        other => Err(VijeoError::invalid(
            "webgate_security",
            format!("invalid group webgate_security '{other}' (expected: denied, read, read_write)"),
        )),
    }
}

fn group_data_manager_label(v: u8) -> &'static str {
    match v {
        1 => "read",
        2 => "read_write",
        3 => "read_write_delete",
        _ => "denied",
    }
}

fn parse_group_data_manager_security(raw: &str) -> VijeoResult<u8> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "denied" | "none" | "0" => Ok(0),
        "read" | "readonly" | "read_only" | "1" => Ok(1),
        "read_write" | "readwrite" | "rw" | "2" => Ok(2),
        "read_write_delete" | "readwritedelete" | "rwd" | "full" | "3" => Ok(3),
        other => Err(VijeoError::invalid(
            "data_manager_security",
            format!(
                "invalid group data_manager_security '{other}' (expected: denied, read, read_write, read_write_delete)"
            ),
        )),
    }
}

fn group_auth_label(v: u8) -> &'static str {
    match v {
        1 => "fp_only",
        2 => "pwd_or_fp",
        3 => "pwd_and_fp",
        _ => "pwd_only",
    }
}

fn parse_group_authentication(raw: &str) -> VijeoResult<u8> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pwd_only" | "pwdonly" | "password" | "password_only" | "0" => Ok(0),
        "fp_only" | "fponly" | "fingerprint" | "fingerprint_only" | "1" => Ok(1),
        "pwd_or_fp" | "pwdorfp" | "password_or_fingerprint" | "2" => Ok(2),
        "pwd_and_fp" | "pwdandfp" | "password_and_fingerprint" | "3" => Ok(3),
        other => Err(VijeoError::invalid(
            "authentication",
            format!("invalid group authentication '{other}' (expected: pwd_only, fp_only, pwd_or_fp, pwd_and_fp)"),
        )),
    }
}

fn decode_security_target_flags(mgr: &ParsedSecurityManager) -> SecurityTargetFlags {
    SecurityTargetFlags {
        secured_object_display: secured_object_display_label(mgr.header_flags[21]).to_owned(),
        webgate_security: mgr.header_flags[22] != 0,
        data_manager_security: target_data_manager_label(mgr.header_flags[23]).to_owned(),
        download_security: mgr.header_flags[24] != 0,
        usb_media_install: mgr.tail.first().copied().unwrap_or(0) != 0,
    }
}

/// Decoded privileges and authentication mode for a [`SecurityGroup`].
///
/// Verified against `HMIManagers.dll` (`CSecurityGroup::Load`/`Save`/`LoadXML`):
/// - `raw_flags[0..2]` (`u16 LE`, `+0x08`): `level` (`1..=65535`, default `1`)
/// - `raw_flags[2]` (`u8`, `+0x0c`, `eSM_VIEW`): `webgate_security` (`0=Denied`, `1=Read`, `2=ReadWrite`)
/// - `raw_flags[3]` (`u8`, `+0x10`, `eSM_TRANSFER`): `data_manager_security` (`0=Denied`, `1=Read`, `2=ReadWrite`, `3=ReadWriteDelete`)
/// - `raw_flags[4]` (`u8`, `+0x18`, `eSM_DOWNLOAD`): `download_security` (`0=Denied`, `1=Allowed`)
/// - Project-level mode (`!inline_users_mode`, 8 bytes):
///   - `raw_flags[5]` (`u8`, `+0x14`, `eSM_AUTHENTICATION`): `authentication` (`0=PwdOnly`, `1=FpOnly`, `2=PwdOrFp`, `3=PwdAndFp`)
///   - `raw_flags[6]` (`u8`, `+0x1c`): Vijeo Design'Air (`eSM_AIR`)
///   - `raw_flags[7]` (`u8`, `+0x20`): Vijeo Design'Air Plus (`eSM_AIRPLUS`)
/// - Target-level / inline-users mode (`inline_users_mode`, 7 bytes):
///   - `authentication` is not serialized; `raw_flags[5]` is Vijeo Design'Air and `raw_flags[6]` is Vijeo Design'Air Plus.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityGroupPrivileges {
    pub level: u16,
    pub webgate_security: String,
    pub data_manager_security: String,
    pub download_security: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authentication: Option<String>,
}

/// Decodes `SecurityGroup::raw_flags` into structured privileges.
///
/// Set `inline_users_mode` to `true` for target-level security streams (7-byte group flags)
/// and `false` for project-level security streams (8-byte group flags).
pub fn decode_group_privileges(group: &SecurityGroup, inline_users_mode: bool) -> SecurityGroupPrivileges {
    SecurityGroupPrivileges {
        level: u16::from_le_bytes([group.raw_flags[0], group.raw_flags[1]]),
        webgate_security: group_webgate_label(group.raw_flags[2]).to_owned(),
        data_manager_security: group_data_manager_label(group.raw_flags[3]).to_owned(),
        download_security: group.raw_flags[4] != 0,
        authentication: if inline_users_mode {
            None
        } else {
            Some(group_auth_label(group.raw_flags[5]).to_owned())
        },
    }
}

/// Reads target-level security flags (`header_flags[21..25]` and `tail[0]`) for `target_index`.
///
/// Returns `Ok(None)` if the target does not have a `SecurityManagerStream`.
pub fn read_security_target_flags(cfb: &mut Cfb, target_index: usize) -> VijeoResult<Option<SecurityTargetFlags>> {
    let Some(mgr_path) = find_target_stream(cfb, target_index, "/SecurityManagerStorage/SecurityManagerStream")? else {
        return Ok(None);
    };
    let Some(mgr_bytes) = swx::stream(cfb, &mgr_path) else {
        return Ok(None);
    };
    let mgr = parse_security_manager(&mgr_bytes)?;
    Ok(Some(decode_security_target_flags(&mgr)))
}

/// Requested updates to a [`SecurityGroup`] in `SecurityManagerStream`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecurityGroupChanges {
    /// New group name (also updates user assignments referencing the old group name).
    pub new_name: Option<String>,
    /// Security level (`1..=65535`, stored as `u16 LE` in `raw_flags[0..2]`).
    pub level: Option<u16>,
    /// Download privilege (`raw_flags[4]`): `false` = Denied (`0`), `true` = Allowed (`1`).
    pub download_security: Option<bool>,
    /// Data Manager privilege (`raw_flags[3]`): `"denied"`, `"read"`, `"read_write"`, or `"read_write_delete"`.
    pub data_manager_security: Option<String>,
    /// WebGate privilege (`raw_flags[2]`): `"denied"`, `"read"`, or `"read_write"`.
    pub webgate_security: Option<String>,
    /// Authentication mode (`raw_flags[5]`, project-level security only): `"pwd_only"`, `"fp_only"`, `"pwd_or_fp"`, or `"pwd_and_fp"`.
    pub authentication: Option<String>,
}

/// Requested updates to target-level security settings (`SecurityManagerStream` `header_flags[4..25]`).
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
    /// Secured object display mode (`header_flags[21]`): `"normal"`, `"lock_icon"`, `"gray_out"`, or `"invisible"`.
    pub secured_object_display: Option<String>,
    /// Target-level WebGate security (`header_flags[22]`): `false` = SecurityDisabled, `true` = UseSecurity.
    pub webgate_security: Option<bool>,
    /// Target-level Data Manager security (`header_flags[23]`): `"deny_access"`, `"use_security"`, or `"anonymous"`.
    pub data_manager_security: Option<String>,
    /// Target-level Download security (`header_flags[24]`): `false` = SecurityDisabled, `true` = UseSecurity.
    pub download_security: Option<bool>,
}

/// Requested updates to [`PasswordPolicy`] in `SecurityManagerStream` tail.
///
/// Setting a field to `Some(0)` disables that individual check; setting a positive value within
/// Vijeo-Designer's valid range enables it and writes the value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PasswordPolicyChanges {
    /// Days before password expires (`0` to disable, or `1..=3650`).
    pub expire_after_days: Option<u16>,
    /// Maximum failed login attempts (`0` to disable, or `1..=20`).
    pub max_attempts: Option<u32>,
    /// Minimum password length (`0` to disable password strength, or `3..=32`).
    pub min_length: Option<u32>,
    /// Number of previous passwords to disallow (`0` to disable, or `1..=10`).
    pub compare_previous: Option<u32>,
    /// Minimum uppercase characters (`0` to disable, or `1..=32`).
    pub min_uppercase: Option<u32>,
    /// Minimum lowercase characters (`0` to disable, or `1..=32`).
    pub min_lowercase: Option<u32>,
    /// Minimum digits or special characters (`0` to disable, or `1..=32`).
    pub min_digits_or_special: Option<u32>,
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

fn encode_and_verify_security_manager(mgr: &ParsedSecurityManager) -> VijeoResult<(Vec<u8>, ParsedSecurityManager)> {
    let encoded = serialize_security_manager(mgr);
    let rt = parse_security_manager(&encoded)?;
    let reencoded = serialize_security_manager(&rt);
    if reencoded != encoded {
        return Err(VijeoError::Internal(format!(
            "SecurityManagerStream round-trip verification failed ({} vs {} bytes)",
            encoded.len(),
            reencoded.len()
        )));
    }
    Ok((encoded, rt))
}

fn default_security_manager() -> ParsedSecurityManager {
    let mut header_flags = [0u8; 25];
    // header_flags[0] = 1 -> project-level security enabled (users stored in /Document, 8-byte group flags).
    header_flags[0] = 1;
    // Match HMIManagers.dll `CSecurityManager::SetDefaults`: mode=Level(1), timeout=10 min, secured_panel=LoginPanel.
    header_flags[6] = 1;
    header_flags[7..9].copy_from_slice(&10u16.to_le_bytes());
    header_flags[13..17].copy_from_slice(&SECURITY_PANEL_LOGIN.to_le_bytes());

    let mut w = Writer::new();
    w.u8(0); // [0]      usb_media_install (false)
    w.u16(0); // [1..3]   password_manager_enabled (false)
    w.u16(1); // [3..5]   expire_after_enabled (true)
    w.u16(30); // [5..7]  expire_after_days (30)
    w.u16(1); // [7..9]   max_attempts_enabled (true)
    w.u16(3); // [9..11]  max_attempts (3)
    w.u16(0); // [11..13] password_strength_enabled (false)
    w.u16(6); // [13..15] min_length (6)
    w.u16(0); // [15..17] compare_previous_enabled (false)
    w.u16(3); // [17..19] compare_previous (3)
    w.u16(0); // [19..21] min_uppercase_enabled (false)
    w.u16(1); // [21..23] min_uppercase (1)
    w.u16(0); // [23..25] min_lowercase_enabled (false)
    w.u16(1); // [25..27] min_lowercase (1)
    w.u16(0); // [27..29] min_digits_enabled (false)
    w.u16(1); // [29..31] min_digits_or_special (1)
    w.u8(0); // [31]     remote_mobile_security (SecurityDisabled)
    w.u8(0); // [32]     air_plus_security (SecurityDisabled)
    w.u32(END_MARK); // [33..37]
    w.u8(0); // [37]     trailing byte matching VD 6.3 streams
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

fn apply_group_privileges(
    group: &mut SecurityGroup,
    inline_users_mode: bool,
    changes: &SecurityGroupChanges,
    log: &mut Vec<String>,
) -> VijeoResult<()> {
    if let Some(lvl) = changes.level {
        if lvl == 0 {
            return Err(VijeoError::invalid("level", "security level must be in range 1..=65535"));
        }
        let old = group.level;
        group.level = lvl;
        group.raw_flags[0..2].copy_from_slice(&lvl.to_le_bytes());
        if old != lvl {
            log.push(format!("level: {old} → {lvl}"));
        }
    }
    if let Some(wg) = &changes.webgate_security {
        let val = parse_group_webgate_security(wg)?;
        let old = group.raw_flags[2];
        group.raw_flags[2] = val;
        if old != val {
            log.push(format!(
                "webgate_security: {} → {}",
                group_webgate_label(old),
                group_webgate_label(val)
            ));
        }
    }
    if let Some(dm) = &changes.data_manager_security {
        let val = parse_group_data_manager_security(dm)?;
        let old = group.raw_flags[3];
        group.raw_flags[3] = val;
        if old != val {
            log.push(format!(
                "data_manager_security: {} → {}",
                group_data_manager_label(old),
                group_data_manager_label(val)
            ));
        }
    }
    if let Some(dl) = changes.download_security {
        let val = u8::from(dl);
        let old = group.raw_flags[4] != 0;
        group.raw_flags[4] = val;
        if old != dl {
            log.push(format!("download_security: {old} → {dl}"));
        }
    }
    if let Some(auth) = &changes.authentication {
        if inline_users_mode {
            return Err(VijeoError::invalid(
                "authentication",
                "group authentication mode is only supported in project-level security mode",
            ));
        }
        let val = parse_group_authentication(auth)?;
        let old = group.raw_flags[5];
        group.raw_flags[5] = val;
        if old != val {
            log.push(format!("authentication: {} → {}", group_auth_label(old), group_auth_label(val)));
        }
    }
    Ok(())
}

/// Adds a security group to `SecurityManagerStream` for `target_index`, initializing the stream
/// in project-level mode if security was not yet configured on the target.
pub fn add_group(cfb: &mut Cfb, target_index: usize, name: &str, level: Option<u16>) -> VijeoResult<SecurityGroup> {
    add_group_with_privileges(cfb, target_index, name, &SecurityGroupChanges { level, ..Default::default() })
}

/// Adds a security group with explicit privileges (`level`, `webgate_security`,
/// `data_manager_security`, `download_security`, and project-level `authentication`) to
/// `SecurityManagerStream` for `target_index`.
///
/// Unspecified fields default to Vijeo-Designer's `CSecurityGroup` constructor defaults:
/// `level = 1`, `webgate_security = "read"`, `data_manager_security = "denied"`,
/// `download_security = true` (`Allowed`), `authentication = "pwd_only"`.
pub fn add_group_with_privileges(
    cfb: &mut Cfb,
    target_index: usize,
    name: &str,
    privileges: &SecurityGroupChanges,
) -> VijeoResult<SecurityGroup> {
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

    // Match HMIManagers.dll `CSecurityGroup::CSecurityGroup` defaults:
    // level = 1, webgate = Read(1), data_manager = Denied(0), download = Allowed(1), auth = PwdOnly(0).
    let mut raw_flags = [0u8; 8];
    raw_flags[0..2].copy_from_slice(&1u16.to_le_bytes());
    raw_flags[2] = 1;
    raw_flags[4] = 1;
    let mut group = SecurityGroup { name: name.to_owned(), level: 1, raw_flags };
    let mut _log = Vec::new();
    apply_group_privileges(&mut group, mgr.inline_users_mode, privileges, &mut _log)?;

    mgr.groups.push(group.clone());
    let (encoded, rt) = encode_and_verify_security_manager(&mgr)?;
    let verified = rt
        .groups
        .into_iter()
        .find(|g| g.name == group.name)
        .ok_or_else(|| VijeoError::Internal(format!("added security group '{}' missing after round-trip", group.name)))?;
    swx::write_stream(cfb, &mgr_path, &encoded)?;
    Ok(verified)
}

/// Edits an existing security group's name, level, and/or privileges (`download_security`,
/// `data_manager_security`, `webgate_security`, `authentication`) in `SecurityManagerStream`.
///
/// If `changes.new_name` is specified, all user group assignments referencing the old name
/// (both project-level and target-level/inline) are updated atomically.
pub fn set_group(
    cfb: &mut Cfb,
    target_index: usize,
    name: &str,
    changes: &SecurityGroupChanges,
) -> VijeoResult<(SecurityGroup, Vec<String>)> {
    let query = name.trim();
    if query.is_empty() {
        return Err(VijeoError::invalid("name", "security group name cannot be empty"));
    }
    let mgr_path = find_target_stream(cfb, target_index, "/SecurityManagerStorage/SecurityManagerStream")?
        .ok_or_else(|| VijeoError::Internal("target has no SecurityManagerStream".into()))?;
    let mgr_bytes =
        swx::stream(cfb, &mgr_path).ok_or_else(|| VijeoError::Internal("failed to read SecurityManagerStream".into()))?;
    let mut mgr = parse_security_manager(&mgr_bytes)?;

    let pos = mgr
        .groups
        .iter()
        .position(|g| g.name.eq_ignore_ascii_case(query))
        .ok_or_else(|| {
            let hint = vijeo_core::format_suggestions(query, mgr.groups.iter().map(|g| g.name.as_str()));
            VijeoError::Internal(format!("security group '{query}' not found{hint}"))
        })?;

    let mut log = Vec::new();
    let old_name = mgr.groups[pos].name.clone();

    if let Some(raw_new) = &changes.new_name {
        let new_name = raw_new.trim();
        if new_name.is_empty() {
            return Err(VijeoError::invalid("new_name", "new security group name cannot be empty"));
        }
        if mgr
            .groups
            .iter()
            .enumerate()
            .any(|(i, g)| i != pos && g.name.eq_ignore_ascii_case(new_name))
        {
            return Err(VijeoError::invalid("new_name", format!("security group '{new_name}' already exists")));
        }
        if old_name != new_name {
            mgr.groups[pos].name = new_name.to_owned();
            for (_, gname) in &mut mgr.assignments {
                if gname.eq_ignore_ascii_case(&old_name) {
                    *gname = new_name.to_owned();
                }
            }
            for u in &mut mgr.inline_users {
                if u.group.eq_ignore_ascii_case(&old_name) {
                    u.group = new_name.to_owned();
                }
            }
            log.push(format!("name: {old_name} → {new_name}"));
        }
    }

    let inline_mode = mgr.inline_users_mode;
    apply_group_privileges(&mut mgr.groups[pos], inline_mode, changes, &mut log)?;

    let final_name = mgr.groups[pos].name.clone();
    let (encoded, rt) = encode_and_verify_security_manager(&mgr)?;
    let verified = rt
        .groups
        .into_iter()
        .find(|g| g.name == final_name)
        .ok_or_else(|| VijeoError::Internal(format!("updated security group '{final_name}' missing after round-trip")))?;
    swx::write_stream(cfb, &mgr_path, &encoded)?;
    Ok((verified, log))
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

/// Updates target-level security settings in `SecurityManagerStream` (`header_flags[4..25]`):
/// `target_security_enabled`, `mode`, `inactivity_timeout_enabled`/`minutes`, logout/touch panels
/// (`secured_panel_id`, `unsecured_panel_id`, `secured_object_panel_id`), and target-level flags
/// (`secured_object_display`, `webgate_security`, `data_manager_security`, `download_security`).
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
    if let Some(disp) = &changes.secured_object_display {
        let val = parse_secured_object_display(disp)?;
        let old = mgr.header_flags[21];
        mgr.header_flags[21] = val;
        if old != val {
            log.push(format!(
                "secured_object_display: {} → {}",
                secured_object_display_label(old),
                secured_object_display_label(val)
            ));
        }
    }
    if let Some(wg) = changes.webgate_security {
        let val = u8::from(wg);
        let old = mgr.header_flags[22] != 0;
        mgr.header_flags[22] = val;
        if old != wg {
            log.push(format!("webgate_security: {old} → {wg}"));
        }
    }
    if let Some(dm) = &changes.data_manager_security {
        let val = parse_target_data_manager_security(dm)?;
        let old = mgr.header_flags[23];
        mgr.header_flags[23] = val;
        if old != val {
            log.push(format!(
                "data_manager_security: {} → {}",
                target_data_manager_label(old),
                target_data_manager_label(val)
            ));
        }
    }
    if let Some(dl) = changes.download_security {
        let val = u8::from(dl);
        let old = mgr.header_flags[24] != 0;
        mgr.header_flags[24] = val;
        if old != dl {
            log.push(format!("download_security: {old} → {dl}"));
        }
    }

    let (encoded, rt) = encode_and_verify_security_manager(&mgr)?;
    let after = decode_security_config(&rt.header_flags);
    swx::write_stream(cfb, &mgr_path, &encoded)?;
    Ok((after, log))
}

/// Updates password policy fields in `SecurityManagerStream` (`tail[1..31]`) with Vijeo-Designer
/// range/strength validation and strict binary round-trip verification.
///
/// Preserves `usb_media_install` (`tail[0]`), `remote_mobile_security` (`tail[31]`),
/// `air_plus_security` (`tail[32]`), `END_MARK` (`tail[33..37]`), and any trailing bytes verbatim.
pub fn set_password_policy(
    cfb: &mut Cfb,
    target_index: usize,
    changes: &PasswordPolicyChanges,
) -> VijeoResult<(PasswordPolicy, Vec<String>)> {
    let (mgr_path, mut mgr) = ensure_security_manager(cfb, target_index)?;
    let before = parse_password_policy(&mgr.tail).ok_or_else(|| {
        VijeoError::Internal(format!(
            "SecurityManagerStream tail (len={}) does not contain a valid PasswordPolicy block",
            mgr.tail.len()
        ))
    })?;

    let read_u16 = |buf: &[u8], off: usize| -> u16 { u16::from_le_bytes([buf[off], buf[off + 1]]) };
    let write_u16 = |buf: &mut [u8], off: usize, v: u16| {
        buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
    };

    let mut expire_en = read_u16(&mgr.tail, 3);
    let mut expire_days = before.expire_after_days;
    let mut attempts_en = read_u16(&mgr.tail, 7);
    let mut max_attempts = before.max_attempts;
    let mut strength_en = read_u16(&mgr.tail, 11);
    let mut min_length = before.min_length;
    let mut compare_en = read_u16(&mgr.tail, 15);
    let mut compare_previous = before.compare_previous;
    let mut upper_en = read_u16(&mgr.tail, 19);
    let mut min_uppercase = before.min_uppercase;
    let mut lower_en = read_u16(&mgr.tail, 23);
    let mut min_lowercase = before.min_lowercase;
    let mut digits_en = read_u16(&mgr.tail, 27);
    let mut min_digits = before.min_digits_or_special;

    let mut log = Vec::new();

    if let Some(days) = changes.expire_after_days {
        if days > 3650 {
            return Err(VijeoError::invalid(
                "expire_after_days",
                format!("expire_after_days {days} out of range (0 to disable, or 1..=3650)"),
            ));
        }
        expire_en = u16::from(days > 0);
        if expire_days != days {
            log.push(format!("expire_after_days: {expire_days} → {days}"));
        }
        expire_days = days;
    }

    if let Some(attempts) = changes.max_attempts {
        if attempts > 20 {
            return Err(VijeoError::invalid(
                "max_attempts",
                format!("max_attempts {attempts} out of range (0 to disable, or 1..=20)"),
            ));
        }
        attempts_en = u16::from(attempts > 0);
        if max_attempts != attempts {
            log.push(format!("max_attempts: {max_attempts} → {attempts}"));
        }
        max_attempts = attempts;
    }

    if let Some(len) = changes.min_length {
        if len != 0 && !(3..=32).contains(&len) {
            return Err(VijeoError::invalid(
                "min_length",
                format!("min_length {len} out of range (0 to disable, or 3..=32)"),
            ));
        }
        strength_en = u16::from(len > 0);
        if min_length != len {
            log.push(format!("min_length: {min_length} → {len}"));
        }
        min_length = len;
    }

    if let Some(prev) = changes.compare_previous {
        if prev > 10 {
            return Err(VijeoError::invalid(
                "compare_previous",
                format!("compare_previous {prev} out of range (0 to disable, or 1..=10)"),
            ));
        }
        compare_en = u16::from(prev > 0);
        if prev > 0 {
            strength_en = 1;
        }
        if compare_previous != prev {
            log.push(format!("compare_previous: {compare_previous} → {prev}"));
        }
        compare_previous = prev;
    }

    if let Some(up) = changes.min_uppercase {
        if up > 32 {
            return Err(VijeoError::invalid(
                "min_uppercase",
                format!("min_uppercase {up} out of range (0 to disable, or 1..=32)"),
            ));
        }
        upper_en = u16::from(up > 0);
        if up > 0 {
            strength_en = 1;
        }
        if min_uppercase != up {
            log.push(format!("min_uppercase: {min_uppercase} → {up}"));
        }
        min_uppercase = up;
    }

    if let Some(lo) = changes.min_lowercase {
        if lo > 32 {
            return Err(VijeoError::invalid(
                "min_lowercase",
                format!("min_lowercase {lo} out of range (0 to disable, or 1..=32)"),
            ));
        }
        lower_en = u16::from(lo > 0);
        if lo > 0 {
            strength_en = 1;
        }
        if min_lowercase != lo {
            log.push(format!("min_lowercase: {min_lowercase} → {lo}"));
        }
        min_lowercase = lo;
    }

    if let Some(dig) = changes.min_digits_or_special {
        if dig > 32 {
            return Err(VijeoError::invalid(
                "min_digits_or_special",
                format!("min_digits_or_special {dig} out of range (0 to disable, or 1..=32)"),
            ));
        }
        digits_en = u16::from(dig > 0);
        if dig > 0 {
            strength_en = 1;
        }
        if min_digits != dig {
            log.push(format!("min_digits_or_special: {min_digits} → {dig}"));
        }
        min_digits = dig;
    }

    // Match HMIManagers.dll `CSecurityManager::IsValidPasswordStrengthSetting` (and VD2130).
    if strength_en != 0 {
        let active_upper = if upper_en != 0 { min_uppercase } else { 0 };
        let active_lower = if lower_en != 0 { min_lowercase } else { 0 };
        let active_digits = if digits_en != 0 { min_digits } else { 0 };
        let active_sum = active_upper + active_lower + active_digits;
        if active_sum > 32 || (min_length > 0 && active_sum > min_length) {
            return Err(VijeoError::invalid(
                "password_policy",
                format!(
                    "sum of minimum character counts ({active_upper} upper + {active_lower} lower + {active_digits} digits = {active_sum}) exceeds min_length ({min_length})"
                ),
            ));
        }
    }

    let manager_en = u16::from(expire_en != 0 || attempts_en != 0 || strength_en != 0);
    write_u16(&mut mgr.tail, 1, manager_en);
    write_u16(&mut mgr.tail, 3, expire_en);
    write_u16(&mut mgr.tail, 5, expire_days);
    write_u16(&mut mgr.tail, 7, attempts_en);
    write_u16(&mut mgr.tail, 9, max_attempts as u16);
    write_u16(&mut mgr.tail, 11, strength_en);
    write_u16(&mut mgr.tail, 13, min_length as u16);
    write_u16(&mut mgr.tail, 15, compare_en);
    write_u16(&mut mgr.tail, 17, compare_previous as u16);
    write_u16(&mut mgr.tail, 19, upper_en);
    write_u16(&mut mgr.tail, 21, min_uppercase as u16);
    write_u16(&mut mgr.tail, 23, lower_en);
    write_u16(&mut mgr.tail, 25, min_lowercase as u16);
    write_u16(&mut mgr.tail, 27, digits_en);
    write_u16(&mut mgr.tail, 29, min_digits as u16);

    let expected = PasswordPolicy {
        expire_after_days: expire_days,
        max_attempts,
        min_length,
        compare_previous,
        min_uppercase,
        min_lowercase,
        min_digits_or_special: min_digits,
    };
    mgr.password_policy = Some(expected.clone());

    let (encoded, rt) = encode_and_verify_security_manager(&mgr)?;
    let verified = rt.password_policy.ok_or_else(|| {
        VijeoError::Internal("PasswordPolicy missing after SecurityManagerStream round-trip".into())
    })?;
    if verified != expected {
        return Err(VijeoError::Internal(format!(
            "PasswordPolicy round-trip mismatch: expected {expected:?}, got {verified:?}"
        )));
    }
    swx::write_stream(cfb, &mgr_path, &encoded)?;
    Ok((verified, log))
}

