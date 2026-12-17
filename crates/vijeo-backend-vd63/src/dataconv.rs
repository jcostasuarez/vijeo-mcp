//! `DataConverter.exe` (help §20.5.3.2-3): converts `.rcp` recipes and `.dat` logs to CSV/TXT, and CSV to `.rcp`.
//!
//! Console executable: returns 0 on success and writes to stdout (with `-v`, progress).
//! Output filenames match the input files; what was written is determined by comparing the
//! output directory before and after.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use vijeo_core::{DataConvertMode, DataConvertRequest, DataConvertResult, DataDateFormat, VijeoError, VijeoResult};

pub const EXE: &str = "DataConverter.exe";

/// DataConverter arguments for `req` (paths already validated).
pub fn arguments(req: &DataConvertRequest) -> VijeoResult<Vec<String>> {
    let mut a = vec!["-i".to_owned(), req.input.to_string_lossy().into_owned(), "-o".to_owned(), req.output.to_string_lossy().into_owned()];
    match req.mode {
        DataConvertMode::ToCsv => {}
        DataConvertMode::RcpToSimpleCsv => a.push("-csr".into()),
        DataConvertMode::RcpToRuntimeCsv => a.push("-crf".into()),
        DataConvertMode::CsvToRcp => a.push("-ccr".into()),
        DataConvertMode::RuntimeCsvToRcp => a.push("-cfr".into()),
    }
    if let Some(rp) = &req.recipe_dir {
        if !matches!(req.mode, DataConvertMode::CsvToRcp | DataConvertMode::RuntimeCsvToRcp) {
            return Err(VijeoError::invalid("recipe_dir", "only valid for csv_to_rcp and runtime_csv_to_rcp"));
        }
        a.push("-rp".into());
        a.push(rp.to_string_lossy().into_owned());
    } else if req.mode == DataConvertMode::CsvToRcp {
        return Err(VijeoError::invalid("recipe_dir", "csv_to_rcp validates the CSV against the .rcp recipes downloaded from the HMI: specify their folder"));
    }
    if req.subfolders {
        a.push("-s".into());
    }
    if req.keep_structure {
        if !req.subfolders {
            return Err(VijeoError::invalid("keep_structure", "only makes sense with subfolders"));
        }
        a.push("-b".into());
    }
    if req.overwrite {
        a.push("-cw".into());
    }
    if req.headers {
        a.push("-ch".into());
    }
    if let Some(d) = req.date_format {
        a.push(
            match d {
                DataDateFormat::MmDdYy => "-ct",
                DataDateFormat::YyMmDd => "-ct0",
                DataDateFormat::DdMmYy => "-ct1",
                DataDateFormat::YyyyMmDd => "-ct3",
                DataDateFormat::DdMmYyyy => "-ct4",
            }
            .into(),
        );
    }
    if let Some(d) = &req.delimiter {
        let c = if d.eq_ignore_ascii_case("tab") {
            "t".to_owned()
        } else {
            let mut chars = d.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c != '|' && !c.is_whitespace() && c != '"' => c.to_string(),
                _ => return Err(VijeoError::invalid("delimiter", "must be a single character (not `|`, quotes, or whitespace) or `tab`")),
            }
        };
        a.push(format!("-d{c}"));
    }
    a.push("-v".into());
    Ok(a)
}

/// Modification timestamp of every file under `dir`.
fn listing(dir: &Path) -> BTreeMap<PathBuf, Option<SystemTime>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.filter_map(Result::ok) {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.insert(p, e.metadata().and_then(|m| m.modified()).ok());
            }
        }
    }
    out
}

/// Launches DataConverter with `args` and waits up to `timeout`. The process is tied to the MCP job.
pub fn run(exe: &Path, req: &DataConvertRequest, timeout: Duration) -> VijeoResult<DataConvertResult> {
    let args = arguments(req)?;
    let before = listing(&req.output);
    let t0 = Instant::now();
    let mut child = Command::new(exe)
        .args(&args)
        .current_dir(exe.parent().unwrap_or(Path::new(".")))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| VijeoError::Internal(format!("failed to launch {}: {e}", exe.display())))?;
    vijeo_ui::process::tie_child(&child);
    let mut out = child.stdout.take().expect("stdout");
    let mut err = child.stderr.take().expect("stderr");
    let out_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out.read_to_end(&mut b);
        b
    });
    let err_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err.read_to_end(&mut b);
        b
    });
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    let wait_t = std::thread::spawn(move || {
        let _ = tx.send(child.wait());
    });
    let status = match rx.recv_timeout(timeout) {
        Ok(res) => {
            let _ = wait_t.join();
            res.map_err(|e| VijeoError::Internal(format!("DataConverter: {e}")))?
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            let _ = vijeo_ui::process::kill(pid);
            let _ = wait_t.join();
            return Err(VijeoError::Timeout { op: "DataConverter".into(), ms: timeout.as_millis() as u64 });
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            let _ = wait_t.join();
            return Err(VijeoError::Internal("DataConverter: wait unexpectedly interrupted".into()));
        }
    };
    let mut log: Vec<String> = Vec::new();
    for bytes in [out_t.join().unwrap_or_default(), err_t.join().unwrap_or_default()] {
        log.extend(crate::reports::decode_text(&bytes).lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).map(str::to_owned));
    }
    let after = listing(&req.output);
    let output_files = after.into_iter().filter(|(p, m)| before.get(p) != Some(m)).map(|(p, _)| p).collect();
    let errors: Vec<String> = log.iter().filter(|l| is_error_line(l)).cloned().collect();
    Ok(DataConvertResult { ok: status.success() && errors.is_empty(), exit_code: status.code(), errors, output_files, log, duration_ms: t0.elapsed().as_millis() as u64 })
}

/// Line from DataConverter output that signals a failure. On invalid input it still exits with 0
/// (`<file>:  Not a valid DAT file`, verified); the remaining patterns come from its own help.
fn is_error_line(l: &str) -> bool {
    let l = l.to_ascii_lowercase();
    ["not a valid", "not found", "error", "failed", "invalid", "cannot", "unable"].iter().any(|k| l.contains(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(mode: DataConvertMode) -> DataConvertRequest {
        serde_json::from_value(serde_json::json!({ "input": r"C:\in", "output": r"C:\out dir", "mode": mode })).unwrap()
    }

    #[test]
    fn builds_arguments() {
        let mut r = req(DataConvertMode::ToCsv);
        r.subfolders = true;
        r.keep_structure = true;
        r.overwrite = true;
        r.headers = true;
        r.date_format = Some(DataDateFormat::DdMmYyyy);
        r.delimiter = Some("tab".into());
        assert_eq!(arguments(&r).unwrap(), ["-i", r"C:\in", "-o", r"C:\out dir", "-s", "-b", "-cw", "-ch", "-ct4", "-dt", "-v"]);
        let mut r = req(DataConvertMode::CsvToRcp);
        assert!(arguments(&r).is_err(), "csv_to_rcp without recipe_dir");
        r.recipe_dir = Some(r"C:\rcp".into());
        assert_eq!(arguments(&r).unwrap(), ["-i", r"C:\in", "-o", r"C:\out dir", "-ccr", "-rp", r"C:\rcp", "-v"]);
        let mut r = req(DataConvertMode::ToCsv);
        r.delimiter = Some("|".into());
        assert!(arguments(&r).is_err());
        r.delimiter = Some(";".into());
        assert!(arguments(&r).unwrap().contains(&"-d;".to_owned()));
        let mut r = req(DataConvertMode::RcpToSimpleCsv);
        r.recipe_dir = Some(r"C:\rcp".into());
        assert!(arguments(&r).is_err(), "recipe_dir outside .rcp conversions");
        let mut r = req(DataConvertMode::ToCsv);
        r.keep_structure = true;
        assert!(arguments(&r).is_err(), "keep_structure without subfolders");
    }

    #[test]
    fn recognizes_error_lines() {
        assert!(is_error_line(r"C:\x\roto.dat:  Not a valid DAT file"));
        assert!(is_error_line("Input file or folder not found"));
        assert!(!is_error_line("Finished processing files."));
        assert!(!is_error_line("DataConverter, Copyright c 2003 - 2022, Schneider-Electric, All Rights Reserved"));
    }
}
