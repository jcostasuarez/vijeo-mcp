//! Native 32-bit COM bridge to `Vijeo-Frame\ScriptEngine.dll`.
//!
//! Speaks the NDJSON stdin/stdout protocol expected by `vijeo_backend_vd63::script`:
//! - Startup: emits `{"ready":true}` (or `{"ready":false,"error":"..."}` and exits 1).
//! - Request line: `{"batches":[{"symbols":[[name,type],...],"objects":[[name,type],...],"scripts":[src,...]}]}`
//! - Response line: `{"ok":true,"batches":[[{"hresult":0,"compiled":"...","errors":[...],"warnings":[...]}]]}`
//! - Cleanly exits on stdin EOF.
//!
//! Environment variables:
//! - `VIJEO_MCP_FRAME_DIR`: optional path to the selected `Vijeo-Frame` directory (loads `ScriptEngine.dll`
//!   directly via `DllGetClassObject` so side-by-side Vijeo installations don't collide on global COM registration;
//!   falls back to `CoCreateInstance` if unset or unavailable)
//! - `VIJEO_MCP_MATH_XML`: optional path to `Vijeo-Frame\MathMethodDefine.xml`
//! - `VIJEO_MCP_SCRIPT_LOG`: optional path to append validator callback traces

mod com;
mod tables;

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::com::{CompileResult, ScriptEngine};
use crate::tables::{ApiTables, BatchSymbols};

#[derive(Deserialize)]
struct BatchInput {
    #[serde(default)]
    symbols: Vec<(String, String)>,
    #[serde(default)]
    objects: Vec<(String, String)>,
    #[serde(default)]
    scripts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Request {
    Multi { batches: Vec<BatchInput> },
    Single(BatchInput),
}

#[derive(Serialize)]
struct ReadyMsg<'a> {
    ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
}

#[derive(Serialize)]
struct OkResponse {
    ok: bool,
    batches: Vec<Vec<CompileResult>>,
}

#[derive(Serialize)]
struct ErrResponse<'a> {
    ok: bool,
    error: &'a str,
}

fn write_json_line<T: Serialize>(out: &mut impl Write, value: &T) {
    if let Ok(line) = serde_json::to_string(value) {
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

fn main() {
    let stdout = io::stdout();
    let mut out = stdout.lock();

    let frame_dir = std::env::var_os("VIJEO_MCP_FRAME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let math_xml = std::env::var_os("VIJEO_MCP_MATH_XML")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| frame_dir.as_ref().map(|d| d.join("MathMethodDefine.xml")));
    let tables = ApiTables::build(math_xml.as_deref());

    let engine = match ScriptEngine::init(frame_dir.as_deref()) {
        Ok(e) => e,
        Err(err) => {
            write_json_line(&mut out, &ReadyMsg { ready: false, error: Some(&err) });
            std::process::exit(1);
        }
    };

    write_json_line(&mut out, &ReadyMsg { ready: true, error: None });

    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        let trimmed = line.trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() {
            continue;
        }
        let batches = match serde_json::from_str::<Request>(trimmed) {
            Ok(Request::Multi { batches }) => batches,
            Ok(Request::Single(single)) => vec![single],
            Err(e) => {
                write_json_line(&mut out, &ErrResponse { ok: false, error: &e.to_string() });
                continue;
            }
        };

        let mut batches_out = Vec::with_capacity(batches.len());
        let mut batch_err = None;
        for b in batches {
            let mut syms = BatchSymbols::new();
            for (name, ty) in &b.symbols {
                syms.add_tag(name, ty);
            }
            for (name, ty) in &b.objects {
                syms.add_object(name, ty);
            }
            match engine.compile_batch(&tables, syms, &b.scripts) {
                Ok(res) => batches_out.push(res),
                Err(e) => {
                    batch_err = Some(e);
                    break;
                }
            }
        }

        if let Some(err) = batch_err {
            write_json_line(&mut out, &ErrResponse { ok: false, error: &err });
        } else {
            write_json_line(&mut out, &OkResponse { ok: true, batches: batches_out });
        }
    }
}
