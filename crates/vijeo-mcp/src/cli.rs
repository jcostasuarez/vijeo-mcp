//! Standalone CLI commands independent of the MCP server: `--doctor` and `--bench <path.vdz>`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use serde::Serialize;
use vijeo_core::{
    Backend, BackendRegistry, ModelFilter, PanelRenderOptions, ToolchestFilter, ValidateOptions, Version,
};
use vijeo_vdz::{probe, script};

use crate::config::Config;

const VERSION: &str = env!("CARGO_PKG_VERSION");

// ---------------------------------------------------------------------------------------------------------------
// --doctor
// ---------------------------------------------------------------------------------------------------------------

#[derive(Serialize)]
struct DoctorReport {
    version: String,
    healthy: bool,
    installation: InstallationCheck,
    script_compiler: ScriptCompilerCheck,
    target_info: TargetInfoCheck,
    toolchest: ToolchestCheck,
    auxiliary: AuxiliaryCheck,
    workspace: WorkspaceCheck,
}

#[derive(Serialize)]
struct InstallationCheck {
    status: &'static str,
    version: Option<String>,
    frame_dir: Option<PathBuf>,
    backend: Option<String>,
    support: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
struct ScriptCompilerCheck {
    status: &'static str,
    script_engine_dll: bool,
    mode: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    bridge_path: Option<PathBuf>,
    self_test_ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    cold_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    warm_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
struct TargetInfoCheck {
    status: &'static str,
    models_total: usize,
    models_creatable: usize,
    families: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_dir: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_file: Option<PathBuf>,
    cache_status: &'static str,
    probe_cache_present: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    load_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
struct ToolchestCheck {
    status: &'static str,
    libraries: usize,
    parts: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_file: Option<PathBuf>,
    cache_status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    load_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
struct AuxiliaryCheck {
    public_xsd: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    public_xsd_path: Option<PathBuf>,
    data_converter: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data_converter_path: Option<PathBuf>,
    supports_xml_import_export: Option<bool>,
}

#[derive(Serialize)]
struct WorkspaceCheck {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<PathBuf>,
    active_mcp_tmp: Vec<String>,
    orphan_mcp_tmp: Vec<String>,
    orphan_m5d_temp: Vec<String>,
}

fn workspace_dir(v: Version) -> PathBuf {
    let public = std::env::var_os("PUBLIC").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"));
    public.join("Documents").join(format!("Vijeo-Designer {}", v.short())).join("Vijeo-Manager")
}

fn scan_workspace(ws: &Path) -> WorkspaceCheck {
    let mut active_mcp_tmp = Vec::new();
    let mut orphan_mcp_tmp = Vec::new();
    let mut orphan_m5d_temp = Vec::new();
    if let Ok(rd) = std::fs::read_dir(ws) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(rest) = name.strip_prefix("MCP_TMP_") {
                let alive = rest
                    .split('_')
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .is_some_and(vijeo_ui::process::is_alive);
                if alive {
                    active_mcp_tmp.push(name);
                } else {
                    orphan_mcp_tmp.push(name);
                }
            } else if let Some(hex) = name.strip_prefix("M5DTemPHolder") {
                let alive = u32::from_str_radix(hex, 16).ok().is_some_and(vijeo_ui::process::is_alive);
                if !alive {
                    orphan_m5d_temp.push(name);
                }
            }
        }
    }
    active_mcp_tmp.sort();
    orphan_mcp_tmp.sort();
    orphan_m5d_temp.sort();
    let status = if orphan_mcp_tmp.is_empty() && orphan_m5d_temp.is_empty() { "ok" } else { "warn" };
    WorkspaceCheck { status, path: Some(ws.to_path_buf()), active_mcp_tmp, orphan_mcp_tmp, orphan_m5d_temp }
}

fn round2(ms: f64) -> f64 {
    (ms * 100.0).round() / 100.0
}

pub fn run_doctor(cfg: &Config, registry: &BackendRegistry) -> ExitCode {
    let installations = vijeo_ui::discover_installations();
    let sel = registry.select(&installations, cfg.vijeo_version.as_deref());

    let Some(sel) = sel else {
        let err = if installations.is_empty() {
            "no Vijeo-Designer installation found".to_owned()
        } else {
            let found: Vec<String> = installations.iter().map(|i| i.product_version.to_string()).collect();
            format!("no backend supports the installed versions ({})", found.join(", "))
        };
        let report = DoctorReport {
            version: VERSION.to_owned(),
            healthy: false,
            installation: InstallationCheck { status: "fail", version: None, frame_dir: None, backend: None, support: None, error: Some(err) },
            script_compiler: ScriptCompilerCheck {
                status: "fail",
                script_engine_dll: false,
                mode: "unavailable",
                bridge_path: script::native_bridge_exe(),
                self_test_ok: false,
                cold_ms: None,
                warm_ms: None,
                error: Some("no Vijeo-Designer installation".into()),
            },
            target_info: TargetInfoCheck {
                status: "fail",
                models_total: 0,
                models_creatable: 0,
                families: 0,
                cache_dir: cfg.backend.cache_dir.clone().or_else(probe::default_dir),
                cache_file: None,
                cache_status: "none",
                probe_cache_present: false,
                load_ms: None,
                error: Some("no installation".into()),
            },
            toolchest: ToolchestCheck {
                status: "fail",
                libraries: 0,
                parts: 0,
                cache_file: None,
                cache_status: "none",
                load_ms: None,
                error: Some("no installation".into()),
            },
            auxiliary: AuxiliaryCheck {
                public_xsd: false,
                public_xsd_path: None,
                data_converter: false,
                data_converter_path: None,
                supports_xml_import_export: None,
            },
            workspace: WorkspaceCheck {
                status: "ok",
                path: None,
                active_mcp_tmp: Vec::new(),
                orphan_mcp_tmp: Vec::new(),
                orphan_m5d_temp: Vec::new(),
            },
        };
        print_doctor(&report, cfg.json);
        return ExitCode::FAILURE;
    };

    let inst = sel.installation;
    let backend_res = sel.factory.create(&inst, sel.support, &cfg.backend);
    let (backend, inst_check) = match backend_res {
        Ok(b) => (
            Some(b),
            InstallationCheck {
                status: "ok",
                version: Some(inst.product_version.to_string()),
                frame_dir: Some(inst.frame_dir.clone()),
                backend: Some(sel.factory.id().to_owned()),
                support: Some(format!("{:?}", sel.support).to_lowercase()),
                error: None,
            },
        ),
        Err(e) => (
            None,
            InstallationCheck {
                status: "fail",
                version: Some(inst.product_version.to_string()),
                frame_dir: Some(inst.frame_dir.clone()),
                backend: Some(sel.factory.id().to_owned()),
                support: Some(format!("{:?}", sel.support).to_lowercase()),
                error: Some(e.to_string()),
            },
        ),
    };

    // 2. Script compiler (vijeo-script-x86.exe + live compile self-test against ScriptEngine.dll)
    let has_dll = script::is_available(&inst.frame_dir);
    let bridge = script::native_bridge_exe();
    let script_check = if !has_dll {
        ScriptCompilerCheck {
            status: "fail",
            script_engine_dll: false,
            mode: "unavailable",
            bridge_path: bridge,
            self_test_ok: false,
            cold_ms: None,
            warm_ms: None,
            error: Some(format!("ScriptEngine.dll not found in {}", inst.frame_dir.display())),
        }
    } else {
        let mode = if bridge.is_some() { "native_x86" } else { "powershell_fallback" };
        let syms = vec![("x".to_owned(), "INTEGER".to_owned())];
        let scripts = vec!["x.write(1);".to_owned()];
        let batch = [script::CompileBatch { symbols: &syms, objects: &[], scripts: &scripts }];
        let t0 = Instant::now();
        let cold = script::compile_batch(&inst.frame_dir, &batch);
        let cold_ms = round2(t0.elapsed().as_secs_f64() * 1000.0);
        match cold {
            Ok(res) if res.first().and_then(|v| v.first()).is_some_and(|c| c.compiled.is_some() && c.errors.is_empty()) => {
                let t1 = Instant::now();
                let warm = script::compile_batch(&inst.frame_dir, &batch);
                let warm_ms = round2(t1.elapsed().as_secs_f64() * 1000.0);
                let warm_ok = warm
                    .as_ref()
                    .ok()
                    .and_then(|r| r.first())
                    .and_then(|v| v.first())
                    .is_some_and(|c| c.compiled.is_some() && c.errors.is_empty());
                let status = if !warm_ok {
                    "fail"
                } else if bridge.is_some() {
                    "ok"
                } else {
                    "warn"
                };
                ScriptCompilerCheck {
                    status,
                    script_engine_dll: true,
                    mode,
                    bridge_path: bridge,
                    self_test_ok: warm_ok,
                    cold_ms: Some(cold_ms),
                    warm_ms: Some(warm_ms),
                    error: if warm_ok { None } else { Some("warm compilation failed".into()) },
                }
            }
            Ok(res) => {
                let msg = res
                    .first()
                    .and_then(|v| v.first())
                    .and_then(|c| c.errors.first())
                    .map(|e| format!("error {}: {}", e.code, e.message))
                    .unwrap_or_else(|| "compiler produced no output".into());
                ScriptCompilerCheck {
                    status: "fail",
                    script_engine_dll: true,
                    mode,
                    bridge_path: bridge,
                    self_test_ok: false,
                    cold_ms: Some(cold_ms),
                    warm_ms: None,
                    error: Some(msg),
                }
            }
            Err(e) => ScriptCompilerCheck {
                status: "fail",
                script_engine_dll: true,
                mode,
                bridge_path: bridge,
                self_test_ok: false,
                cold_ms: Some(cold_ms),
                warm_ms: None,
                error: Some(e.to_string()),
            },
        }
    };

    // 3. TargetInfo catalog + cache
    let cache_dir = cfg.backend.cache_dir.clone().or_else(probe::default_dir);
    let cat_cache = cache_dir.as_deref().map(|d| probe::catalog_cache_file(d, &inst));
    let probe_cache_present = cache_dir.as_deref().map(|d| probe::cache_file(d, &inst).is_file()).unwrap_or(false);
    let cat_existed_before = cat_cache.as_deref().is_some_and(Path::is_file);
    let target_info_check = if let Some(b) = &backend {
        if let Some(cat) = b.catalog() {
            let t0 = Instant::now();
            let all = cat.models(&ModelFilter::default());
            let creatable = all.iter().filter(|m| m.creatable).count();
            let fams = cat.families().len();
            let load_ms = round2(t0.elapsed().as_secs_f64() * 1000.0);
            let exists_after = cat_cache.as_deref().is_some_and(Path::is_file);
            let cache_status = match (cat_existed_before, exists_after) {
                (true, true) => "hit",
                (false, true) => "built",
                _ => "none",
            };
            let status = if all.is_empty() { "fail" } else { "ok" };
            TargetInfoCheck {
                status,
                models_total: all.len(),
                models_creatable: creatable,
                families: fams,
                cache_dir: cache_dir.clone(),
                cache_file: cat_cache,
                cache_status,
                probe_cache_present,
                load_ms: Some(load_ms),
                error: if all.is_empty() { Some("catalog returned no models".into()) } else { None },
            }
        } else {
            TargetInfoCheck {
                status: "fail",
                models_total: 0,
                models_creatable: 0,
                families: 0,
                cache_dir: cache_dir.clone(),
                cache_file: cat_cache,
                cache_status: "none",
                probe_cache_present,
                load_ms: None,
                error: Some("TargetInfo unavailable in backend".into()),
            }
        }
    } else {
        TargetInfoCheck {
            status: "fail",
            models_total: 0,
            models_creatable: 0,
            families: 0,
            cache_dir: cache_dir.clone(),
            cache_file: cat_cache,
            cache_status: "none",
            probe_cache_present,
            load_ms: None,
            error: Some("backend not initialized".into()),
        }
    };

    // 4. Toolchest + cache
    let tc_cache = cache_dir.as_deref().map(|d| probe::toolchest_cache_file(d, &inst));
    let tc_existed_before = tc_cache.as_deref().is_some_and(Path::is_file);
    let toolchest_check = if !inst.frame_dir.join("Toolchest").is_dir() {
        ToolchestCheck {
            status: "warn",
            libraries: 0,
            parts: 0,
            cache_file: tc_cache,
            cache_status: "none",
            load_ms: None,
            error: Some("Toolchest directory not found".into()),
        }
    } else if let Some(b) = &backend {
        if let Some(panels) = b.panels() {
            let t0 = Instant::now();
            match panels.toolchest(&ToolchestFilter::default()) {
                Ok(res) => {
                    let load_ms = round2(t0.elapsed().as_secs_f64() * 1000.0);
                    let libraries = res.libraries.len();
                    let parts: usize = res.libraries.iter().map(|l| l.parts).sum();
                    let exists_after = tc_cache.as_deref().is_some_and(Path::is_file);
                    let cache_status = match (tc_existed_before, exists_after) {
                        (true, true) => "hit",
                        (false, true) => "built",
                        _ => "none",
                    };
                    ToolchestCheck {
                        status: "ok",
                        libraries,
                        parts,
                        cache_file: tc_cache,
                        cache_status,
                        load_ms: Some(load_ms),
                        error: None,
                    }
                }
                Err(e) => ToolchestCheck {
                    status: "warn",
                    libraries: 0,
                    parts: 0,
                    cache_file: tc_cache,
                    cache_status: "none",
                    load_ms: None,
                    error: Some(e.to_string()),
                },
            }
        } else {
            ToolchestCheck {
                status: "warn",
                libraries: 0,
                parts: 0,
                cache_file: tc_cache,
                cache_status: "none",
                load_ms: None,
                error: Some("Toolchest unavailable in backend".into()),
            }
        }
    } else {
        ToolchestCheck {
            status: "warn",
            libraries: 0,
            parts: 0,
            cache_file: tc_cache,
            cache_status: "none",
            load_ms: None,
            error: Some("backend not initialized".into()),
        }
    };

    // 5. Auxiliary: public.xsd, DataConverter.exe, SupportsXMLImportExport
    let xsd_path = inst.frame_dir.join(r"XML\public.xsd");
    let dc_path = inst.frame_dir.join("DataConverter.exe");
    let aux_check = AuxiliaryCheck {
        public_xsd: xsd_path.is_file(),
        public_xsd_path: xsd_path.is_file().then_some(xsd_path),
        data_converter: dc_path.is_file(),
        data_converter_path: dc_path.is_file().then_some(dc_path),
        supports_xml_import_export: vijeo_ui::xml_import_export_enabled(&inst),
    };

    // 6. Workspace MCP_TMP_* dirs
    let ws_check = scan_workspace(&workspace_dir(inst.product_version));

    // Clean shutdown of workers/backend
    if let Some(b) = backend {
        let _ = b.shutdown();
    }
    script::shutdown_worker();

    let healthy = inst_check.status == "ok" && script_check.status != "fail" && target_info_check.status == "ok";
    let report = DoctorReport {
        version: VERSION.to_owned(),
        healthy,
        installation: inst_check,
        script_compiler: script_check,
        target_info: target_info_check,
        toolchest: toolchest_check,
        auxiliary: aux_check,
        workspace: ws_check,
    };

    print_doctor(&report, cfg.json);
    if healthy { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn badge(status: &str) -> &'static str {
    match status {
        "ok" => "[OK]  ",
        "warn" => "[WARN]",
        _ => "[FAIL]",
    }
}

fn print_doctor(r: &DoctorReport, as_json: bool) {
    if as_json {
        println!("{}", serde_json::to_string_pretty(r).unwrap_or_default());
        return;
    }
    println!("vijeo-mcp v{} -- environment diagnostics", r.version);
    println!("{}", "-".repeat(78));

    // Installation
    match (&r.installation.version, &r.installation.frame_dir) {
        (Some(v), Some(dir)) => println!(
            "{} {:<18} Vijeo-Designer {} ({}, {}) — {}",
            badge(r.installation.status),
            "Installation",
            v,
            r.installation.backend.as_deref().unwrap_or("?"),
            r.installation.support.as_deref().unwrap_or("?"),
            dir.display()
        ),
        _ => println!(
            "{} {:<18} {}",
            badge(r.installation.status),
            "Installation",
            r.installation.error.as_deref().unwrap_or("not found")
        ),
    }

    // Script compiler
    let script_detail = if r.script_compiler.self_test_ok {
        let via = match (&r.script_compiler.bridge_path, r.script_compiler.mode) {
            (Some(p), "native_x86") => format!("vijeo-script-x86.exe ({})", p.display()),
            _ => "PowerShell 32-bit fallback (vijeo-script-x86.exe not found)".to_owned(),
        };
        format!(
            "{via} | self-test cold {:.1} ms, warm {:.2} ms",
            r.script_compiler.cold_ms.unwrap_or(0.0),
            r.script_compiler.warm_ms.unwrap_or(0.0)
        )
    } else {
        r.script_compiler.error.clone().unwrap_or_else(|| "unavailable".into())
    };
    println!("{} {:<18} {}", badge(r.script_compiler.status), "ScriptEngine", script_detail);

    // TargetInfo
    let ti_detail = if r.target_info.models_total > 0 {
        let probe_s = if r.target_info.probe_cache_present { ", probe-cache: yes" } else { "" };
        format!(
            "{} models ({} creatable, {} families) | cache: {} ({:.1} ms{})",
            r.target_info.models_total,
            r.target_info.models_creatable,
            r.target_info.families,
            r.target_info.cache_status,
            r.target_info.load_ms.unwrap_or(0.0),
            probe_s
        )
    } else {
        r.target_info.error.clone().unwrap_or_else(|| "unavailable".into())
    };
    println!("{} {:<18} {}", badge(r.target_info.status), "TargetInfo", ti_detail);
    if let Some(dir) = &r.target_info.cache_dir {
        println!("       {:<18} cache dir: {}", "", dir.display());
    }

    // Toolchest
    let tc_detail = if r.toolchest.error.is_none() {
        format!(
            "{} libraries, {} parts | cache: {} ({:.1} ms)",
            r.toolchest.libraries,
            r.toolchest.parts,
            r.toolchest.cache_status,
            r.toolchest.load_ms.unwrap_or(0.0)
        )
    } else {
        r.toolchest.error.clone().unwrap_or_else(|| "unavailable".into())
    };
    println!("{} {:<18} {}", badge(r.toolchest.status), "Toolchest", tc_detail);

    // Auxiliary
    let xsd_s = if r.auxiliary.public_xsd { "OK" } else { "missing" };
    let dc_s = if r.auxiliary.data_converter { "OK" } else { "missing" };
    let xml_reg_s = match r.auxiliary.supports_xml_import_export {
        Some(true) => "1 (enabled)",
        Some(false) => "0 (disabled)",
        None => "not configured",
    };
    let aux_status = if r.auxiliary.public_xsd && r.auxiliary.data_converter { "ok" } else { "warn" };
    println!(
        "{} {:<18} public.xsd: {xsd_s} | DataConverter.exe: {dc_s} | SupportsXMLImportExport: {xml_reg_s}",
        badge(aux_status),
        "Auxiliary"
    );

    // Workspace
    let ws_detail = format!(
        "active: {}, orphan MCP_TMP_*: {}, orphan M5DTemPHolder*: {}",
        r.workspace.active_mcp_tmp.len(),
        r.workspace.orphan_mcp_tmp.len(),
        r.workspace.orphan_m5d_temp.len()
    );
    println!("{} {:<18} {}", badge(r.workspace.status), "Vijeo-Manager", ws_detail);
    if !r.workspace.orphan_mcp_tmp.is_empty() {
        println!("       {:<18} orphans: {}", "", r.workspace.orphan_mcp_tmp.join(", "));
    }

    println!("{}", "-".repeat(78));
    if r.healthy {
        println!("Overall status: HEALTHY");
    } else {
        println!("Overall status: CRITICAL ERRORS DETECTED");
    }
}

// ---------------------------------------------------------------------------------------------------------------
// --bench <path.vdz>
// ---------------------------------------------------------------------------------------------------------------

#[derive(Serialize)]
struct BenchEntry {
    tool: &'static str,
    cold_ms: f64,
    warm_ms: f64,
    speedup: f64,
    summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
struct BenchReport {
    version: String,
    input: PathBuf,
    size_bytes: u64,
    script_bridge: &'static str,
    benchmarks: Vec<BenchEntry>,
    total_cold_ms: f64,
    total_warm_ms: f64,
}

struct TempVdzGuard(Option<PathBuf>);
impl Drop for TempVdzGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn resolve_abs(path: &Path) -> Result<PathBuf, String> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_err(|e| format!("current_dir: {e}"))?.join(path)
    };
    if !abs.is_file() {
        return Err(format!("file does not exist: {}", abs.display()));
    }
    Ok(abs)
}

fn wrap_swxcf_as_temp_vdz(swx: &Path) -> Result<(PathBuf, TempVdzGuard), String> {
    let bytes = std::fs::read(swx).map_err(|e| format!("read {}: {e}", swx.display()))?;
    let stem = swx.file_stem().and_then(|s| s.to_str()).unwrap_or("BenchProject");
    let tmp = std::env::temp_dir().join(format!("vijeo-mcp-bench-{}.vdz", std::process::id()));
    let file = std::fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
    let mut zw = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zw.start_file(format!("{stem}.SwxCF"), opts).map_err(|e| format!("zip start_file: {e}"))?;
    zw.write_all(&bytes).map_err(|e| format!("zip write: {e}"))?;
    zw.finish().map_err(|e| format!("zip finish: {e}"))?;
    Ok((tmp.clone(), TempVdzGuard(Some(tmp))))
}

fn measure_pair<T, E: std::fmt::Display>(
    backend: &dyn Backend,
    tool: &'static str,
    reset_extra: impl Fn(),
    mut op: impl FnMut() -> Result<T, E>,
    summarize: impl Fn(&T) -> String,
) -> (BenchEntry, Option<T>) {
    backend.clear_caches();
    reset_extra();
    let t0 = Instant::now();
    let cold_res = op();
    let cold_ms = round2(t0.elapsed().as_secs_f64() * 1000.0);

    match cold_res {
        Ok(val) => {
            let t1 = Instant::now();
            let warm_res = op();
            let warm_ms = round2(t1.elapsed().as_secs_f64() * 1000.0);
            match warm_res {
                Ok(wval) => {
                    let speedup = if warm_ms > 0.001 { round2(cold_ms / warm_ms) } else { 1.0 };
                    let summary = summarize(&wval);
                    (BenchEntry { tool, cold_ms, warm_ms, speedup, summary, error: None }, Some(val))
                }
                Err(e) => (
                    BenchEntry { tool, cold_ms, warm_ms, speedup: 0.0, summary: String::new(), error: Some(e.to_string()) },
                    Some(val),
                ),
            }
        }
        Err(e) => (
            BenchEntry { tool, cold_ms, warm_ms: 0.0, speedup: 0.0, summary: String::new(), error: Some(e.to_string()) },
            None,
        ),
    }
}

pub fn run_bench(cfg: &Config, input: &Path, registry: &BackendRegistry) -> ExitCode {
    let abs_input = match resolve_abs(input) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("--bench: {e}");
            return ExitCode::FAILURE;
        }
    };
    let size_bytes = std::fs::metadata(&abs_input).map(|m| m.len()).unwrap_or(0);

    let (vdz_path, _guard) = if abs_input.extension().is_some_and(|e| e.eq_ignore_ascii_case("swxcf")) {
        match wrap_swxcf_as_temp_vdz(&abs_input) {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("--bench: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else if abs_input.extension().is_some_and(|e| e.eq_ignore_ascii_case("vdz")) {
        (abs_input.clone(), TempVdzGuard(None))
    } else {
        eprintln!("--bench: expected a .vdz or .SwxCF file: {}", abs_input.display());
        return ExitCode::FAILURE;
    };

    let installations = vijeo_ui::discover_installations();
    let backend = match registry.select(&installations, cfg.vijeo_version.as_deref()) {
        Some(sel) => match sel.factory.create(&sel.installation, sel.support, &cfg.backend) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("--bench: failed to initialize backend '{}': {e}", sel.factory.id());
                return ExitCode::FAILURE;
            }
        },
        None => match registry.create_offline(cfg.vijeo_version.as_deref(), &cfg.backend) {
            Some((_, Ok(b))) => b,
            Some((id, Err(e))) => {
                eprintln!("--bench: failed to initialize offline backend '{id}': {e}");
                return ExitCode::FAILURE;
            }
            None => {
                eprintln!("--bench: no compatible Vijeo-Designer installation or offline backend found");
                return ExitCode::FAILURE;
            }
        },
    };
    let (Some(var_ops), Some(panel_ops), Some(analysis_ops)) = (
        backend.offline_variables(),
        backend.offline_panels(),
        backend.offline_analysis(),
    ) else {
        eprintln!("--bench: selected backend '{}' does not support offline benchmark operations", backend.info().id);
        return ExitCode::FAILURE;
    };

    let mut benchmarks = Vec::with_capacity(6);

    // 1. vdz_variable_list
    let (entry, _) = measure_pair(
        backend.as_ref(),
        "vdz_variable_list",
        || {},
        || var_ops.file_variables(&vdz_path, None, false, false),
        |vars| format!("{} variables", vars.len()),
    );
    benchmarks.push(entry);

    // 2. vdz_panel_list
    let (entry, screens_opt) = measure_pair(
        backend.as_ref(),
        "vdz_panel_list",
        || {},
        || panel_ops.file_screens(&vdz_path, None),
        |screens| format!("{} panels", screens.len()),
    );
    benchmarks.push(entry);

    // 3. vdz_cross_references
    let (entry, _) = measure_pair(
        backend.as_ref(),
        "vdz_cross_references",
        || {},
        || var_ops.file_usage(&vdz_path, None, false),
        |u| {
            let used = u.references.iter().filter(|r| !r.references.is_empty()).count();
            let unused = u.references.len().saturating_sub(used);
            format!("{used} used, {unused} unused, {} broken", u.broken.len())
        },
    );
    benchmarks.push(entry);

    // 4. vdz_validate (without scripts to measure pure static analysis; script_lint is measured separately)
    let val_opts = ValidateOptions { target: None, include_unused: true, include_scripts: false };
    let (entry, _) = measure_pair(
        backend.as_ref(),
        "vdz_validate",
        || {},
        || analysis_ops.validate_vdz(&vdz_path, &val_opts),
        |r| format!("{} err, {} warn", r.errors, r.warnings),
    );
    benchmarks.push(entry);

    // 5. vdz_panel_render (first base panel, or first available panel)
    let first_screen = screens_opt.as_ref().and_then(|list| {
        list.iter()
            .find(|s| s.group.eq_ignore_ascii_case("Base Panels"))
            .or_else(|| list.first())
    });
    if let Some(screen) = first_screen {
        let group = match screen.group.as_str() {
            "Base Panels" => Some("base".to_owned()),
            "Master Panels" => Some("master".to_owned()),
            "Popup Windows" => Some("popup".to_owned()),
            _ => None,
        };
        let panel_name = screen.panel_ref.clone().unwrap_or_else(|| screen.path.clone());
        let opts = PanelRenderOptions {
            target: Some(screen.target.clone()),
            group,
            panel: panel_name,
            width: None,
            height: None,
            show_labels: true,
            show_variables: true,
            show_grid: false,
            highlight_issues: true,
            save_svg: None,
            save_png: None,
            overwrite: false,
            include_svg: Some(true),
            include_image: false,
        };
        let (entry, _) = measure_pair(
            backend.as_ref(),
            "vdz_panel_render",
            || {},
            || panel_ops.render_file_panel(&vdz_path, &opts),
            |r| format!("{} ({}x{}, {} objs, {} B)", r.panel, r.width, r.height, r.object_count, r.svg_bytes),
        );
        benchmarks.push(entry);
    } else {
        benchmarks.push(BenchEntry {
            tool: "vdz_panel_render",
            cold_ms: 0.0,
            warm_ms: 0.0,
            speedup: 0.0,
            summary: "no panels in project".into(),
            error: None,
        });
    }

    // 6. script_lint (restart worker before cold run to measure real startup of vijeo-script-x86.exe)
    if let Some(report_ops) = backend.reports() {
        let (entry, _) = measure_pair(
            backend.as_ref(),
            "script_lint",
            script::shutdown_worker,
            || report_ops.lint_file_scripts(&vdz_path, None, None),
            |lints| {
                let compiled = lints.iter().filter(|l| l.compiles == Some(true)).count();
                format!("{} scripts ({} ok)", lints.len(), compiled)
            },
        );
        benchmarks.push(entry);
    }

    let total_cold_ms = round2(benchmarks.iter().map(|b| b.cold_ms).sum());
    let total_warm_ms = round2(benchmarks.iter().map(|b| b.warm_ms).sum());
    let script_bridge = if script::native_bridge_exe().is_some() { "vijeo-script-x86.exe" } else { "powershell_fallback" };
    let any_err = benchmarks.iter().any(|b| b.error.is_some());

    let report = BenchReport {
        version: VERSION.to_owned(),
        input: abs_input,
        size_bytes,
        script_bridge,
        benchmarks,
        total_cold_ms,
        total_warm_ms,
    };

    let _ = backend.shutdown();
    script::shutdown_worker();

    if cfg.json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
    } else {
        println!(
            "vijeo-mcp v{} -- offline benchmark ({}, {:.1} KB, scripts: {})",
            report.version,
            report.input.display(),
            report.size_bytes as f64 / 1024.0,
            report.script_bridge
        );
        println!("{}", "-".repeat(86));
        println!("{:<22} {:>10} {:>10} {:>9}   Result", "Tool", "Cold (ms)", "Warm (ms)", "Speedup");
        println!("{}", "-".repeat(86));
        for b in &report.benchmarks {
            if let Some(err) = &b.error {
                println!("{:<22} {:>10.2} {:>10.2} {:>9}   ERROR: {}", b.tool, b.cold_ms, b.warm_ms, "-", err);
            } else {
                println!("{:<22} {:>10.2} {:>10.2} {:>8.1}x   {}", b.tool, b.cold_ms, b.warm_ms, b.speedup, b.summary);
            }
        }
        println!("{}", "-".repeat(86));
        let total_speedup = if report.total_warm_ms > 0.001 { report.total_cold_ms / report.total_warm_ms } else { 1.0 };
        println!("{:<22} {:>10.2} {:>10.2} {:>8.1}x", "TOTAL", report.total_cold_ms, report.total_warm_ms, total_speedup);
    }

    if any_err { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
