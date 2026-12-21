//! Data Logging decoder and offline editor.

use std::io::Cursor;

use cfb::CompoundFile;
use serde::{Deserialize, Serialize};
use vijeo_core::{DataLogGroup, DataLoggingReport, VijeoError, VijeoResult};

use crate::swx;
use crate::widgets::bin::{Reader, Writer};
use crate::widgets::expr::Expr;

use super::{find_target_stream, Cfb, END_MARK};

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
        0 => "DRAM".to_owned(),
        1 => "SRAM".to_owned(),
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

pub(crate) fn parse_data_logging(data: &[u8]) -> Result<DataLoggingReport, String> {
    let parsed = parse_data_logging_raw(data)?;
    let groups = parsed
        .groups
        .into_iter()
        .map(|g| {
            let (trigger_condition, trigger_variable, status_variable) = match g.trigger {
                Some(t) => (
                    Some(trigger_condition_name(t.cond)),
                    Some(expr_display(&t.trigger_expr)),
                    t.status_expr.as_ref().map(expr_display),
                ),
                None => (None, None, None),
            };
            let (file_limit, num_days, num_files_to_keep) = match g.file_storage {
                Some(fs) => (file_limit_name(fs.file_limit_code), fs.num_days, fs.num_files_to_keep),
                None => (String::new(), 0, 0),
            };
            DataLogGroup {
                name: g.name,
                sampling_type: sampling_type_name(g.sampling_code),
                deviation: g.deviation_bits.map(f32::from_bits).unwrap_or(0.0),
                trigger_condition,
                trigger_variable,
                status_variable,
                interval_seconds: g.interval_seconds,
                storage_type: storage_type_name(g.storage_code),
                ram_records: g.ram_records,
                file_limit,
                num_days,
                num_files_to_keep,
            }
        })
        .collect();

    let (flush_time, start_of_day) = match parsed.tail {
        RawDataLogTail::Structured { flush_hour, flush_min, start_hour, start_min, .. } => {
            (format!("{flush_hour:02}:{flush_min:02}"), format!("{start_hour:02}:{start_min:02}"))
        }
        RawDataLogTail::Raw(_) => ("00:00".to_owned(), "00:00".to_owned()),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RawFileStorage {
    file_limit_code: u8,
    num_days: u16,
    num_files_to_keep: u16,
}

#[derive(Debug, Clone)]
struct RawDataLogGroup {
    name: String,
    sampling_code: u8,
    /// Present in `DataLoggingStream` version >= 6.
    deviation_bits: Option<u32>,
    trigger: Option<RawDataLogTrigger>,
    interval_seconds: u32,
    storage_code: u8,
    ram_records: u16,
    /// Present when `storage_code == 2` (`SRAMANDFILE`), and absent on memory-only (`DRAM`/`SRAM`) groups.
    file_storage: Option<RawFileStorage>,
    /// Trailing group byte + `END_MARK` present in `DataLoggingStream` version >= 4.
    extra: Option<u8>,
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
pub(super) struct ParsedDataLogging {
    version: u8,
    flags: u32,
    groups: Vec<RawDataLogGroup>,
    tail: RawDataLogTail,
}

fn has_end_mark_at(b: &[u8], offset: usize) -> bool {
    b.get(offset..offset + 4)
        .is_some_and(|s| u32::from_le_bytes(s.try_into().unwrap()) == END_MARK)
}

pub(super) fn parse_data_logging_raw(data: &[u8]) -> Result<ParsedDataLogging, String> {
    let mut r = Reader::new(data);
    let version = r.u8()?;
    let flags = r.u32()?;
    let group_count = r.u8()? as usize;

    let has_deviation = version >= 6;
    let has_end_mark = version >= 4;

    let mut groups = Vec::with_capacity(group_count);
    for _ in 0..group_count {
        let name = r.bstr()?;
        let sampling_code = r.u8()?;
        let deviation_bits = if has_deviation { Some(r.u32()?) } else { None };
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

        // In Vijeo-Designer (`public.xsd`: DRAM=0, SRAM=1, SRAMANDFILE=2), the 5 file-storage
        // bytes (`file_limit`, `num_days`, `num_files_to_keep`) are stored only for `SRAMANDFILE` (2).
        // For `version >= 4`, we also tolerate legacy files where `END_MARK` appears at +6 after
        // `ram_records` on non-2 storage codes.
        let read_file_fields = if storage_code == 2 {
            true
        } else if has_end_mark {
            !has_end_mark_at(r.b, r.p + 1) && has_end_mark_at(r.b, r.p + 6)
        } else {
            false
        };
        let file_storage = if read_file_fields {
            let file_limit_code = r.u8()?;
            let num_days = r.u16()?;
            let num_files_to_keep = r.u16()?;
            Some(RawFileStorage { file_limit_code, num_days, num_files_to_keep })
        } else {
            None
        };

        let extra = if has_end_mark {
            let e = r.u8()?;
            r.expect_u32(END_MARK, "DataLoggingGroup end mark")?;
            Some(e)
        } else {
            None
        };

        groups.push(RawDataLogGroup {
            name,
            sampling_code,
            deviation_bits,
            trigger,
            interval_seconds,
            storage_code,
            ram_records,
            file_storage,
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

pub(super) fn serialize_data_logging_raw(dl: &ParsedDataLogging) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(dl.version);
    w.u32(dl.flags);
    w.u8(dl.groups.len() as u8);
    for g in &dl.groups {
        w.bstr(&g.name);
        w.u8(g.sampling_code);
        if let Some(dev) = g.deviation_bits {
            w.u32(dev);
        }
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
        if let Some(fs) = g.file_storage {
            w.u8(fs.file_limit_code);
            w.u16(fs.num_days);
            w.u16(fs.num_files_to_keep);
        }
        if let Some(extra) = g.extra {
            w.u8(extra);
            w.u32(END_MARK);
        }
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
        "dram" => Ok(0),
        "sram" => Ok(1),
        "sramandfile" | "sram_and_file" | "sram+file" => Ok(2),
        _ => Err(VijeoError::Internal(format!(
            "invalid storage_type '{s}': expected 'DRAM', 'SRAM', or 'SRAMANDFILE'"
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

                let file_storage = if storage_code == 2 {
                    Some(RawFileStorage {
                        file_limit_code,
                        num_days: num_days.unwrap_or(7),
                        num_files_to_keep: num_files_to_keep.unwrap_or(10),
                    })
                } else {
                    None
                };

                parsed.groups.push(RawDataLogGroup {
                    name: name.clone(),
                    sampling_code,
                    deviation_bits: (parsed.version >= 6).then(|| deviation.unwrap_or(0.0).to_bits()),
                    trigger: None,
                    interval_seconds: interval_sec.unwrap_or(60),
                    storage_code,
                    ram_records: ram_records.unwrap_or(100),
                    file_storage,
                    extra: (parsed.version >= 4).then_some(0),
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
                    if parsed.version >= 6 {
                        grp.deviation_bits = Some(dev.to_bits());
                    }
                }
                if let Some(st) = new_storage {
                    grp.storage_code = st;
                    if st == 2 && grp.file_storage.is_none() {
                        grp.file_storage = Some(RawFileStorage {
                            file_limit_code: 0,
                            num_days: 7,
                            num_files_to_keep: 10,
                        });
                    } else if st != 2 {
                        grp.file_storage = None;
                    }
                }
                if let Some(rr) = ram_records {
                    grp.ram_records = *rr;
                }
                if let Some(fs) = grp.file_storage.as_mut() {
                    if let Some(fl) = new_file_limit {
                        fs.file_limit_code = fl;
                    }
                    if let Some(nd) = num_days {
                        fs.num_days = *nd;
                    }
                    if let Some(nf) = num_files_to_keep {
                        fs.num_files_to_keep = *nf;
                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_v6_sram_only_and_sram_and_file() {
        // Matches real Vijeo 6.2/6.3 DataLoggingStream v6 with SRAM-only (code 1, no file fields)
        // and SRAMANDFILE (code 2, with 5-byte file storage fields).
        let mut w = Writer::new();
        w.u8(6); // version 6
        w.u32(2); // flags
        w.u8(2); // 2 groups

        // Group 1: SRAM-only (storage_code = 1), 300 RAM records, deviation 0.0, interval 1s.
        w.bstr("LoggingGroup01");
        w.u8(0); // Periodic
        w.u32(0.0f32.to_bits());
        w.u32(1);
        w.u8(1); // SRAM
        w.u16(300);
        w.u8(0); // extra
        w.u32(END_MARK);

        // Group 2: SRAMANDFILE (storage_code = 2), deviation 20.0, interval 60s.
        w.bstr("LoggingGroup02_Dev");
        w.u8(0); // Periodic
        w.u32(20.0f32.to_bits());
        w.u32(60);
        w.u8(2); // SRAMANDFILE
        w.u16(100);
        w.u8(0); // Days
        w.u16(7);
        w.u16(10);
        w.u8(0); // extra
        w.u32(END_MARK);

        // Tail schedule: 00:00 / 00:00 + trailing bytes.
        w.bytes(&[0, 0, 1, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0]);

        let raw = parse_data_logging_raw(&w.o).expect("parse v6 mixed groups");
        assert_eq!(serialize_data_logging_raw(&raw), w.o);

        let rep = parse_data_logging(&w.o).expect("report v6 mixed groups");
        assert_eq!(rep.groups.len(), 2);
        assert_eq!(rep.groups[0].storage_type, "SRAM");
        assert_eq!(rep.groups[0].ram_records, 300);
        assert_eq!(rep.groups[0].num_days, 0);
        assert_eq!(rep.groups[0].num_files_to_keep, 0);
        assert_eq!(rep.groups[1].storage_type, "SRAMANDFILE");
        assert_eq!(rep.groups[1].deviation, 20.0);
        assert_eq!(rep.groups[1].num_days, 7);
        assert_eq!(rep.groups[1].num_files_to_keep, 10);
    }

    #[test]
    fn roundtrip_v5_and_v3_legacy_streams() {
        // v5 SRAM-only (no deviation f32, no file fields, has extra + END_MARK).
        let mut v5 = Writer::new();
        v5.u8(5);
        v5.u32(2);
        v5.u8(1);
        v5.bstr("LoggingGroup01");
        v5.u8(0);
        v5.u32(1);
        v5.u8(1); // SRAM
        v5.u16(100);
        v5.u8(0);
        v5.u32(END_MARK);
        v5.bytes(&[0, 0, 1, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0]);

        let parsed5 = parse_data_logging_raw(&v5.o).expect("parse v5");
        assert_eq!(serialize_data_logging_raw(&parsed5), v5.o);
        let rep5 = parse_data_logging(&v5.o).unwrap();
        assert_eq!(rep5.groups[0].storage_type, "SRAM");
        assert_eq!(rep5.groups[0].ram_records, 100);

        // v3 SRAMANDFILE (no deviation f32, no extra, no END_MARK).
        let mut v3 = Writer::new();
        v3.u8(3);
        v3.u32(2);
        v3.u8(1);
        v3.bstr("LoggingGroup01");
        v3.u8(0);
        v3.u32(60);
        v3.u8(2); // SRAMANDFILE
        v3.u16(50);
        v3.u8(0);
        v3.u16(3);
        v3.u16(10);
        v3.bytes(&[0, 0, 0, 0, 0]);

        let parsed3 = parse_data_logging_raw(&v3.o).expect("parse v3");
        assert_eq!(serialize_data_logging_raw(&parsed3), v3.o);
        let rep3 = parse_data_logging(&v3.o).unwrap();
        assert_eq!(rep3.groups[0].storage_type, "SRAMANDFILE");
        assert_eq!(rep3.groups[0].interval_seconds, 60);
        assert_eq!(rep3.groups[0].ram_records, 50);
        assert_eq!(rep3.groups[0].num_days, 3);
        assert_eq!(rep3.groups[0].num_files_to_keep, 10);
    }

    #[test]
    fn installed_vd62_samples_roundtrip_datalogging_and_bitmap_manager() {
        let root = std::path::Path::new(r"C:\Users\Public\Documents\Vijeo-Designer 6.2\Vijeo-Manager");
        if !root.exists() {
            return;
        }
        fn collect(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    collect(&p, out);
                } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("SwxCF")) {
                    out.push(p);
                }
            }
        }
        let mut files = Vec::new();
        collect(root, &mut files);
        files.sort();
        let mut dl_ok = 0usize;
        let mut bm_ok = 0usize;
        let mut rm_ok = 0usize;
        for f in &files {
            let mut cfb = swx::open_swx(f).unwrap_or_else(|e| panic!("open {}: {e}", f.display()));
            let n = swx::target_storages(&cfb).len();
            for ti in 0..n {
                if let Some(p) = find_target_stream(&cfb, ti, "/DataLogging/DataLoggingStream").unwrap() {
                    let orig = swx::stream(&mut cfb, &p).unwrap();
                    let raw = parse_data_logging_raw(&orig).unwrap_or_else(|e| panic!("{} dl: {e}", f.display()));
                    assert_eq!(serialize_data_logging_raw(&raw), orig, "{} dl roundtrip", f.display());
                    let _ = parse_data_logging(&orig).unwrap_or_else(|e| panic!("{} dl report: {e}", f.display()));
                    dl_ok += 1;
                }
                if let Some(p) = find_target_stream(&cfb, ti, "/BitmapManager/BitmapManagerData").unwrap() {
                    let orig = swx::stream(&mut cfb, &p).unwrap();
                    let raw = super::super::resources::parse_bitmap_manager(&orig)
                        .unwrap_or_else(|e| panic!("{} bm: {e}", f.display()));
                    assert_eq!(super::super::resources::serialize_bitmap_manager(&raw), orig, "{} bm roundtrip", f.display());
                    bm_ok += 1;
                }
                if let Some(p) = find_target_stream(&cfb, ti, "/ResourceManagerStorage/ResourceManagerStream").unwrap() {
                    let orig = swx::stream(&mut cfb, &p).unwrap();
                    let raw = super::super::resources::parse_resource_manager(&orig)
                        .unwrap_or_else(|e| panic!("{} rm: {e}", f.display()));
                    assert_eq!(super::super::resources::serialize_resource_manager(&raw), orig, "{} rm roundtrip", f.display());
                    let _ = super::super::resources::list_resources(&mut cfb, ti)
                        .unwrap_or_else(|e| panic!("{} list_resources: {e}", f.display()));
                    rm_ok += 1;
                }
                let _ = super::super::read_subsystems(&mut cfb, ti)
                    .unwrap_or_else(|e| panic!("{} read_subsystems: {e}", f.display()));
            }
        }
        assert!(dl_ok >= 9, "expected at least 9 DataLoggingStream samples, got {dl_ok}");
        assert!(bm_ok >= 9, "expected at least 9 BitmapManagerData samples, got {bm_ok}");
        assert!(rm_ok >= 9, "expected at least 9 ResourceManagerStream samples, got {rm_ok}");
    }
}

