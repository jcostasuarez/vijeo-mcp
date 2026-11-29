//! Línea de comandos del servidor.

use std::path::PathBuf;
use std::time::Duration;

use vijeo_core::BackendConfig;

pub const USAGE: &str = "\
vijeo-mcp: servidor MCP (stdio) para Vijeo-Designer

Opciones:
  --vijeo-version <x.y>     Fuerza la instalación de esa versión (p.ej. 6.3)
  --max-instances <n>       Proyectos abiertos a la vez, uno por proceso de Vijeo (3)
  --start-timeout <s>       Espera máxima al arrancar Vijeo (30)
  --call-timeout <s>        Tiempo límite de una operación: guardar, exportar, un asistente (60)
  --build-timeout <s>       Tiempo límite de compilación e informes (600)
  --dialog-grace <ms>       Tiempo que se tolera un MessageBox antes de abortar (1500)
  --protect <dir>           Carpeta donde nunca se abre ni se guarda (repetible)
  --cache-dir <dir>         Caché de --probe-models (%LOCALAPPDATA%\\vijeo-mcp)
  --log-file <ruta>         Log a fichero en vez de a stderr
  --profile <perfil>        Perfil de herramientas MCP: `full` (por defecto), `offline` (sin UI
                            Vijeo-Frame) o `compact` (~16 herramientas principales offline)
  --offline-only            Alias de `--profile offline` (oculta herramientas que requieren UI)
  --probe-models            No arranca el servidor: crea y borra en Vijeo un target de cada modelo,
                            guarda qué modelos se pueden crear y sale (unos 15 s por modelo)
  --probe-only <texto>      Con --probe-models, sólo los modelos cuyo código, nombre o pantalla
                            contienen el texto (lo ya probado de los demás se conserva)
  --doctor                  No arranca el servidor: ejecuta un diagnóstico del entorno (instalación,
                            compilador 32-bit, catálogos, caché, registro y temporales) y sale
  --bench <ruta.vdz>        No arranca el servidor: ejecuta un benchmark offline frío vs caliente
                            sobre un .vdz (o .SwxCF) y muestra latencias
  --json                    Con --doctor o --bench, imprime la salida en formato JSON
  -V, --version             Muestra la versión y sale
  -h, --help                Esta ayuda

Log: variable RUST_LOG (por defecto info). Como servidor nunca escribe en stdout; con --doctor,
--bench o --probe-models escribe ahí el resultado y el progreso/log en stderr.";

/// Perfil de herramientas expuestas por el servidor MCP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolProfile {
    /// Todas las herramientas soportadas por el backend.
    #[default]
    Full,
    /// Oculta herramientas que requieren `Vijeo-Frame.exe` UI (equivalente a `--offline-only`).
    Offline,
    /// Expone sólo el conjunto compacto de ~16 herramientas principales offline.
    Compact,
}

impl ToolProfile {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "full" => Ok(Self::Full),
            "offline" => Ok(Self::Offline),
            "compact" => Ok(Self::Compact),
            other => Err(format!("--profile: valor desconocido «{other}» (usa full, offline o compact)")),
        }
    }

    /// Devuelve `true` si el perfil deshabilita operaciones online con Vijeo-Frame UI.
    pub fn is_offline_only(self) -> bool {
        matches!(self, Self::Offline | Self::Compact)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub vijeo_version: Option<String>,
    pub backend: BackendConfig,
    pub log_file: Option<PathBuf>,
    pub profile: ToolProfile,
    pub probe_models: bool,
    pub probe_only: Option<String>,
    pub doctor: bool,
    pub bench: Option<PathBuf>,
    pub json: bool,
    pub version: bool,
}

impl Config {
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Option<Self>, String> {
        let mut cfg = Config::default();
        let mut it = args.into_iter();
        while let Some(a) = it.next() {
            let mut val = |name: &str| it.next().ok_or_else(|| format!("falta el valor de {name}"));
            let num = |name: &str, v: String| v.parse::<u64>().map_err(|_| format!("{name}: «{v}» no es un número"));
            match a.as_str() {
                "-h" | "--help" => return Ok(None),
                "-V" | "--version" => cfg.version = true,
                "--vijeo-version" => cfg.vijeo_version = Some(val(&a)?),
                "--max-instances" => cfg.backend.max_instances = num(&a, val(&a)?)?.max(1) as usize,
                "--start-timeout" => cfg.backend.start_timeout = Duration::from_secs(num(&a, val(&a)?)?),
                "--call-timeout" => cfg.backend.call_timeout = Duration::from_secs(num(&a, val(&a)?)?),
                "--build-timeout" => cfg.backend.build_timeout = Duration::from_secs(num(&a, val(&a)?)?),
                "--dialog-grace" => cfg.backend.dialog_grace = Duration::from_millis(num(&a, val(&a)?)?),
                "--protect" => cfg.backend.protected_dirs.push(PathBuf::from(val(&a)?)),
                "--log-file" => cfg.log_file = Some(PathBuf::from(val(&a)?)),
                "--cache-dir" => cfg.backend.cache_dir = Some(PathBuf::from(val(&a)?)),
                "--profile" => cfg.profile = ToolProfile::parse(&val(&a)?)?,
                "--offline-only" => cfg.profile = ToolProfile::Offline,
                "--probe-models" => cfg.probe_models = true,
                "--probe-only" => cfg.probe_only = Some(val(&a)?),
                "--doctor" => cfg.doctor = true,
                "--bench" => cfg.bench = Some(PathBuf::from(val(&a)?)),
                "--json" => cfg.json = true,
                other => return Err(format!("opción desconocida: {other}")),
            }
        }
        if cfg.probe_only.is_some() && !cfg.probe_models {
            return Err("--probe-only sólo vale con --probe-models".into());
        }
        let modes = usize::from(cfg.probe_models) + usize::from(cfg.doctor) + usize::from(cfg.bench.is_some());
        if modes > 1 {
            return Err("--doctor, --bench y --probe-models son mutuamente excluyentes".into());
        }
        if cfg.json && !cfg.doctor && cfg.bench.is_none() {
            return Err("--json sólo vale con --doctor o --bench".into());
        }
        Ok(Some(cfg))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<Option<Config>, String> {
        Config::parse(s.split_whitespace().map(String::from))
    }

    #[test]
    fn parses_options() {
        let c = parse("--vijeo-version 6.3 --max-instances 2 --call-timeout 5 --protect C:\\x --protect D:\\y").unwrap().unwrap();
        assert_eq!(c.vijeo_version.as_deref(), Some("6.3"));
        assert_eq!(c.backend.max_instances, 2);
        assert_eq!(c.backend.call_timeout, Duration::from_secs(5));
        assert_eq!(c.backend.protected_dirs.len(), 2);
        assert!(parse("--help").unwrap().is_none());
        assert!(parse("--max-instances").is_err());
        assert!(parse("--max-instances x").is_err());
        assert!(parse("--nope").is_err());
        let c = parse("--probe-models --probe-only HMIG3U --cache-dir C:\\c").unwrap().unwrap();
        assert!(c.probe_models && c.probe_only.as_deref() == Some("HMIG3U"));
        assert_eq!(c.backend.cache_dir, Some(PathBuf::from("C:\\c")));
        assert!(parse("--probe-only X").is_err(), "sin --probe-models");
        let c = parse("--offline-only").unwrap().unwrap();
        assert_eq!(c.profile, ToolProfile::Offline);
        assert!(c.profile.is_offline_only());
    }

    #[test]
    fn parses_profile() {
        assert_eq!(parse("").unwrap().unwrap().profile, ToolProfile::Full);
        assert_eq!(parse("--profile full").unwrap().unwrap().profile, ToolProfile::Full);
        assert_eq!(parse("--profile offline").unwrap().unwrap().profile, ToolProfile::Offline);
        assert_eq!(parse("--profile compact").unwrap().unwrap().profile, ToolProfile::Compact);
        assert_eq!(parse("--profile COMPACT").unwrap().unwrap().profile, ToolProfile::Compact);
        assert!(parse("--profile compact").unwrap().unwrap().profile.is_offline_only());
        assert!(!parse("--profile full").unwrap().unwrap().profile.is_offline_only());
        assert!(parse("--profile").is_err());
        assert!(parse("--profile invalid").is_err());
    }

    #[test]
    fn parses_doctor_and_bench() {
        let c = parse("--doctor").unwrap().unwrap();
        assert!(c.doctor && !c.json && c.bench.is_none());

        let c = parse("--doctor --json --vijeo-version 6.3").unwrap().unwrap();
        assert!(c.doctor && c.json && c.vijeo_version.as_deref() == Some("6.3"));

        let c = parse("--bench C:\\proj\\test.vdz").unwrap().unwrap();
        assert_eq!(c.bench, Some(PathBuf::from("C:\\proj\\test.vdz")));
        assert!(!c.doctor && !c.json);

        let c = parse("--bench demo.vdz --json").unwrap().unwrap();
        assert_eq!(c.bench, Some(PathBuf::from("demo.vdz")));
        assert!(c.json);

        assert!(parse("--bench").is_err(), "falta ruta de --bench");
        assert!(parse("--json").is_err(), "--json sin --doctor/--bench");
        assert!(parse("--doctor --bench demo.vdz").is_err(), "modos mutuamente excluyentes");
        assert!(parse("--doctor --probe-models").is_err(), "modos mutuamente excluyentes");
        assert!(parse("--bench demo.vdz --probe-models").is_err(), "modos mutuamente excluyentes");
    }

    #[test]
    fn parses_version() {
        let c = parse("").unwrap().unwrap();
        assert!(!c.version);

        let c = parse("-V").unwrap().unwrap();
        assert!(c.version);

        let c = parse("--version").unwrap().unwrap();
        assert!(c.version);
    }
}
