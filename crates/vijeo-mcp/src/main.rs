//! Servidor MCP (stdio) para Vijeo-Designer. stdout es el canal MCP: el log va a stderr o a fichero.

mod cli;
mod config;
mod prompts;
mod resources;
mod server;

use std::process::ExitCode;

use rmcp::ServiceExt;
use tracing_subscriber::EnvFilter;
use vijeo_core::{BackendRegistry, ModelFilter, ProbeOutcome};

use config::{Config, USAGE};
use server::{State, VijeoServer};

/// Registro de backends conocidos. Para una versión nueva: añadir su factoría aquí.
fn registry() -> BackendRegistry {
    BackendRegistry::new().register(Box::new(vijeo_backend_vd63::Vd63Factory))
}

fn init_logging(cfg: &Config) -> Result<(), String> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false);
    match &cfg.log_file {
        Some(p) => {
            let f = std::fs::OpenOptions::new().create(true).append(true).open(p).map_err(|e| format!("{}: {e}", p.display()))?;
            builder.with_writer(std::sync::Mutex::new(f)).init();
        }
        None => builder.with_writer(std::io::stderr).init(),
    }
    Ok(())
}

fn build_state(cfg: &Config) -> State {
    let registry = registry();
    let installations = vijeo_ui::discover_installations();
    let (backend, backend_error) = match registry.select(&installations, cfg.vijeo_version.as_deref()) {
        None => {
            let msg = if installations.is_empty() {
                "no se encontró ninguna instalación de Vijeo-Designer".to_owned()
            } else {
                let found: Vec<String> = installations.iter().map(|i| i.product_version.to_string()).collect();
                format!("ningún backend soporta las versiones instaladas ({})", found.join(", "))
            };
            match vijeo_backend_vd63::Vd63Factory::create_offline(&cfg.backend) {
                Ok(b) => {
                    tracing::warn!("{msg}; iniciando en modo offline puro (.vdz/.SwxCF)");
                    (Some(b), Some(format!("{msg}; usando modo offline puro (.vdz/.SwxCF)")))
                }
                Err(e) => (None, Some(format!("{msg} (fallback offline falló: {e})"))),
            }
        }
        Some(sel) => {
            tracing::info!(version = %sel.installation.product_version, backend = sel.factory.id(), support = ?sel.support, "instalación elegida");
            match sel.factory.create(&sel.installation, sel.support, &cfg.backend) {
                Ok(b) => (Some(b), None),
                Err(e) => (None, Some(e.to_string())),
            }
        }
    };
    if backend.is_none() {
        if let Some(e) = &backend_error {
            tracing::error!("{e}");
        }
    }
    State { registry, installations, backend, backend_error, profile: cfg.profile }
}

/// `--probe-models` (D5): prueba los modelos en Vijeo, guarda la caché y sale. Aquí stdout no es el canal
/// MCP: lleva el resultado en JSON; el progreso va a stderr.
async fn probe_models(cfg: &Config) -> ExitCode {
    let state = build_state(cfg);
    let Some(backend) = state.backend else {
        eprintln!("{}", state.backend_error.unwrap_or_default());
        return ExitCode::FAILURE;
    };
    let filter = ModelFilter { text: cfg.probe_only.clone(), ..Default::default() };
    let b = backend.clone();
    let r = tokio::task::spawn_blocking(move || {
        let catalog = b.catalog().ok_or_else(|| "el backend no tiene catálogo de modelos".to_owned())?;
        // Los de familias desactivadas no se prueban.
        let total = catalog.models(&ModelFilter { creatable: None, ..filter.clone() }).iter().filter(|m| m.family_name.is_some()).count();
        let mut n = 0;
        catalog
            .probe_models(&filter, &mut |p| {
                n += 1;
                let detail = p.detail.as_deref().map(|d| format!(": {d}")).unwrap_or_default();
                eprintln!("[{n}/{total}] {} → {:?} ({} s){detail}", p.internal_name, p.outcome, p.duration_ms / 1000);
            })
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap_or_else(|e| Err(format!("la prueba se interrumpió: {e}")));
    let _ = tokio::task::spawn_blocking(move || backend.shutdown()).await;
    match r {
        Ok(report) => {
            println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
            let count = |o| report.probed.iter().filter(|p| p.outcome == o).count();
            eprintln!(
                "{} creados, {} rechazados, {} fallidos, {} sin probar; caché: {}",
                count(ProbeOutcome::Created),
                count(ProbeOutcome::Rejected),
                count(ProbeOutcome::Failed),
                report.skipped.len(),
                report.cache.display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("--probe-models: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Subcomando CI/headless: `vijeo-mcp check <path.vdz> [--target <T>] [--format vijeo|json|sarif] [--fail-on-warnings]`.
fn run_check_cli(args: &[String]) -> ExitCode {
    let mut path: Option<std::path::PathBuf> = None;
    let mut target: Option<String> = None;
    let mut format = "vijeo".to_owned();
    let mut fail_on_warnings = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                eprintln!(
                    "Uso: vijeo-mcp check <path.vdz> [--target <T>] [--format vijeo|json|sarif] [--fail-on-warnings]"
                );
                return ExitCode::SUCCESS;
            }
            "--target" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("check: falta el valor de --target");
                    return ExitCode::from(2);
                };
                target = Some(v.clone());
            }
            "--format" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("check: falta el valor de --format");
                    return ExitCode::from(2);
                };
                let f = v.to_ascii_lowercase();
                if !matches!(f.as_str(), "vijeo" | "json" | "sarif") {
                    eprintln!("check: formato desconocido «{v}» (usa vijeo, json o sarif)");
                    return ExitCode::from(2);
                }
                format = f;
            }
            "--fail-on-warnings" => fail_on_warnings = true,
            other if other.starts_with('-') => {
                eprintln!("check: opción desconocida «{other}»");
                return ExitCode::from(2);
            }
            p => {
                if path.is_some() {
                    eprintln!("check: argumento posicional inesperado «{p}»");
                    return ExitCode::from(2);
                }
                path = Some(std::path::PathBuf::from(p));
            }
        }
        i += 1;
    }

    let Some(vdz_path) = path else {
        eprintln!("check: falta la ruta del fichero .vdz");
        return ExitCode::from(2);
    };

    // Intenta usar el backend instalado (con catálogo + ScriptEngine.dll), o fallback offline puro.
    let cfg = Config::default();
    let state = build_state(&cfg);
    let result = match state.backend.as_ref().and_then(|b| b.config()) {
        Some(c) => c.validate_offline(&vdz_path, target.as_deref()),
        None => vijeo_backend_vd63::validator::validate_vdz_offline(&vdz_path, None, target.as_deref()),
    };

    let build = match result {
        Ok(b) => b,
        Err(e) => {
            vijeo_backend_vd63::script::shutdown_worker();
            eprintln!("check: {e}");
            return ExitCode::from(2);
        }
    };
    vijeo_backend_vd63::script::shutdown_worker();

    match format.as_str() {
        "vijeo" => {
            for line in &build.output {
                println!("{line}");
            }
        }
        "json" => {
            println!("{}", serde_json::to_string_pretty(&build).unwrap_or_default());
        }
        "sarif" => {
            let results: Vec<serde_json::Value> = build
                .messages
                .iter()
                .map(|m| {
                    let level = match m.severity {
                        vijeo_core::MessageSeverity::Error => "error",
                        vijeo_core::MessageSeverity::Warning => "warning",
                    };
                    let rule_id = m.code.map(|c| format!("VD{c}")).unwrap_or_else(|| "VD0000".to_owned());
                    let msg_text = match &m.context {
                        Some(ctx) => format!("[{ctx}] {}", m.text),
                        None => m.text.clone(),
                    };
                    serde_json::json!({
                        "ruleId": rule_id,
                        "level": level,
                        "message": { "text": msg_text },
                        "locations": [{
                            "physicalLocation": {
                                "artifactLocation": { "uri": vdz_path.to_string_lossy() }
                            }
                        }]
                    })
                })
                .collect();
            let sarif = serde_json::json!({
                "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
                "version": "2.1.0",
                "runs": [{
                    "tool": {
                        "driver": {
                            "name": "vijeo-mcp",
                            "version": env!("CARGO_PKG_VERSION"),
                            "informationUri": "https://github.com/vijeo-mcp"
                        }
                    },
                    "results": results
                }]
            });
            println!("{}", serde_json::to_string_pretty(&sarif).unwrap_or_default());
        }
        _ => unreachable!(),
    }

    if build.errors > 0 || (fail_on_warnings && build.warnings > 0) {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.first().map(String::as_str) == Some("check") {
        let rest = raw_args[1..].to_vec();
        return tokio::task::spawn_blocking(move || run_check_cli(&rest))
            .await
            .unwrap_or_else(|_| ExitCode::from(2));
    }

    let cfg = match Config::parse(raw_args) {
        Ok(Some(c)) => c,
        Ok(None) => {
            eprintln!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if cfg.version {
        println!("vijeo-mcp {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if let Err(e) = init_logging(&cfg) {
        eprintln!("no se pudo abrir el log: {e}");
        return ExitCode::FAILURE;
    }
    if cfg.doctor {
        let reg = registry();
        return tokio::task::spawn_blocking(move || cli::run_doctor(&cfg, &reg))
            .await
            .unwrap_or(ExitCode::FAILURE);
    }
    if let Some(bench_path) = cfg.bench.clone() {
        let reg = registry();
        return tokio::task::spawn_blocking(move || cli::run_bench(&cfg, &bench_path, &reg))
            .await
            .unwrap_or(ExitCode::FAILURE);
    }
    if cfg.probe_models {
        return probe_models(&cfg).await;
    }

    let server = VijeoServer::new(build_state(&cfg));
    let backend = server.backend();
    let service = match server.serve(rmcp::transport::stdio()).await {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("no se pudo iniciar el servidor MCP: {e}");
            return ExitCode::FAILURE;
        }
    };
    tokio::select! {
        r = service.waiting() => {
            if let Err(e) = r {
                tracing::error!("el servidor MCP terminó con error: {e}");
            }
        }
        _ = tokio::signal::ctrl_c() => tracing::info!("Ctrl+C"),
    }
    // Close antes de Exit en todas las instancias, para no dejar procesos ni M5DTemPHolder.
    if let Some(b) = backend {
        let _ = tokio::task::spawn_blocking(move || b.shutdown()).await;
    }
    tracing::info!("fin");
    ExitCode::SUCCESS
}
