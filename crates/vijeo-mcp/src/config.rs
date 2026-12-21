//! Server command-line interface.

use std::path::PathBuf;
use std::time::Duration;

use vijeo_core::BackendConfig;

pub const USAGE: &str = "\
vijeo-mcp: MCP server (stdio) for Vijeo-Designer

Options:
  --vijeo-version <x.y>     Force using a specific Vijeo-Designer version (e.g. 6.2 or 6.3)
  --max-instances <n>       Maximum simultaneously open projects, one per Vijeo process (3)
  --start-timeout <s>       Maximum wait time when starting Vijeo (30)
  --call-timeout <s>        Timeout for a single operation: save, export, wizard (60)
  --build-timeout <s>       Timeout for builds and reports (600)
  --dialog-grace <ms>       Grace period for a MessageBox before aborting (1500)
  --protect <dir>           Directory where opening or saving is never allowed (repeatable)
  --cache-dir <dir>         Cache directory for --probe-models (%LOCALAPPDATA%\\vijeo-mcp)
  --log-file <path>         Write logs to a file instead of stderr
  --profile <profile>       MCP tool profile: `offline-build` (default, 78 tools: 76 offline +
                            project_build + project_show_in_vijeo), `offline` (76 pure offline),
                            `compact` (21 core offline), or `full` (93 tools, incl. legacy UI)
  --offline-only            Alias for `--profile offline` (hides all 17 Vijeo-Frame UI tools)
  --no-output-schemas       Omit JSON outputSchema from `tools/list` to reduce client prompt size
  --probe-models            Do not start the server: create and delete a target for each model in
                            Vijeo, cache which models are creatable, and exit (~15 s per model)
  --probe-only <text>       With --probe-models, only probe models whose code, name, or display
                            contains the given text (existing results for others are preserved)
  --doctor                  Do not start the server: run environment diagnostics (installation,
                            32-bit script compiler, catalogs, cache, registry, temp dirs) and exit
  --bench <path.vdz>        Do not start the server: run a cold vs. warm offline benchmark
                            on a .vdz (or .SwxCF) file and display latencies
  --json                    With --doctor or --bench, print output in JSON format
  -V, --version             Show version and exit
  -h, --help                Show this help message

Logging: RUST_LOG env var (default: info). As a server, stdout is never written to; with --doctor,
--bench, or --probe-models, results are written to stdout and progress/logs to stderr.";

/// Profile of tools exposed by the MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolProfile {
    /// Default offline-first profile: all 76 offline tools plus `project_build` and `project_show_in_vijeo` (78 tools).
    /// Hides the 15 legacy Vijeo-Frame UI-editing tools.
    #[default]
    OfflineBuild,
    /// All tools supported by the backend (93 tools, including all 17 online UI tools).
    Full,
    /// Hides all 17 tools that require `Vijeo-Frame.exe` UI (76 tools; equivalent to `--offline-only`).
    Offline,
    /// Exposes only the compact set of 21 core offline tools.
    Compact,
}

impl ToolProfile {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "offline-build" | "standard" | "default" => Ok(Self::OfflineBuild),
            "full" => Ok(Self::Full),
            "offline" => Ok(Self::Offline),
            "compact" => Ok(Self::Compact),
            other => Err(format!(
                "--profile: unknown value '{other}' (use offline-build, offline, compact, or full)"
            )),
        }
    }

    /// Returns `true` if the profile disables all online operations using the Vijeo-Frame UI.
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
    pub no_output_schemas: bool,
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
            let mut val = |name: &str| it.next().ok_or_else(|| format!("missing value for {name}"));
            let num = |name: &str, v: String| v.parse::<u64>().map_err(|_| format!("{name}: '{v}' is not a number"));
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
                "--no-output-schemas" => cfg.no_output_schemas = true,
                "--probe-models" => cfg.probe_models = true,
                "--probe-only" => cfg.probe_only = Some(val(&a)?),
                "--doctor" => cfg.doctor = true,
                "--bench" => cfg.bench = Some(PathBuf::from(val(&a)?)),
                "--json" => cfg.json = true,
                other => return Err(format!("unknown option: {other}")),
            }
        }
        if cfg.probe_only.is_some() && !cfg.probe_models {
            return Err("--probe-only is only valid with --probe-models".into());
        }
        let modes = usize::from(cfg.probe_models) + usize::from(cfg.doctor) + usize::from(cfg.bench.is_some());
        if modes > 1 {
            return Err("--doctor, --bench, and --probe-models are mutually exclusive".into());
        }
        if cfg.json && !cfg.doctor && cfg.bench.is_none() {
            return Err("--json is only valid with --doctor or --bench".into());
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
        assert!(parse("--probe-only X").is_err(), "without --probe-models");
        let c = parse("--offline-only --no-output-schemas").unwrap().unwrap();
        assert_eq!(c.profile, ToolProfile::Offline);
        assert!(c.profile.is_offline_only());
        assert!(c.no_output_schemas);
    }

    #[test]
    fn parses_profile() {
        assert_eq!(parse("").unwrap().unwrap().profile, ToolProfile::OfflineBuild);
        assert_eq!(parse("--profile offline-build").unwrap().unwrap().profile, ToolProfile::OfflineBuild);
        assert_eq!(parse("--profile OFFLINE-BUILD").unwrap().unwrap().profile, ToolProfile::OfflineBuild);
        assert_eq!(parse("--profile standard").unwrap().unwrap().profile, ToolProfile::OfflineBuild);
        assert_eq!(parse("--profile default").unwrap().unwrap().profile, ToolProfile::OfflineBuild);
        assert_eq!(parse("--profile full").unwrap().unwrap().profile, ToolProfile::Full);
        assert_eq!(parse("--profile offline").unwrap().unwrap().profile, ToolProfile::Offline);
        assert_eq!(parse("--profile compact").unwrap().unwrap().profile, ToolProfile::Compact);
        assert_eq!(parse("--profile COMPACT").unwrap().unwrap().profile, ToolProfile::Compact);
        assert!(!parse("").unwrap().unwrap().profile.is_offline_only());
        assert!(!parse("--profile offline-build").unwrap().unwrap().profile.is_offline_only());
        assert!(!parse("--profile full").unwrap().unwrap().profile.is_offline_only());
        assert!(parse("--profile offline").unwrap().unwrap().profile.is_offline_only());
        assert!(parse("--profile compact").unwrap().unwrap().profile.is_offline_only());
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

        assert!(parse("--bench").is_err(), "missing --bench path");
        assert!(parse("--json").is_err(), "--json without --doctor/--bench");
        assert!(parse("--doctor --bench demo.vdz").is_err(), "mutually exclusive modes");
        assert!(parse("--doctor --probe-models").is_err(), "mutually exclusive modes");
        assert!(parse("--bench demo.vdz --probe-models").is_err(), "mutually exclusive modes");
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
