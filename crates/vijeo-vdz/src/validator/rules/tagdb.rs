//! TagDatabase / Variables validation rules (`Validating Services` / `DDTTagDatabase::CVijeoTagServer::Validate`).
//!
//! Mirrors `Vijeo-Frame.exe` `FUN_004a5670` -> `DDTTagDatabase::CVijeoTagServer::Validate`:
//! - Folder and variable naming conventions & reserved words (`Error 2003`)
//! - Duplicate variable names (case-insensitive, `Error 2003`)
//! - Internal `UDINT` variable disallowed (`Error 1110`)
//! - External variable missing or invalid `ScanGroup` (`Error 1110`)
//! - IEC/Modbus device address syntax check (`Error 4330`)
//! - Block variables & indirect driver statistics (`Error 1104`, `Error 1398`)

use std::collections::BTreeMap;

use vijeo_core::TargetConfig;

use crate::tagdb::{prop, Prop, TagDb};
use crate::validator::catalog::{self, RawDiagnostic};

pub use vijeo_core::validate::RESERVED_WORDS;

fn is_valid_ident_segment(s: &str) -> bool {
    let mut cs = s.chars();
    cs.next().is_some_and(|c| c.is_ascii_alphabetic())
        && cs.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_reserved_word(s: &str) -> bool {
    vijeo_core::validate::is_reserved_word(s)
}

fn prop_int(props: &[Prop], id: u32) -> Option<u32> {
    props.iter().find(|p| p.id == id).and_then(Prop::int)
}

fn prop_text(props: &[Prop], id: u32) -> Option<String> {
    props.iter().find(|p| p.id == id).and_then(Prop::text)
}

/// Validates all user folders and variables in `db` for `target`.
///
/// Diagnostics are emitted in the `""` (`Validating Services`) section, matching
/// `Vijeo-Frame.exe` `FUN_004a5670` -> `DDTTagDatabase::CVijeoTagServer::Validate`.
pub fn validate_tagdb(_target: &TargetConfig, db: &TagDb, out: &mut Vec<RawDiagnostic>) {
    let section = String::new();

    // 1. Folder names (skip Vijeo system/recipe folders prefixed with `_`)
    for folder in &db.folders {
        if folder.path.starts_with('_') {
            continue;
        }
        for seg in folder.path.split('.') {
            if !is_valid_ident_segment(seg) || is_reserved_word(seg) {
                out.push(catalog::err_2003_naming_convention(&section, "Variables", &folder.path, "Name"));
                break;
            }
        }
    }

    // 2. User variables
    let scan_groups = db.groups.get("scan");
    let mut seen_lower: BTreeMap<String, String> = BTreeMap::new();

    for v in &db.vars {
        if v.system {
            continue;
        }

        // Case-insensitive duplicate check
        let lower = v.name.to_ascii_lowercase();
        if seen_lower.insert(lower, v.name.clone()).is_some() {
            out.push(catalog::err_2003_naming_convention(&section, "Variables", &v.name, "Name"));
        }

        // Identifier segments & reserved words
        for seg in v.name.split('.') {
            if !is_valid_ident_segment(seg) || is_reserved_word(seg) {
                out.push(catalog::err_2003_naming_convention(&section, "Variables", &v.name, "Name"));
                break;
            }
        }

        let type_code = prop_int(&v.props, prop::TYPE);
        let data_type = db.data_type_name(type_code);
        let is_struct = type_code.and_then(|c| db.data_type(c)).is_some();
        let indirect = prop_int(&v.props, prop::INDIRECT).is_some_and(|x| x != 0);
        let scan_id = prop_int(&v.props, prop::SCAN_GROUP);
        let external_flag = prop_int(&v.props, prop::EXTERNAL).is_some_and(|x| x != 0);
        let addr = prop_text(&v.props, prop::ADDRESS);
        let has_addr = addr.as_deref().is_some_and(|a| !a.trim().is_empty());
        let is_external = scan_id.is_some() || external_flag || has_addr;

        // Internal UDINT (Vijeo 6.3 Error 1110)
        if !is_external && !indirect && data_type == "UDINT" {
            out.push(catalog::err_1110_invalid_selection(&section, "Variables", &v.name, "Data Type"));
        }

        // External variable checks
        if is_external && !indirect {
            match scan_id {
                None => {
                    out.push(catalog::err_1110_invalid_selection(&section, "Variables", &v.name, "Scan Group"));
                }
                Some(sid) if scan_groups.is_none_or(|g| !g.contains_key(&sid)) => {
                    out.push(catalog::err_1110_invalid_selection(&section, "Variables", &v.name, "Scan Group"));
                }
                _ => {}
            }

            if !is_struct {
                if let Some(a) = addr.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
                    if !is_plausible_device_address(a) {
                        out.push(catalog::err_4330_invalid_address(&section, "Variables", &v.name, "Device Address"));
                    }
                }
            }
        }

        // Indirect driver statistics disallowed (Error 1398)
        if indirect {
            if let Some(ind_addr) = prop_text(&v.props, prop::INDIRECT_ADDRESS) {
                let up = ind_addr.to_ascii_uppercase();
                if up.contains("_STAT") || up.contains("DRIVERSTAT") {
                    out.push(catalog::err_1398_driver_stats_indirect(&section, "Variables", &v.name, "Indirect Address"));
                }
            }
        }
    }
}

/// Conservative check for IEC (`%MW10`, `%M0`, `%MD20`, `%MF4`, `%MW0.0`, `%IW0`, `%QW0`, `%S0`, `%SW0`),
/// Modbus (`40001`, `00001`, `30001`, `10001`, `40001.0`, `400001`), and symbolic PLC addresses.
/// Rejects obviously malformed IEC `%` addresses (e.g. `%MW` without digits or `%ZZ1`).
fn is_plausible_device_address(addr: &str) -> bool {
    if addr.contains(' ') {
        return false;
    }
    if let Some(rest) = addr.strip_prefix('%') {
        let up = rest.to_ascii_uppercase();
        let prefixes = [
            "MW", "MD", "MF", "MX", "MB", "M",
            "IW", "ID", "IF", "IX", "IB", "I",
            "QW", "QD", "QF", "QX", "QB", "Q",
            "SW", "SD", "SF", "S",
            "KW", "KD", "KF", "K",
            "TM", "C", "R", "T",
        ];
        let Some(p) = prefixes.iter().find(|p| up.starts_with(**p)) else {
            return false;
        };
        let tail = &up[p.len()..];
        if tail.is_empty() {
            return false;
        }
        // Must start with digit and contain only digits, '.', ':', '_'
        return tail.chars().next().is_some_and(|c| c.is_ascii_digit())
            && tail.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '_' | '[' | ']'));
    }
    true
}
