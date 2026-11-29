//! Compilación de scripts de acción de botones con el compilador de Vijeo, sin Vijeo abierto.
//!
//! La acción de script (`CNativeAction` 0x5A) guarda dos cadenas: la fuente y el Java compilado (`end:{…}`). Al pegar,
//! Vijeo vuelve a enlazar los nombres de la fuente pero no genera el Java, y Build All no compila la fuente: con el
//! Java vacío el botón no haría nada en el HMI (docs `objetos/switch.md` §3.2). El Java lo genera `ScriptEngine.dll`
//! (servidor COM de 32 bits, `PDSLValidate::Validate`), que pregunta por cada nombre a un `IObjectMethodValidate`.
//!
//! Para evitar el arranque en frío en cada llamada, el módulo mantiene un worker persistente de 32 bits atado al
//! proceso (`tie_child`) comunicándose por NDJSON en stdin/stdout. Prefiere el ejecutable nativo `vijeo-script-x86.exe`
//! junto al binario actual (sin PowerShell ni .NET) y cae al puente PowerShell 32 bits + `script_compile.ps1` cacheado
//! en `%LOCALAPPDATA%\vijeo-mcp` únicamente si `vijeo-script-x86.exe` no está disponible.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use vijeo_core::{VijeoError, VijeoResult};

const SCRIPT: &str = include_str!("../scripts/script_compile.ps1");
const TIMEOUT: Duration = Duration::from_secs(120);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);

/// Tipo de una variable para el compilador: `BOOL`, `INTEGER`, `REAL`, `STRING` o `BaseTag` (instancia de estructura).
pub type Symbol = (String, String);

/// Objeto del proyecto conocido por el compilador: `(nombre, tipo_script)` como `("Popup1", "LPopupWindow")`,
/// `("AlarmGrp1", "LAlarmGroup")`, `("Recipe1", "LRecipe")`, `("Panel1", "LPanel")`, `("PLC1", "LProtocol")`.
pub type ObjectSymbol = (String, String);

/// Lote de scripts a compilar contra un conjunto de variables y objetos (p. ej. un target).
#[derive(Debug, Clone)]
pub struct CompileBatch<'a> {
    pub symbols: &'a [Symbol],
    pub objects: &'a [ObjectSymbol],
    pub scripts: &'a [String],
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Message {
    pub code: u32,
    pub line: u32,
    pub column: u32,
    pub message: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Compiled {
    /// Java compilado; `None` si hubo errores.
    pub compiled: Option<String>,
    #[serde(default)]
    pub errors: Vec<Message>,
    #[serde(default)]
    pub warnings: Vec<Message>,
}

#[derive(Serialize)]
struct WireBatch<'a> {
    symbols: &'a [Symbol],
    objects: &'a [ObjectSymbol],
    scripts: &'a [String],
}

#[derive(Serialize)]
struct WireRequest<'a> {
    batches: Vec<WireBatch<'a>>,
}

#[derive(Deserialize)]
struct ReadyMsg {
    ready: bool,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct WireResponse {
    ok: bool,
    #[serde(default)]
    batches: Vec<Vec<Compiled>>,
    #[serde(default)]
    error: Option<String>,
}

/// La fuente como la guarda Vijeo: saltos de línea `\r\n`.
pub fn normalize(src: &str) -> String {
    src.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// Tipo del compilador para un tipo de variable del XML/TagDb (`None`: no se puede usar en un script desde el MCP).
pub fn symbol_type(data_type: &str) -> Option<&'static str> {
    Some(match data_type.to_ascii_uppercase().as_str() {
        "BOOL" => "BOOL",
        "INT" | "UINT" | "DINT" | "UDINT" | "INTEGER" => "INTEGER",
        "REAL" | "FLOAT" => "REAL",
        "STRING" => "STRING",
        _ => return None,
    })
}

/// Si la instalación en `frame_dir` tiene `ScriptEngine.dll`.
pub fn is_available(frame_dir: &Path) -> bool {
    frame_dir.join("ScriptEngine.dll").is_file()
}

/// Extrae los símbolos del compilador (`Symbol`) directamente de `TagDb` (sin exportar `.vxml`).
/// Incluye variables simples, variables de sistema (`_CurPanelID`…), instancias de estructura (`BaseTag`) y
/// sus miembros con el tipo resuelto desde `db.types` o desde los elementos hijos.
pub fn symbols_from_tagdb(db: &crate::tagdb::TagDb) -> Vec<Symbol> {
    let mut out = Vec::new();
    for v in &db.vars {
        let code = v.props.iter().find(|p| p.id == crate::tagdb::prop::TYPE).and_then(crate::tagdb::Prop::int);
        let struct_ty = code.and_then(|c| db.types.iter().find(|t| t.key == c));
        if let Some(ty) = struct_ty.filter(|t| !t.members.is_empty()) {
            out.push((v.name.clone(), "BaseTag".to_owned()));
            for (_, mname, mcode) in &ty.members {
                let mtype = db.data_type_name(Some(*mcode));
                if let Some(st) = symbol_type(&mtype) {
                    out.push((format!("{}.{mname}", v.name), st.to_owned()));
                }
            }
            continue;
        }
        let dtype = db.data_type_name(code);
        if let Some(st) = symbol_type(&dtype) {
            out.push((v.name.clone(), st.to_owned()));
            continue;
        }
        // Instancia de estructura de sistema (p. ej. `Authorization`, sin miembros declarados en `db.types`):
        // se miran los elementos reales almacenados en la variable.
        let elems = db.elements(v);
        if !elems.is_empty() {
            out.push((v.name.clone(), "BaseTag".to_owned()));
            for e in elems {
                let ename = e
                    .props
                    .iter()
                    .find(|p| p.id == crate::tagdb::prop::NAME)
                    .and_then(crate::tagdb::Prop::int)
                    .and_then(|id| db.names.name(id))
                    .map(str::to_owned)
                    .unwrap_or_else(|| e.index.to_string());
                let ecode = e.props.iter().find(|p| p.id == crate::tagdb::prop::TYPE).and_then(crate::tagdb::Prop::int);
                let etype = db.data_type_name(ecode);
                if let Some(st) = symbol_type(&etype) {
                    out.push((format!("{}.{ename}", v.name), st.to_owned()));
                }
            }
        }
    }
    out
}

/// Localiza el puente COM nativo de 32 bits (`vijeo-script-x86.exe`), primero junto al binario actual
/// y luego en `target/i686-pc-windows-msvc/{release,debug}` (para `cargo test` / `cargo run`).
pub fn native_bridge_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let sibling = dir.join("vijeo-script-x86.exe");
    if sibling.is_file() {
        return Some(sibling);
    }
    for anc in dir.ancestors().take(4) {
        if anc.file_name().is_some_and(|n| n.eq_ignore_ascii_case("target")) {
            for profile in ["release", "debug"] {
                let cand = anc.join("i686-pc-windows-msvc").join(profile).join("vijeo-script-x86.exe");
                if cand.is_file() {
                    return Some(cand);
                }
            }
            break;
        }
    }
    None
}

/// PowerShell de 32 bits: respaldo si `vijeo-script-x86.exe` no está presente.
fn powershell32() -> PathBuf {
    let windir = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("windir")).unwrap_or_else(|| "C:\\Windows".into());
    Path::new(&windir).join("SysWOW64").join("WindowsPowerShell").join("v1.0").join("powershell.exe")
}

/// Carpeta de caché estable (`%LOCALAPPDATA%\vijeo-mcp`, o temporal si no existe la variable).
fn cache_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("vijeo-mcp")
}

/// Hash determinista de 128 bits (dos FNV-1a de 64 bits con semillas distintas) para versionar caché de script y DLL.
fn content_hash(bytes: &[u8]) -> String {
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for &b in bytes {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 ^= (b as u64).wrapping_add(0x9e);
        h2 = h2.wrapping_mul(0x100000001b3);
    }
    format!("{h1:016x}{h2:016x}")
}

/// Escribe `script_compile.ps1` (con BOM UTF-8 para PS 5.1) en la carpeta de caché de forma atómica y devuelve su ruta
/// junto con la ruta de la DLL C# cacheada.
fn cached_artifacts() -> VijeoResult<(PathBuf, PathBuf)> {
    let dir = cache_dir();
    std::fs::create_dir_all(&dir).map_err(|e| VijeoError::Internal(format!("no se pudo crear {}: {e}", dir.display())))?;
    let body = SCRIPT.trim_start_matches('\u{feff}');
    let hash = content_hash(body.as_bytes());
    let ps1 = dir.join(format!("script_compile_{hash}.ps1"));
    let dll = dir.join(format!("script_bridge_{hash}.dll"));
    if !ps1.is_file() {
        let tmp = dir.join(format!("script_compile_{hash}.{}.{}.tmp", std::process::id(), unique()));
        let io = |e: std::io::Error| VijeoError::Internal(format!("escribir {}: {e}", tmp.display()));
        let mut f = std::fs::File::create(&tmp).map_err(io)?;
        f.write_all(b"\xEF\xBB\xBF").map_err(io)?;
        f.write_all(body.as_bytes()).map_err(io)?;
        drop(f);
        if std::fs::rename(&tmp, &ps1).is_err() {
            let _ = std::fs::remove_file(&tmp);
            if !ps1.is_file() {
                let mut f = std::fs::File::create(&ps1).map_err(io)?;
                f.write_all(b"\xEF\xBB\xBF").map_err(io)?;
                f.write_all(body.as_bytes()).map_err(io)?;
            }
        }
    }
    Ok((ps1, dll))
}

fn unique() -> u32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

struct ScriptWorker {
    frame_dir: PathBuf,
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<std::io::Result<String>>,
    stderr_lines: Arc<Mutex<Vec<String>>>,
}

impl ScriptWorker {
    fn spawn(frame_dir: &Path) -> VijeoResult<Self> {
        let math_xml = frame_dir.join("MathMethodDefine.xml");
        let mut child = if let Some(bridge) = native_bridge_exe() {
            let mut cmd = Command::new(&bridge);
            cmd.env("VIJEO_MCP_MATH_XML", &math_xml)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            cmd.spawn().map_err(|e| {
                VijeoError::Internal(format!(
                    "no se pudo lanzar el compilador nativo de 32 bits ({}): {e}",
                    bridge.display()
                ))
            })?
        } else {
            let (ps1, dll) = cached_artifacts()?;
            let mut cmd = Command::new(powershell32());
            cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
                .arg(&ps1)
                .env("VIJEO_MCP_MATH_XML", &math_xml)
                .env("VIJEO_MCP_BRIDGE_DLL", &dll)
                .env_remove("VIJEO_MCP_SCRIPT_IN")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            cmd.spawn()
                .map_err(|e| VijeoError::Internal(format!("no se pudo lanzar el PowerShell de 32 bits para compilar scripts: {e}")))?
        };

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

        let mut worker = ScriptWorker { frame_dir: frame_dir.to_path_buf(), child, stdin, rx, stderr_lines };
        // Esperar saludo de arranque `{"ready":true}`.
        match worker.rx.recv_timeout(STARTUP_TIMEOUT) {
            Ok(Ok(line)) => {
                let trimmed = line.trim().trim_start_matches('\u{feff}');
                match serde_json::from_str::<ReadyMsg>(trimmed) {
                    Ok(m) if m.ready => Ok(worker),
                    Ok(m) => {
                        let why = m.error.unwrap_or_else(|| worker.last_stderr());
                        worker.kill();
                        Err(VijeoError::Internal(format!("el compilador de scripts de Vijeo (ScriptEngine.dll) falló al iniciar: {why}")))
                    }
                    Err(e) => {
                        let why = worker.last_stderr();
                        worker.kill();
                        Err(VijeoError::Internal(format!("respuesta inicial inesperada del compilador de scripts: {e} ({why})")))
                    }
                }
            }
            Ok(Err(e)) => {
                worker.kill();
                Err(VijeoError::Internal(format!("error leyendo del compilador de scripts al iniciar: {e}")))
            }
            Err(RecvTimeoutError::Timeout) => {
                worker.kill();
                Err(VijeoError::Timeout { op: "iniciar compilador de scripts".into(), ms: STARTUP_TIMEOUT.as_millis() as u64 })
            }
            Err(RecvTimeoutError::Disconnected) => {
                let why = worker.last_stderr();
                worker.kill();
                Err(VijeoError::Internal(format!("el compilador de scripts de Vijeo (ScriptEngine.dll) terminó al iniciar: {why}")))
            }
        }
    }

    fn last_stderr(&self) -> String {
        self.stderr_lines
            .lock()
            .ok()
            .and_then(|g| g.last().cloned())
            .unwrap_or_else(|| "sin salida".to_owned())
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn request(&mut self, json_line: &[u8]) -> Result<WireResponse, WorkerError> {
        if let Err(e) = self.stdin.write_all(json_line).and_then(|()| self.stdin.write_all(b"\n")).and_then(|()| self.stdin.flush()) {
            return Err(WorkerError::Dead(format!("escribir petición: {e}")));
        }
        match self.rx.recv_timeout(TIMEOUT) {
            Ok(Ok(line)) => {
                let trimmed = line.trim().trim_start_matches('\u{feff}');
                serde_json::from_str::<WireResponse>(trimmed)
                    .map_err(|e| WorkerError::Protocol(format!("resultado del compilador no reconocido: {e}")))
            }
            Ok(Err(e)) => Err(WorkerError::Dead(format!("leer respuesta: {e}"))),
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

static WORKER: Mutex<Option<ScriptWorker>> = Mutex::new(None);

/// Cierra el worker persistente de compilación de scripts (si está activo).
pub fn shutdown_worker() {
    if let Ok(mut slot) = WORKER.lock() {
        if let Some(mut w) = slot.take() {
            drop(w.stdin);
            // Dar un breve margen para salida limpia por EOF antes de forzar kill.
            let _ = w.rx.recv_timeout(Duration::from_millis(500));
            if matches!(w.child.try_wait(), Ok(None)) {
                let _ = w.child.kill();
            }
            let _ = w.child.wait();
        }
    }
}

/// Compila varios lotes (p. ej. múltiples targets) en una sola ida y vuelta al worker persistente de 32 bits.
pub fn compile_batch(frame_dir: &Path, batches: &[CompileBatch<'_>]) -> VijeoResult<Vec<Vec<Compiled>>> {
    if batches.is_empty() {
        return Ok(Vec::new());
    }
    if batches.iter().all(|b| b.scripts.is_empty()) {
        return Ok(vec![Vec::new(); batches.len()]);
    }
    let req = WireRequest {
        batches: batches.iter().map(|b| WireBatch { symbols: b.symbols, objects: b.objects, scripts: b.scripts }).collect(),
    };
    let payload = serde_json::to_vec(&req).map_err(|e| VijeoError::Internal(e.to_string()))?;

    let mut slot = WORKER.lock().unwrap_or_else(|e| e.into_inner());
    for attempt in 0..2 {
        let reuse = slot.as_mut().is_some_and(|w| w.frame_dir == frame_dir && w.is_alive());
        let need_spawn = !reuse;
        if need_spawn {
            if let Some(mut old) = slot.take() {
                old.kill();
            }
            *slot = Some(ScriptWorker::spawn(frame_dir)?);
        }
        let worker = slot.as_mut().expect("worker recién creado");
        match worker.request(&payload) {
            Ok(resp) => {
                if !resp.ok {
                    let why = resp.error.unwrap_or_else(|| "error desconocido".to_owned());
                    return Err(VijeoError::Internal(format!("el compilador de scripts de Vijeo (ScriptEngine.dll) falló: {why}")));
                }
                if resp.batches.len() != batches.len() {
                    return Err(VijeoError::Internal(format!("el compilador devolvió {} lotes para {} pedidos", resp.batches.len(), batches.len())));
                }
                for (i, (got, want)) in resp.batches.iter().zip(batches).enumerate() {
                    if got.len() != want.scripts.len() {
                        return Err(VijeoError::Internal(format!(
                            "el compilador devolvió {} resultados para {} scripts en el lote {i}",
                            got.len(),
                            want.scripts.len()
                        )));
                    }
                }
                return Ok(resp.batches);
            }
            Err(WorkerError::Timeout) => {
                if let Some(mut w) = slot.take() {
                    w.kill();
                }
                return Err(VijeoError::Timeout { op: "compilar scripts".into(), ms: TIMEOUT.as_millis() as u64 });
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
                    // El worker había muerto entre llamadas: reintentar una vez con worker fresco.
                    continue;
                }
                return Err(VijeoError::Internal(format!("el compilador de scripts de Vijeo (ScriptEngine.dll) falló: {why}")));
            }
        }
    }
    unreachable!()
}

/// Compila `scripts` con las variables `symbols` y objetos tipados `objects` (`LPopupWindow`, `LAlarmGroup`, `LRecipe`…).
pub fn compile_with_objects(frame_dir: &Path, symbols: &[Symbol], objects: &[ObjectSymbol], scripts: &[String]) -> VijeoResult<Vec<Compiled>> {
    if scripts.is_empty() {
        return Ok(Vec::new());
    }
    let batch = [CompileBatch { symbols, objects, scripts }];
    let mut out = compile_batch(frame_dir, &batch)?;
    Ok(out.pop().unwrap_or_default())
}

/// Compila `scripts` con las variables `symbols`. `frame_dir` es la carpeta `Vijeo-Frame` de la instalación (de ahí
/// sale `MathMethodDefine.xml`). Los errores de compilación no son un error de la llamada: van en cada resultado.
pub fn compile(frame_dir: &Path, symbols: &[Symbol], scripts: &[String]) -> VijeoResult<Vec<Compiled>> {
    compile_with_objects(frame_dir, symbols, &[], scripts)
}

/// Texto de los errores de un script para el usuario: `línea L, columna C: mensaje (código)`.
pub fn describe(errors: &[Message]) -> String {
    errors.iter().map(|m| format!("línea {}, columna {}: {} ({})", m.line, m.column, m.message, m.code)).collect::<Vec<_>>().join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn normalizes_and_maps_types() {
        assert_eq!(normalize("a\nb\r\nc"), "a\r\nb\r\nc");
        assert_eq!(symbol_type("UDINT"), Some("INTEGER"));
        assert_eq!(symbol_type("Float"), Some("REAL"));
        assert_eq!(symbol_type("TEWdgtVal"), None);
    }

    #[test]
    fn hash_is_stable_and_distinct() {
        assert_eq!(content_hash(b"abc"), content_hash(b"abc"));
        assert_ne!(content_hash(b"abc"), content_hash(b"abd"));
        assert_eq!(content_hash(b"abc").len(), 32);
    }

    /// Con la instalación de Vijeo 6.3 (sin abrir Vijeo): el script de DateAndTime de los ejemplos sale idéntico al
    /// Java que guardó Vijeo en el portapapeles del corpus; un nombre que no existe es un error con su posición;
    /// y la segunda llamada reutiliza el worker caliente en milisegundos.
    #[test]
    fn compiles_like_vijeo() {
        let frame = Path::new(r"C:\Program Files (x86)\Schneider Electric\Vijeo-Designer 6.3\Vijeo-Frame");
        if !is_available(frame) {
            eprintln!("sin Vijeo 6.3: se omite");
            return;
        }
        let vars: Vec<Symbol> = ["Hour", "Min", "Sec", "Year", "Month", "Day"]
            .iter()
            .map(|x| (format!("MyController.DateAndTime.iGetRTC{x}"), "INTEGER".to_owned()))
            .chain([("sName".to_owned(), "STRING".to_owned()), ("Pump.rSpeed".to_owned(), "REAL".to_owned())])
            .collect();
        let src = "//-------------------------------------\r\n//Script Created: Oct 16, 2013\r\n//\r\n// Description:\r\n//\r\n//-------------------------------------\r\nSys.setTime(MyController.DateAndTime.iGetRTCHour.getIntValue(),\r\n\t\tMyController.DateAndTime.iGetRTCMin.getIntValue(),\r\n\t\tMyController.DateAndTime.iGetRTCSec.getIntValue());\r\nSys.setDate(MyController.DateAndTime.iGetRTCYear.getIntValue(),\r\n\t\tMyController.DateAndTime.iGetRTCMonth.getIntValue(),\r\n\t\tMyController.DateAndTime.iGetRTCDay.getIntValue());\r\n";
        let want = "end:{//-------------------------------------\r\n//Script Created: Oct 16, 2013\r\n//\r\n// Description:\r\n//\r\n//-------------------------------------\r\nCgpSystem.setTime(TagDB.MyController.DateAndTime.iGetRTCHour.getIntValue(0),\r\nTagDB.MyController.DateAndTime.iGetRTCMin.getIntValue(0),\r\nTagDB.MyController.DateAndTime.iGetRTCSec.getIntValue(0));\r\nCgpSystem.setDate(TagDB.MyController.DateAndTime.iGetRTCYear.getIntValue(0),\r\nTagDB.MyController.DateAndTime.iGetRTCMonth.getIntValue(0),\r\nTagDB.MyController.DateAndTime.iGetRTCDay.getIntValue(0));\r\n\r\n}";
        let scripts = [
            src.to_owned(),
            "int n = 0;\nfor (int i = 0; i < 3; i++) { n = n + i; }\nsName.write(\"n\" + n);\nPump.rSpeed.write((float)Math.sqrt(2.0));".to_owned(),
            "NoExiste.write(1);".to_owned(),
        ];
        let t_cold = Instant::now();
        let r = compile(frame, &vars, &scripts).unwrap();
        let cold_ms = t_cold.elapsed().as_millis();
        assert_eq!(r[0].compiled.as_deref(), Some(want), "{:?}", r[0].errors);
        let c = r[1].compiled.as_deref().unwrap_or_else(|| panic!("{:?}", r[1].errors));
        assert!(c.starts_with("end:{int n =0;") && c.contains("CgpScriptWatchdog.checkExecution();") && c.contains("TagDB.sName.write("), "{c}");
        assert!(r[2].compiled.is_none());
        assert_eq!((r[2].errors[0].code, r[2].errors[0].line, r[2].errors[0].column), (8020, 1, 9), "{:?}", r[2].errors);

        // Segunda llamada: el worker ya está caliente y compile_batch soporta múltiples lotes.
        let t0 = Instant::now();
        let b1_scripts = vec!["sName.write(\"ok\");".to_owned()];
        let b2_scripts = vec!["Pump.rSpeed.write((float)Math.PI);".to_owned()];
        let batched = compile_batch(
            frame,
            &[
                CompileBatch { symbols: &vars, objects: &[], scripts: &b1_scripts },
                CompileBatch { symbols: &vars, objects: &[], scripts: &b2_scripts },
            ],
        )
        .unwrap();
        let warm_ms = t0.elapsed().as_millis();
        assert_eq!(batched.len(), 2);
        assert!(batched[0][0].compiled.is_some(), "{:?}", batched[0][0].errors);
        assert!(batched[1][0].compiled.is_some(), "{:?}", batched[1][0].errors);
        eprintln!(
            "script backend={:?}, cold={cold_ms} ms, warm compile_batch (2 targets)={warm_ms} ms",
            native_bridge_exe()
        );
    }

    /// String/StringBuffer, API de Vijeo (Sys, Sound, Popup, Alarm, Recipe, TextFile, Integer, System)
    /// y cómo los junta `lint::merge_compiler` con la revisión propia.
    #[test]
    fn strings_and_lint_merge() {
        let frame = Path::new(r"C:\Program Files (x86)\Schneider Electric\Vijeo-Designer 6.3\Vijeo-Frame");
        if !is_available(frame) {
            eprintln!("sin Vijeo 6.3: se omite");
            return;
        }
        let syms: Vec<Symbol> = vec![("Var".into(), "INTEGER".into()), ("F.Speed".into(), "REAL".into()), ("S".into(), "STRING".into()), ("B".into(), "BOOL".into())];
        let mut ctx = crate::lint::Context::default();
        for (n, t) in [("Var", "INT"), ("F.Speed", "REAL"), ("S", "STRING"), ("B", "BOOL")] {
            ctx.add_variable(n, t);
        }
        ctx.add_typed_object("Popup1", "LPopupWindow");
        ctx.add_typed_object("AlarmGrp1", "LAlarmGroup");
        ctx.add_typed_object("Recipe1", "LRecipe");
        // Objeto sin tipo conocido por el compilador (debe quedar como "sin comprobar" = None).
        ctx.add_object("UnknownWidget1");
        let objs = ctx.compiler_objects();

        // (script, compila: Some(true) / Some(false) / None = no se comprueba, línea del primer error del compilador)
        let cases: [(&str, Option<bool>, Option<u32>); 24] = [
            ("String s = \"abc\";\nint n = s.length();\nVar.write(n);", Some(true), None),
            ("String t = S.getStringValue();\nif (t.equals(\"a\")) { Var.write(1); }", Some(true), None),
            ("StringBuffer sb = new StringBuffer();\nsb.append(\"x\");\nsb.append(3);\nS.write(sb.toString());", Some(true), None),
            ("String s = \"abc\";\nif (s.charAt(0) == 'a') { Var.write(s.indexOf(\"b\")); }", Some(true), None),
            ("String s = \"abc\";\nS.write(s.substring(1, 2).toUpperCase());", Some(true), None),
            ("String s = \"abc\" + Var.getIntValue();\nS.write(s);", Some(true), None),
            ("S.write(String.valueOf(3));", Some(true), None),
            ("String s = new String(\"x\");\nS.write(s.trim());", Some(true), None),
            ("StringBuffer sb = new StringBuffer(\"a\");\nsb.insert(0, \"b\");\nsb.setLength(1);\nS.write(sb.reverse().toString());", Some(true), None),
            ("int[] a = new int[3];\na[0] = 1;\nVar.write(a[0]);", Some(true), None),
            ("String s = \"a\";\nint n = s.substring(1);", Some(false), Some(2)),
            ("Var.write(1)\nVar.write(2);", Some(false), Some(2)),
            ("try { Var.write(1); } catch (Exception e) { }", Some(false), Some(1)),
            // La revisión propia ya da el error (mejor explicado) en esa línea: el del compilador no se repite.
            ("Var.write(Var + 1);", Some(false), None),
            // Nuevas APIs de Vijeo y Java descritas al compilador: ahora compilan en vez de quedar "sin comprobar".
            ("Popup1.show();\nPopup1.move(10, 20);\nPopup1.close();", Some(true), None),
            ("Sound.play(\"beep.wav\");\nSound.stop();", Some(true), None),
            ("AlarmGrp1.ackAll(0);\nVar.write(AlarmGrp1.getCurrent());", Some(true), None),
            ("Recipe1.sendRecipe(1);", Some(true), None),
            ("int x = Sys.getInfoInt(Sys.INFO_CPU_LOAD);\nS.write(Sys.getInfoString(Sys.IP_ADDRESS_1));\nVar.write(x);", Some(true), None),
            ("int n = Integer.parseInt(\"12\");\nVar.write(n);", Some(true), None),
            ("int rc = TextFile.open(\"a.txt\");\nif (rc == TextFile.FILE_OPEN_SUCCESS) { S.write(TextFile.readLn()); TextFile.close(); }", Some(true), None),
            ("long t = System.currentTimeMillis();", Some(true), None),
            // Objeto sin tipo conocido por el compilador: sigue quedando "sin comprobar".
            ("UnknownWidget1.customMethod();", None, None),
            ("Foo.write(1);", Some(false), None),
        ];
        let srcs: Vec<String> = cases.iter().map(|c| normalize(c.0)).collect();
        let r = compile_with_objects(frame, &syms, &objs, &srcs).unwrap();
        for ((src, compiles, first_line), c) in cases.iter().zip(&r) {
            let own = crate::lint::lint(src, &ctx);
            let check = crate::lint::merge_compiler(&own, c, &ctx);
            assert_eq!(check.compiles, *compiles, "{src}: {:?} / {:?}", c.errors, check.note);
            assert_eq!(check.note.is_some(), compiles.is_none(), "{src}");
            if let Some(l) = first_line {
                let mine: Vec<_> = check.issues.iter().filter(|i| i.message.contains("compilador de Vijeo")).collect();
                assert!(mine.first().is_some_and(|i| i.line == *l), "{src}: {mine:?} (propios {own:?})");
                // Un error por línea: sin las cascadas.
                let lines: std::collections::BTreeSet<u32> = mine.iter().map(|i| i.line).collect();
                assert_eq!(lines.len(), mine.iter().filter(|i| i.severity == vijeo_core::MessageSeverity::Error).count(), "{src}: {mine:?}");
            }
        }
        // «Foo» no existe: la revisión propia ya lo dice en la línea 1, así que el compilador no lo repite.
        assert!(crate::lint::merge_compiler(&crate::lint::lint(cases[23].0, &ctx), &r[23], &ctx).issues.is_empty());
    }

    /// Verifica `symbols_from_tagdb` contra un `.vdz` del corpus si existe.
    #[test]
    fn symbols_from_tagdb_reads_corpus_vdz() {
        let vdz = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
        if !vdz.is_file() {
            eprintln!("sin corpus McpCarpetas.vdz: se omite");
            return;
        }
        let mut cfb = crate::swx::open_vdz(&vdz).unwrap();
        let tdb = crate::swx::stream(&mut cfb, "/Services/TagDatabase").unwrap();
        let ns = crate::swx::stream(&mut cfb, "/Services/NameServer").unwrap();
        let db = crate::tagdb::TagDb::parse(tdb, ns).unwrap();
        let syms = symbols_from_tagdb(&db);
        assert!(!syms.is_empty(), "McpCarpetas debería tener símbolos");
        assert!(syms.iter().all(|(n, t)| !n.is_empty() && matches!(t.as_str(), "BOOL" | "INTEGER" | "REAL" | "STRING" | "BaseTag")), "{syms:?}");
        let ctx = crate::lint::Context::from_tagdb(&db);
        let first_int = syms.iter().find(|(_, t)| t == "INTEGER").map(|(n, _)| n.as_str());
        if let Some(vname) = first_int {
            let outcome = crate::lint::lint_script_offline(&format!("{vname}.write(1);"), &ctx, &syms, None);
            assert!(outcome.issues.is_empty(), "{vname}: {:?}", outcome.issues);
        }
    }

    /// Compila los scripts de los .vxml de `VIJEO_MCP_XML_DIR` (por defecto, el corpus de docs) e imprime los que fallan.
    #[test]
    #[ignore]
    fn explore_corpus() {
        let frame = Path::new(r"C:\Program Files (x86)\Schneider Electric\Vijeo-Designer 6.3\Vijeo-Frame");
        let dir = std::env::var_os("VIJEO_MCP_XML_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/xml"));
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("vxml") {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap();
            let doc = crate::vxml::parse(&text).unwrap();
            for t in crate::vxml::select_targets(&doc, None).unwrap() {
                let syms = crate::vxml::script_symbols(t);
                let scripts = crate::vxml::scripts(t);
                let srcs: Vec<String> = scripts.iter().map(|s| normalize(&s.2)).collect();
                let r = compile(frame, &syms, &srcs).unwrap();
                let ok = r.iter().filter(|c| c.compiled.is_some()).count();
                println!("== {} / {}: {} scripts, {} ok", p.file_name().unwrap().to_string_lossy(), crate::vxml::target_name(t), srcs.len(), ok);
                for (s, c) in scripts.iter().zip(&r) {
                    if c.compiled.is_none() {
                        println!("  {} [{:?}]: {}", s.0, s.1, describe(&c.errors));
                        let l = c.errors.first().map(|m| m.line as usize).unwrap_or(1);
                        println!("     > {}", s.2.lines().nth(l.saturating_sub(1)).unwrap_or("").trim());
                    }
                    if !c.warnings.is_empty() {
                        println!("  W {}: {}", s.0, describe(&c.warnings));
                    }
                }
            }
        }
    }
}
