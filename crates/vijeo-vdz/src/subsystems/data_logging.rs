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

pub(crate) fn parse_data_logging(data: &[u8]) -> Result<DataLoggingReport, String> {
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
pub(super) struct ParsedDataLogging {
    version: u8,
    flags: u32,
    groups: Vec<RawDataLogGroup>,
    tail: RawDataLogTail,
}

pub(super) fn parse_data_logging_raw(data: &[u8]) -> Result<ParsedDataLogging, String> {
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

pub(super) fn serialize_data_logging_raw(dl: &ParsedDataLogging) -> Vec<u8> {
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

