//! Offline creation of Vijeo-Designer 6.3 alarm groups across `TagDatabase`, `NameServer`,
//! `LangManagerData`, `Alarms/AlarmUnitManager`, and `Alarms/AlarmUnits`.
//!
//! # Verified binary layouts (against `McpAlarmas.vdz`, `cosas.SwxCF`, `McpDosTargets.vdz`,
//! `analogicalarm.SwxCF`, `McpCarpetas.vdz`, and `EZEIZA_SET1_VJD6.3_20261110.vdz`)
//!
//! - **`/Targets/Target N/Component M/Alarms/AlarmUnitManager`**:
//!   `version: u32 (14) | ns_group_id: u32 | u32 | u32 | unit_count: u32 | ...`
//!   `ns_group_id` is the `NameServer` node `group` that holds alarm group names for the target.
//! - **`/Targets/Target N/Component M/Alarms/AlarmUnits`**:
//!   Concatenation of `unit_count` serialized alarm unit records (note: Vijeo may leave stale
//!   untruncated bytes in the CFB stream past `unit_count` records after deletions, so we always
//!   parse exactly `unit_count` records and truncate any stale tail before appending).
//!   Each standard `AlarmGroup` record (GUID `4d 23 69 5b 8a aa 69 45 9d ba 7f cd 7b 2a d5 14`,
//!   version 5, 1135 bytes with default settings and empty expressions):
//!   - `16B GUID | u32(5) | u32(0)`
//!   - `2 × (u32 flag; if flag != 0 { u16 val })` (default: `0xFFFFFFFF, 100` twice)
//!   - `13 × u32` `LangManagerData` IDs for status labels (`LOLO`, `LO`, `NRML`, `HI`, `HIHI`,
//!     `MIN%`, `MAJ%`, `MIND`, `MAJD`, `ACTIVE`, `ACK`, `RTN`, `UNACK`)
//!   - `u32(1) | u32(0) | u32(13) | u32(0) | name_id: u32`
//!   - `9 × (u32 has_expr; if has_expr != 0 { CExpression })`
//!   - `u32 has_label; if has_label != 0 { label_lang_id: u32 } | u32(0) | u32(13)`
//!   - `4 × CExpression | 50B table | 1 × CExpression`
//!   - `u32(0xFFFFFFFF) | BSTR("AlarmGroup1") | u32(13) | 4 × CExpression`
//!   - `106B tail` (containing `order: u32` at byte offset 90 of the tail).

use std::io::Cursor;

use cfb::CompoundFile;
use serde::{Deserialize, Serialize};
use vijeo_core::{VijeoError, VijeoResult};

use crate::langdb::LangTable;
use crate::swx;
use crate::widgets::bin::{Reader, Writer};
use crate::widgets::expr::Expr;

use super::{u32_at, TagDb};

type Cfb = CompoundFile<Cursor<Vec<u8>>>;

/// `CLSID_AlarmGroup` (`{5B69234D-AA8A-4569-9DBA-7FCD7B2AD514}`).
const GUID_ALARM_GROUP: [u8; 16] = [
    0x4d, 0x23, 0x69, 0x5b, 0x8a, 0xaa, 0x69, 0x45, 0x9d, 0xba, 0x7f, 0xcd, 0x7b, 0x2a, 0xd5, 0x14,
];

/// `CLSID_AlarmCategory` (`{AE228B7C-5296-4E70-A5FF-9F10F4F36139}`).
const GUID_ALARM_CATEGORY: [u8; 16] = [
    0x7c, 0x8b, 0x22, 0xae, 0x96, 0x52, 0x70, 0x4e, 0xa5, 0xff, 0x9f, 0x10, 0xf4, 0xf3, 0x61, 0x39,
];

/// Default 13 alarm status strings allocated in `LangManagerData` per alarm group.
const ALARM_STATUS_LABELS: [&str; 13] = [
    "LOLO", "LO", "NRML", "HI", "HIHI", "MIN%", "MAJ%", "MIND", "MAJD", "ACTIVE", "ACK", "RTN", "UNACK",
];

/// Default empty 87-byte `CExpression` block inside `AlarmGroup` (byte-exact with Vijeo 6.3).
const EMPTY_ALARM_EXPR: [u8; 87] = [
    0xf3, 0x03, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0x04, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
    0x20, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00,
    0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00,
];

/// Default 50-byte table between the first 4 expressions and the 5th expression.
const DEFAULT_MID_PAD: [u8; 50] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 5, 0, 0, 0, 1, 0, 4, 0,
    2, 0, 3, 0, 6, 0, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0,
];

/// Default 106-byte tail after the last 4 expressions (`order` is `u32` at offset 90).
const DEFAULT_TAIL: [u8; 106] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 5, 0, 0, 0, 1, 0, 4, 0,
    2, 0, 3, 0, 6, 0, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 5, 0, 0, 0, 3, 0, 100, 0, 2, 0, 100, 0, 4, 0, 100, 0, 1, 0, 100, 0, 0, 0, 100, 0, 10,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0,
];

/// Result of creating an alarm group offline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmGroupAdded {
    /// Group ID assigned in `TagDatabase` block `4010` section `0x4D` (used by variable property `0x4D`).
    pub tagdb_id: u32,
    /// Entry ID assigned in `NameServer` (referenced by `AlarmUnits` and `TagDatabase` `0x4D`).
    pub name_id: u32,
    /// Display label ID allocated in `LangManagerData`.
    pub label_lang_id: u32,
    /// Final alarm group name.
    pub name: String,
}

#[derive(Debug, Clone)]
struct ParsedAlarmUnitManager {
    ns_group_id: u32,
    unit_count: u32,
    raw: Vec<u8>,
}

impl ParsedAlarmUnitManager {
    fn parse(raw: Vec<u8>) -> VijeoResult<Self> {
        if raw.len() < 0x14 {
            return Err(VijeoError::Internal(format!(
                "AlarmUnitManager demasiado corto ({} bytes)",
                raw.len()
            )));
        }
        let ver = u32_at(&raw, 0x00).unwrap_or(0);
        if ver != 14 {
            return Err(VijeoError::Internal(format!(
                "AlarmUnitManager versión {ver} no soportada (se esperaba 14)"
            )));
        }
        let ns_group_id = u32_at(&raw, 0x04).unwrap_or(0);
        let unit_count = u32_at(&raw, 0x10).unwrap_or(0);
        Ok(Self { ns_group_id, unit_count, raw })
    }

    fn with_unit_count(&self, new_count: u32) -> Vec<u8> {
        let mut out = self.raw.clone();
        out[0x10..0x14].copy_from_slice(&new_count.to_le_bytes());
        out
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
struct ParsedAlarmUnitSpan {
    start: usize,
    end: usize,
    is_group: bool,
    name_id: Option<u32>,
    label_lang_id: Option<u32>,
    order: Option<u32>,
}

fn parse_alarm_group_record(r: &mut Reader) -> Result<ParsedAlarmUnitSpan, String> {
    let start = r.p;
    let guid = r.bytes(16)?;
    if guid != GUID_ALARM_GROUP {
        return Err(format!("GUID inesperado en AlarmUnits en {start:#x}"));
    }
    let ver = r.u32()?;
    if ver != 5 {
        return Err(format!("AlarmGroup versión {ver} no soportada en {start:#x} (se esperaba 5)"));
    }
    let _unk0 = r.u32()?;
    for _ in 0..2 {
        let fl = r.u32()?;
        if fl != 0 {
            let _val = r.u16()?;
        }
    }
    for _ in 0..13 {
        let _lang_id = r.u32()?;
    }
    for _ in 0..4 {
        let _hdr = r.u32()?;
    }
    let name_id = r.u32()?;
    for _ in 0..9 {
        let has_expr = r.u32()?;
        if has_expr != 0 {
            Expr::parse(r)?;
        }
    }
    let has_label = r.u32()?;
    let label_lang_id = if has_label != 0 { Some(r.u32()?) } else { None };
    let _unk_after_label = r.u32()?;
    let _ver2 = r.u32()?;
    for _ in 0..4 {
        Expr::parse(r)?;
    }
    let _mid_pad = r.bytes(50)?;
    Expr::parse(r)?;
    let _neg1 = r.u32()?;
    let _tpl_name = r.bstr()?;
    let _ver3 = r.u32()?;
    for _ in 0..4 {
        Expr::parse(r)?;
    }
    let tail = r.bytes(106)?;
    let order = u32_at(tail, 90);
    Ok(ParsedAlarmUnitSpan {
        start,
        end: r.p,
        is_group: true,
        name_id: Some(name_id),
        label_lang_id,
        order,
    })
}

fn parse_alarm_units(data: &[u8], expected_count: u32) -> VijeoResult<(Vec<ParsedAlarmUnitSpan>, usize)> {
    let mut r = Reader::new(data);
    let mut spans = Vec::with_capacity(expected_count as usize);
    for idx in 0..expected_count as usize {
        if r.left() < 16 {
            return Err(VijeoError::Internal(format!(
                "AlarmUnits truncado en unidad {idx}/{expected_count} (offset {:#x})",
                r.p
            )));
        }
        let guid = &data[r.p..r.p + 16];
        if guid == GUID_ALARM_GROUP {
            let span = parse_alarm_group_record(&mut r)
                .map_err(|e| VijeoError::Internal(format!("AlarmUnits[{idx}]: {e}")))?;
            spans.push(span);
        } else if guid == GUID_ALARM_CATEGORY {
            let start = r.p;
            // Locate the next GUID_ALARM_GROUP or GUID_ALARM_CATEGORY if more units follow.
            let next_off = if idx + 1 < expected_count as usize {
                let tail = &data[start + 16..];
                let next_grp = tail.windows(16).position(|w| w == GUID_ALARM_GROUP);
                let next_cat = tail.windows(16).position(|w| w == GUID_ALARM_CATEGORY);
                match (next_grp, next_cat) {
                    (Some(a), Some(b)) => start + 16 + a.min(b),
                    (Some(a), None) | (None, Some(a)) => start + 16 + a,
                    (None, None) => {
                        return Err(VijeoError::Internal(format!(
                            "AlarmUnits[{idx}]: no se encontró el inicio de la unidad siguiente tras AlarmCategory en {start:#x}"
                        )));
                    }
                }
            } else {
                data.len()
            };
            r.p = next_off;
            spans.push(ParsedAlarmUnitSpan {
                start,
                end: next_off,
                is_group: false,
                name_id: None,
                label_lang_id: None,
                order: None,
            });
        } else {
            return Err(VijeoError::Internal(format!(
                "AlarmUnits[{idx}]: GUID desconocido en offset {:#x}",
                r.p
            )));
        }
    }
    Ok((spans, r.p))
}

fn build_default_alarm_group(name_id: u32, label_lang_id: u32, status_lang_ids: [u32; 13], order: u32) -> Vec<u8> {
    let mut w = Writer::new();
    w.bytes(&GUID_ALARM_GROUP);
    w.u32(5); // version
    w.u32(0);
    // Two default optional u16 limit fields: (-1, 100) × 2.
    w.u32(u32::MAX);
    w.u16(100);
    w.u32(u32::MAX);
    w.u16(100);
    for id in status_lang_ids {
        w.u32(id);
    }
    w.u32(1);
    w.u32(0);
    w.u32(13);
    w.u32(0);
    w.u32(name_id);
    // 9 empty optional CExpression slots.
    for _ in 0..9 {
        w.u32(0);
    }
    w.u32(1); // has_label
    w.u32(label_lang_id);
    w.u32(0);
    w.u32(13);
    for _ in 0..4 {
        w.bytes(&EMPTY_ALARM_EXPR);
    }
    w.bytes(&DEFAULT_MID_PAD);
    w.bytes(&EMPTY_ALARM_EXPR);
    w.u32(u32::MAX);
    w.bstr("AlarmGroup1");
    w.u32(13);
    for _ in 0..4 {
        w.bytes(&EMPTY_ALARM_EXPR);
    }
    let mut tail = DEFAULT_TAIL;
    tail[90..94].copy_from_slice(&order.to_le_bytes());
    w.bytes(&tail);
    w.o
}

fn find_target_stream(cfb: &Cfb, target_index: usize, suffix: &str) -> VijeoResult<String> {
    let storage = swx::target_storages(cfb)
        .into_iter()
        .nth(target_index)
        .ok_or_else(|| VijeoError::Internal(format!("target index {target_index} out of range")))?;
    let base = format!("/Targets/{storage}");
    let entries = cfb
        .walk_storage(&base)
        .map_err(|e| VijeoError::Internal(format!("walk {base}: {e}")))?;
    entries
        .filter(|e| e.is_stream())
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .find(|p| p.ends_with(suffix))
        .ok_or_else(|| VijeoError::Internal(format!("stream {suffix} no encontrado en {base}")))
}

/// Adds a new alarm group offline to `target_index`, mutating an already-open `TagDb` and
/// `LangTable` as well as writing `Alarms/AlarmUnitManager` and `Alarms/AlarmUnits` in `cfb`.
///
/// The caller is responsible for flushing `db.b` (`/Services/TagDatabase`), `db.ns`
/// (`/Services/NameServer`), and `lang.b` (`LangManagerData`) back to `cfb` (or use
/// [`add_alarm_group`] which handles all five streams automatically).
pub fn add_alarm_group_on_db(
    cfb: &mut Cfb,
    db: &mut TagDb,
    lang: &mut LangTable,
    target_index: usize,
    name: &str,
) -> VijeoResult<AlarmGroupAdded> {
    let name = name.trim();
    if db.active != target_index {
        db.select(target_index)?;
    }

    let mgr_path = find_target_stream(cfb, target_index, "/Alarms/AlarmUnitManager")?;
    let units_path = find_target_stream(cfb, target_index, "/Alarms/AlarmUnits")?;

    let mgr_bytes = swx::stream(cfb, &mgr_path)
        .ok_or_else(|| VijeoError::Internal(format!("no se pudo leer {mgr_path}")))?;
    let units_bytes = swx::stream(cfb, &units_path)
        .ok_or_else(|| VijeoError::Internal(format!("no se pudo leer {units_path}")))?;

    let mgr = ParsedAlarmUnitManager::parse(mgr_bytes)?;
    let (spans, active_end) = parse_alarm_units(&units_bytes, mgr.unit_count)?;

    // Register in NameServer and TagDatabase 4010 section 0x4D (validates name & uniqueness).
    let (tagdb_id, name_id) = db
        .add_alarm_group_entry(mgr.ns_group_id, name)
        .map_err(VijeoError::Internal)?;

    // Allocate display label + 13 status labels in LangManagerData.
    let label_lang_id = lang.add(name).map_err(VijeoError::Internal)?;
    let mut status_lang_ids = [0u32; 13];
    for (slot, label) in status_lang_ids.iter_mut().zip(ALARM_STATUS_LABELS.iter()) {
        *slot = lang.add(label).map_err(VijeoError::Internal)?;
    }

    // Choose next sequential order index.
    let next_order = spans
        .iter()
        .filter_map(|s| s.order)
        .max()
        .map(|m| m.saturating_add(1))
        .unwrap_or(0);

    let new_unit = build_default_alarm_group(name_id, label_lang_id, status_lang_ids, next_order);
    let mut new_units = Vec::with_capacity(active_end + new_unit.len());
    new_units.extend_from_slice(&units_bytes[..active_end]);
    new_units.extend_from_slice(&new_unit);

    let new_mgr = mgr.with_unit_count(mgr.unit_count + 1);
    swx::write_stream(cfb, &mgr_path, &new_mgr)?;
    swx::write_stream(cfb, &units_path, &new_units)?;

    Ok(AlarmGroupAdded {
        tagdb_id,
        name_id,
        label_lang_id,
        name: name.to_owned(),
    })
}

/// Adds a new alarm group offline to `target_index` in `cfb`, updating all five required streams:
/// `/Services/NameServer`, `/Services/TagDatabase`, `LangManager/LangManagerData`,
/// `Alarms/AlarmUnitManager`, and `Alarms/AlarmUnits`.
pub fn add_alarm_group(cfb: &mut Cfb, target_index: usize, name: &str) -> VijeoResult<AlarmGroupAdded> {
    let tagdb_bytes = swx::stream(cfb, "/Services/TagDatabase")
        .ok_or_else(|| VijeoError::Internal("falta /Services/TagDatabase".into()))?;
    let ns_bytes = swx::stream(cfb, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("falta /Services/NameServer".into()))?;
    let lang_path = find_target_stream(cfb, target_index, "/LangManager/LangManagerData")?;
    let lang_bytes = swx::stream(cfb, &lang_path)
        .ok_or_else(|| VijeoError::Internal(format!("no se pudo leer {lang_path}")))?;

    let mut db = TagDb::parse(tagdb_bytes, ns_bytes)?;
    let mut lang = LangTable::parse(lang_bytes).map_err(VijeoError::Internal)?;

    let added = add_alarm_group_on_db(cfb, &mut db, &mut lang, target_index, name)?;

    swx::write_stream(cfb, "/Services/TagDatabase", &db.b)?;
    swx::write_stream(cfb, "/Services/NameServer", &db.ns)?;
    swx::write_stream(cfb, &lang_path, &lang.b)?;

    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use crate::tagdb::{AlarmSettings, Settings};

    fn corpus(rel: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus")
            .join(rel)
    }

    #[test]
    fn default_alarm_group_matches_mcp_alarmas_byte_for_byte() {
        let path = corpus("McpAlarmas.vdz");
        if !path.exists() {
            return;
        }
        let mut cfb = swx::open_vdz(&path).expect("open McpAlarmas.vdz");
        let orig = swx::stream(&mut cfb, "/Targets/Target 1/Component 1/Alarms/AlarmUnits").unwrap();
        let built = build_default_alarm_group(50, 2, [3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15], 0);
        assert_eq!(built, orig, "build_default_alarm_group must match McpAlarmas.vdz byte-for-byte");
    }

    #[test]
    fn parse_alarm_units_across_all_corpus_projects() {
        let cases: &[(&str, bool, usize, u32, bool)] = &[
            ("McpAlarmas.vdz", true, 0, 1, true),
            ("cosas/cosas.SwxCF", false, 0, 1, true),
            ("McpDosTargets.vdz", true, 0, 1, true),
            ("McpDosTargets.vdz", true, 1, 1, true),
            ("analogicalarm/analogicalarm.SwxCF", false, 0, 1, true),
            ("McpCarpetas.vdz", true, 0, 11, true),
        ];
        for &(rel, is_vdz, target_idx, expected_cnt, expect_exact_len) in cases {
            let path = corpus(rel);
            if !path.exists() {
                continue;
            }
            let mut cfb = if is_vdz {
                swx::open_vdz(&path).expect(rel)
            } else {
                swx::open_swx(&path).expect(rel)
            };
            let mgr_path = find_target_stream(&cfb, target_idx, "/Alarms/AlarmUnitManager").unwrap();
            let units_path = find_target_stream(&cfb, target_idx, "/Alarms/AlarmUnits").unwrap();
            let mgr = ParsedAlarmUnitManager::parse(swx::stream(&mut cfb, &mgr_path).unwrap()).unwrap();
            assert_eq!(mgr.unit_count, expected_cnt, "{rel} target {target_idx}");
            let units = swx::stream(&mut cfb, &units_path).unwrap();
            let (spans, active_end) = parse_alarm_units(&units, mgr.unit_count).unwrap();
            assert_eq!(spans.len(), expected_cnt as usize, "{rel} target {target_idx}");
            if expect_exact_len {
                assert_eq!(active_end, units.len(), "{rel} target {target_idx} active_end == stream len");
            }
            // Verify contiguous spans from 0..active_end.
            let mut pos = 0;
            for s in &spans {
                assert_eq!(s.start, pos);
                pos = s.end;
            }
            assert_eq!(pos, active_end);
        }
    }

    #[test]
    fn add_alarm_group_roundtrip_on_mcp_alarmas() {
        let path = corpus("McpAlarmas.vdz");
        if !path.exists() {
            return;
        }
        let mut cfb = swx::open_vdz(&path).expect("open McpAlarmas.vdz");
        let added = add_alarm_group(&mut cfb, 0, "Alarmas_SET5").expect("add_alarm_group");
        assert_eq!(added.name, "Alarmas_SET5");
        assert!(added.tagdb_id > 1);
        assert!(added.name_id > 50);

        // Duplicate name must fail cleanly.
        assert!(add_alarm_group(&mut cfb, 0, "alarmas_set5").is_err());

        // Reload TagDb, LangTable, AlarmUnitManager, AlarmUnits and verify everything!
        let mut db = TagDb::parse(
            swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .expect("reparse TagDb");
        let groups = db.alarm_groups();
        assert!(groups.iter().any(|(id, n)| *id == added.tagdb_id && n == "Alarmas_SET5"));
        assert_eq!(db.names.name(added.name_id), Some("Alarmas_SET5"));

        // Verify a new BOOL alarm variable can be assigned to the new group.
        db.add_variable("TestAlarmVar", "BOOL", &Settings::default()).unwrap();
        let lang_path = find_target_stream(&cfb, 0, "/LangManager/LangManagerData").unwrap();
        let mut lang = LangTable::parse(swx::stream(&mut cfb, &lang_path).unwrap()).unwrap();
        assert_eq!(
            lang.entries.iter().find(|e| e.id == added.label_lang_id).map(|e| e.text.as_str()),
            Some("Alarmas_SET5")
        );
        db.set_alarm(
            "TestAlarmVar",
            &AlarmSettings {
                enabled: Some(true),
                message: Some("Falla SET5".into()),
                trigger: Some("when high".into()),
                severity: Some(2),
                group: Some("Alarmas_SET5".into()),
            },
            &mut lang,
        )
        .expect("assign alarm to newly added group");

        // Verify AlarmUnitManager and AlarmUnits parse cleanly with 2 units and 0 leftover bytes.
        let mgr = ParsedAlarmUnitManager::parse(
            swx::stream(&mut cfb, "/Targets/Target 1/Component 1/Alarms/AlarmUnitManager").unwrap(),
        )
        .unwrap();
        assert_eq!(mgr.unit_count, 2);
        let units = swx::stream(&mut cfb, "/Targets/Target 1/Component 1/Alarms/AlarmUnits").unwrap();
        let (spans, active_end) = parse_alarm_units(&units, mgr.unit_count).unwrap();
        assert_eq!(spans.len(), 2);
        assert_eq!(active_end, units.len());
        assert!(spans[1].is_group);
        assert_eq!(spans[1].name_id, Some(added.name_id));
        assert_eq!(spans[1].label_lang_id, Some(added.label_lang_id));
        assert_eq!(spans[1].order, Some(1));
    }

    #[test]
    fn add_alarm_group_roundtrip_on_real_ezeiza_set1() {
        let path = PathBuf::from(r"C:\Users\Operador\Desktop\BK\EZEIZA_SET1_VJD6.3_20261110.vdz");
        if !path.exists() {
            return;
        }
        let mut cfb = swx::open_vdz(&path).expect("open EZEIZA_SET1_VJD6.3_20261110.vdz");

        // Verify original EZEIZA_SET1 has 2 active alarm groups (Alarmas_SET1, Alarmas_SET3)
        // ending at 0x8e6 (before stale untruncated stream tail).
        let mgr0 = ParsedAlarmUnitManager::parse(
            swx::stream(&mut cfb, "/Targets/Target 1/Component 1/Alarms/AlarmUnitManager").unwrap(),
        )
        .unwrap();
        assert_eq!(mgr0.unit_count, 2);
        assert_eq!(mgr0.ns_group_id, 39);
        let units0 = swx::stream(&mut cfb, "/Targets/Target 1/Component 1/Alarms/AlarmUnits").unwrap();
        let (spans0, active_end0) = parse_alarm_units(&units0, mgr0.unit_count).unwrap();
        assert_eq!(spans0.len(), 2);
        assert_eq!(active_end0, 0x8e6);

        // Add Alarmas_SET5 and verify clean truncation of stale tail + valid 3-unit stream.
        let added = add_alarm_group(&mut cfb, 0, "Alarmas_SET5").expect("add Alarmas_SET5");
        assert_eq!(added.name, "Alarmas_SET5");

        let mgr1 = ParsedAlarmUnitManager::parse(
            swx::stream(&mut cfb, "/Targets/Target 1/Component 1/Alarms/AlarmUnitManager").unwrap(),
        )
        .unwrap();
        assert_eq!(mgr1.unit_count, 3);
        let units1 = swx::stream(&mut cfb, "/Targets/Target 1/Component 1/Alarms/AlarmUnits").unwrap();
        let (spans1, active_end1) = parse_alarm_units(&units1, mgr1.unit_count).unwrap();
        assert_eq!(spans1.len(), 3);
        assert_eq!(active_end1, units1.len());
        assert_eq!(units1.len(), 0x8e6 + 1135);
        assert_eq!(spans1[2].name_id, Some(added.name_id));
        assert_eq!(spans1[2].order, Some(4)); // max(3, 1) + 1 = 4

        let db = TagDb::parse(
            swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .expect("reparse TagDb on EZEIZA_SET1");
        let names: Vec<String> = db.alarm_groups().into_iter().map(|(_, n)| n).collect();
        assert!(names.contains(&"Alarmas_SET1".to_string()));
        assert!(names.contains(&"Alarmas_SET3".to_string()));
        assert!(names.contains(&"Alarmas_SET5".to_string()));
    }
}
