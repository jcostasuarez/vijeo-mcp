//! XML validation against the installation's `public.xsd`, without Vijeo.
//!
//! Validates with .NET's `System.Xml` (XSD 1.0) via Windows PowerShell, which is present on every Windows
//! system (there is no complete XSD validator in Rust). To avoid relaunching PowerShell and recompiling
//! `public.xsd` on every call, the script (`xsd_validate.ps1`, embedded with `-EncodedCommand`) runs as a
//! persistent worker tied to the process (`tie_child`), communicating over NDJSON on stdin/stdout and caching
//! the compiled `XmlSchemaSet` in memory by path, modification time, and size.
//! `public.xsd` 6.3 is invalid XSD 1.0 in two places: the script patches them in memory and reports them (`relaxed`).

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use vijeo_core::{MessageSeverity, VijeoError, VijeoResult, XmlIssue, XmlIssueGroup, XmlValidation};

const SCRIPT: &str = include_str!("../scripts/xsd_validate.ps1");
const TIMEOUT: Duration = Duration::from_secs(120);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Serialize)]
struct WireRequest<'a> {
    xml: &'a str,
    xsd: &'a str,
    max: usize,
}

#[derive(Deserialize)]
struct ReadyMsg {
    ready: bool,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct RawIssue {
    severity: String,
    #[serde(default)]
    line: u32,
    #[serde(default)]
    column: u32,
    message: String,
}

#[derive(Deserialize)]
struct RawGroup {
    severity: String,
    message: String,
    count: usize,
    #[serde(default)]
    first_line: u32,
}

#[derive(Deserialize)]
struct Raw {
    #[serde(default = "default_true")]
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    errors: usize,
    #[serde(default)]
    warnings: usize,
    #[serde(default)]
    fatal: Option<String>,
    #[serde(default)]
    relaxed: Vec<String>,
    #[serde(default)]
    issues: Vec<RawIssue>,
    #[serde(default)]
    summary: Vec<RawGroup>,
}

fn default_true() -> bool {
    true
}

fn severity(s: &str) -> MessageSeverity {
    if s == "warning" {
        MessageSeverity::Warning
    } else {
        MessageSeverity::Error
    }
}

/// Standard Base64 (for `-EncodedCommand`).
fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `-EncodedCommand` expects the script in UTF-16 LE and Base64 (without a leading BOM).
fn encoded_command(script: &str) -> String {
    let clean = script.trim_start_matches('\u{feff}');
    let utf16: Vec<u8> = clean.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64(&utf16)
}

struct XsdWorker {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<std::io::Result<String>>,
    stderr_lines: Arc<Mutex<Vec<String>>>,
}

impl XsdWorker {
    fn spawn() -> VijeoResult<Self> {
        let mut child = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &encoded_command(SCRIPT)])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| VijeoError::Internal(format!("failed to launch powershell.exe to validate XML: {e}")))?;
        vijeo_ui::process::tie_child(&child);

        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        if tx.send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        break;
                    }
                }
            }
        });

        let stderr_lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let stderr_buf = Arc::clone(&stderr_lines);
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                if let Ok(mut g) = stderr_buf.lock() {
                    if g.len() >= 16 {
                        g.remove(0);
                    }
                    g.push(t.to_owned());
                }
            }
        });

        let mut worker = XsdWorker { child, stdin, rx, stderr_lines };
        match worker.rx.recv_timeout(STARTUP_TIMEOUT) {
            Ok(Ok(line)) => {
                let trimmed = line.trim().trim_start_matches('\u{feff}');
                match serde_json::from_str::<ReadyMsg>(trimmed) {
                    Ok(m) if m.ready => Ok(worker),
                    Ok(m) => {
                        let why = m.error.unwrap_or_else(|| worker.last_stderr());
                        worker.kill();
                        Err(VijeoError::Internal(format!("XSD validator (System.Xml) failed to start: {why}")))
                    }
                    Err(e) => {
                        let why = worker.last_stderr();
                        worker.kill();
                        Err(VijeoError::Internal(format!("unexpected initial response from XSD validator: {e} ({why})")))
                    }
                }
            }
            Ok(Err(e)) => {
                worker.kill();
                Err(VijeoError::Internal(format!("error reading from XSD validator on startup: {e}")))
            }
            Err(RecvTimeoutError::Timeout) => {
                worker.kill();
                Err(VijeoError::Timeout { op: "start XSD validator".into(), ms: STARTUP_TIMEOUT.as_millis() as u64 })
            }
            Err(RecvTimeoutError::Disconnected) => {
                let why = worker.last_stderr();
                worker.kill();
                Err(VijeoError::Internal(format!("System.Xml validator exited on startup: {why}")))
            }
        }
    }

    fn last_stderr(&self) -> String {
        self.stderr_lines
            .lock()
            .ok()
            .and_then(|g| g.last().cloned())
            .unwrap_or_else(|| "no output".to_owned())
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn request(&mut self, json_line: &[u8]) -> Result<Raw, WorkerError> {
        if let Err(e) = self.stdin.write_all(json_line).and_then(|()| self.stdin.write_all(b"\n")).and_then(|()| self.stdin.flush()) {
            return Err(WorkerError::Dead(format!("writing request: {e}")));
        }
        match self.rx.recv_timeout(TIMEOUT) {
            Ok(Ok(line)) => {
                let trimmed = line.trim().trim_start_matches('\u{feff}');
                serde_json::from_str::<Raw>(trimmed)
                    .map_err(|e| WorkerError::Protocol(format!("unrecognized validation result: {e}")))
            }
            Ok(Err(e)) => Err(WorkerError::Dead(format!("reading response: {e}"))),
            Err(RecvTimeoutError::Timeout) => Err(WorkerError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(WorkerError::Dead(self.last_stderr())),
        }
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum WorkerError {
    Dead(String),
    Protocol(String),
    Timeout,
}

static WORKER: Mutex<Option<XsdWorker>> = Mutex::new(None);

/// Shuts down the persistent XSD validation worker (if running).
#[allow(dead_code)]
pub fn shutdown_worker() {
    if let Ok(mut slot) = WORKER.lock() {
        if let Some(mut w) = slot.take() {
            drop(w.stdin);
            let _ = w.rx.recv_timeout(Duration::from_millis(500));
            if matches!(w.child.try_wait(), Ok(None)) {
                let _ = w.child.kill();
            }
            let _ = w.child.wait();
        }
    }
}

/// Validates `xml` against `xsd`. Validation errors are returned in the result rather than as a call error.
pub fn validate(xml: &Path, xsd: &Path, max_issues: usize) -> VijeoResult<XmlValidation> {
    let xml_s = xml.to_string_lossy();
    let xsd_s = xsd.to_string_lossy();
    let payload = serde_json::to_vec(&WireRequest { xml: &xml_s, xsd: &xsd_s, max: max_issues })
        .map_err(|e| VijeoError::Internal(e.to_string()))?;

    let mut slot = WORKER.lock().unwrap_or_else(|e| e.into_inner());
    for attempt in 0..2 {
        let reuse = slot.as_mut().is_some_and(XsdWorker::is_alive);
        let need_spawn = !reuse;
        if need_spawn {
            if let Some(mut old) = slot.take() {
                old.kill();
            }
            *slot = Some(XsdWorker::spawn()?);
        }
        let worker = slot.as_mut().expect("freshly spawned worker");
        match worker.request(&payload) {
            Ok(raw) => {
                if !raw.ok {
                    let why = raw.error.unwrap_or_else(|| "unknown error".to_owned());
                    return Err(VijeoError::Internal(format!("System.Xml validation failed: {why}")));
                }
                return Ok(to_validation(raw, xml, xsd));
            }
            Err(WorkerError::Timeout) => {
                if let Some(mut w) = slot.take() {
                    w.kill();
                }
                return Err(VijeoError::Timeout { op: "validate XML".into(), ms: TIMEOUT.as_millis() as u64 });
            }
            Err(WorkerError::Protocol(msg)) => {
                if let Some(mut w) = slot.take() {
                    w.kill();
                }
                return Err(VijeoError::Internal(msg));
            }
            Err(WorkerError::Dead(why)) => {
                if let Some(mut w) = slot.take() {
                    w.kill();
                }
                if attempt == 0 && !need_spawn {
                    continue;
                }
                return Err(VijeoError::Internal(format!("System.Xml validation failed: {why}")));
            }
        }
    }
    unreachable!()
}

fn to_validation(raw: Raw, xml: &Path, xsd: &Path) -> XmlValidation {
    let mut notes: Vec<String> = Vec::new();
    if !raw.relaxed.is_empty() {
        notes.push(format!("public.xsd is not valid XSD 1.0; patched in memory for validation: {}", raw.relaxed.join("; ")));
    }
    let mut summary: Vec<XmlIssueGroup> = raw
        .summary
        .into_iter()
        .map(|g| XmlIssueGroup { severity: severity(&g.severity), message: g.message, count: g.count, first_line: g.first_line })
        .collect();
    summary.sort_by_key(|a| (a.severity != MessageSeverity::Error, std::cmp::Reverse(a.count)));
    XmlValidation {
        path: xml.to_path_buf(),
        schema: xsd.to_path_buf(),
        valid: raw.errors == 0 && raw.fatal.is_none(),
        errors: raw.errors,
        warnings: raw.warnings,
        fatal: raw.fatal,
        summary,
        issues: raw.issues.into_iter().map(|i| XmlIssue { severity: severity(&i.severity), line: i.line, column: i.column, message: i.message }).collect(),
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn script_fits_in_a_command_line() {
        assert!(encoded_command(SCRIPT).len() < 30_000);
    }

    #[test]
    fn validates_with_dotnet() {
        let dir = std::env::temp_dir().join(format!("vijeo-xsd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let xsd = dir.join("s.xsd");
        std::fs::write(
            &xsd,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="A"><xs:complexType><xs:sequence><xs:element name="B" maxOccurs="unbounded"><xs:complexType>
    <xs:attribute name="N" type="xs:int" use="required"/></xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
        )
        .unwrap();
        let ok = dir.join("ok.xml");
        std::fs::write(&ok, r#"<A><B N="1"/><B N="2"/></A>"#).unwrap();
        let bad = dir.join("bad.xml");
        std::fs::write(&bad, r#"<A><B N="x"/><B/><B N="y"/><C/></A>"#).unwrap();
        let broken = dir.join("broken.xml");
        std::fs::write(&broken, "<A><B N=\"1\"></A>").unwrap();

        let r = validate(&ok, &xsd, 10).unwrap();
        assert!(r.valid && r.errors == 0, "{r:?}");
        let t0 = Instant::now();
        let r = validate(&bad, &xsd, 2).unwrap();
        let warm_ms = t0.elapsed().as_millis();
        assert!(!r.valid);
        assert_eq!(r.errors, 4, "{r:?}");
        assert_eq!(r.issues.len(), 2);
        assert_eq!(r.issues[0].line, 1);
        // The two non-integer N values share a message except for the value; the missing attribute and element C are separate.
        assert!(r.summary.iter().map(|g| g.count).sum::<usize>() == 4);
        let r = validate(&broken, &xsd, 10).unwrap();
        assert!(!r.valid && r.fatal.is_some(), "{r:?}");
        eprintln!("xsd warm validate: {warm_ms} ms");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validates_real_public_xsd_cached() {
        let public_xsd = Path::new(r"C:\Program Files (x86)\Schneider Electric\Vijeo-Designer 6.3\Vijeo-Frame\XML\public.xsd");
        let sample_xml = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/xml/McpAlarmas.vxml");
        if !public_xsd.is_file() || !sample_xml.is_file() {
            eprintln!("missing public.xsd or McpAlarmas.vxml corpus: skipping");
            return;
        }
        let t0 = Instant::now();
        let r1 = validate(&sample_xml, public_xsd, 20).unwrap();
        let cold_ms = t0.elapsed().as_millis();
        let t1 = Instant::now();
        let r2 = validate(&sample_xml, public_xsd, 20).unwrap();
        let warm_ms = t1.elapsed().as_millis();
        assert_eq!(r1.errors, r2.errors);
        assert_eq!(r1.warnings, r2.warnings);
        assert!(!r1.notes.is_empty(), "public.xsd should report in-memory patches");
        assert_eq!(r1.notes, r2.notes);
        eprintln!("public.xsd validate: 1st={cold_ms} ms, 2nd(cached)={warm_ms} ms");
    }
}
