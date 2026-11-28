//! Importación masiva desde CSV de Vijeo (`Export/Import Variables` 6.3) sobre `TagDb`.

use serde::{Deserialize, Serialize};

use super::edit::{AlarmSettings, DataScalingSpec, ExtraSettings, InputRangeSpec, Settings};
use super::TagDb;

/// Opciones de importación masiva desde CSV de Vijeo (`import_csv` / `import_csv_bytes`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvImportOptions {
    #[serde(default)]
    pub replace_existing: bool,
    #[serde(default)]
    pub dry_run: bool,
}

/// Resumen de importación CSV offline sobre `TagDb`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvImportReport {
    pub added: usize,
    pub updated: usize,
    pub skipped: Vec<String>,
    pub folders_created: usize,
    pub warnings: Vec<String>,
}

impl TagDb {
    /// Importa variables y carpetas desde los bytes de un CSV de Vijeo (UTF-16 LE con BOM, UTF-8 con/sin BOM, o OEM/Latin-1).
    pub fn import_csv_bytes(
        &mut self,
        bytes: &[u8],
        lang: Option<&mut crate::langdb::LangTable>,
        opts: &CsvImportOptions,
    ) -> Result<CsvImportReport, String> {
        let text = decode_csv_bytes(bytes);
        self.import_csv(&text, lang, opts)
    }

    /// Importa masivamente carpetas y variables desde el texto de un CSV de Vijeo (`varcsv.rs` / Export Variables 6.3)
    /// dentro de un lote transaccional O(N). Si `opts.dry_run`, valida todo y descarta los cambios al terminar.
    pub fn import_csv(
        &mut self,
        csv_text: &str,
        mut lang: Option<&mut crate::langdb::LangTable>,
        opts: &CsvImportOptions,
    ) -> Result<CsvImportReport, String> {
        let parsed = parse_vijeo_csv(csv_text)?;
        let mut report = CsvImportReport::default();

        let run = |db: &mut TagDb, lang: &mut Option<&mut crate::langdb::LangTable>, report: &mut CsvImportReport| -> Result<(), String> {
            for folder in &parsed.folders {
                if db.add_folder(folder)? {
                    report.folders_created += 1;
                }
            }
            for row in &parsed.rows {
                let exists = db.find_var(&row.name).is_some();
                if exists && !opts.replace_existing {
                    report.skipped.push(row.name.clone());
                    continue;
                }
                if exists {
                    db.set_variable(&row.name, &row.settings)?;
                    if row.has_extra() {
                        db.set_extra_settings(&row.name, &row.extra)?;
                    }
                    report.updated += 1;
                } else {
                    db.add_variable(&row.name, &row.data_type, &row.settings)?;
                    if row.has_extra() {
                        db.set_extra_settings(&row.name, &row.extra)?;
                    }
                    report.added += 1;
                }
                if let Some(alarm) = &row.alarm {
                    if row.data_type.eq_ignore_ascii_case("BOOL") {
                        match lang.as_deref_mut() {
                            Some(t) => {
                                db.set_alarm(&row.name, alarm, t)?;
                            }
                            None => report.warnings.push(format!("{}: alarma omitida (sin tabla de textos LangTable)", row.name)),
                        }
                    } else {
                        report.warnings.push(format!(
                            "{}: alarma numérica ({}) no soportada offline sin fixture verificado; variable importada sin alarma",
                            row.name, row.data_type
                        ));
                    }
                }
            }
            Ok(())
        };

        self.begin_batch();
        if let Some(t) = lang.as_deref_mut() {
            if let Err(e) = t.begin_batch() {
                self.abort_batch();
                return Err(e);
            }
        }
        let res = run(self, &mut lang, &mut report);
        if res.is_err() || opts.dry_run {
            self.abort_batch();
            if let Some(t) = lang.as_deref_mut() {
                t.abort_batch();
            }
            return res.map(|()| report);
        }
        if let Some(t) = lang.as_deref_mut() {
            if let Err(e) = t.commit_batch() {
                self.abort_batch();
                return Err(e);
            }
        }
        self.commit_batch()?;
        Ok(report)
    }
}

fn decode_csv_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

struct CsvVarRow {
    name: String,
    data_type: String,
    settings: Settings,
    extra: ExtraSettings,
    alarm: Option<AlarmSettings>,
}

impl CsvVarRow {
    fn has_extra(&self) -> bool {
        self.extra.sharing.is_some() || self.extra.retentive.is_some() || self.extra.input_range.is_some() || self.extra.data_scaling.is_some()
    }
}

struct ParsedCsv {
    folders: Vec<String>,
    rows: Vec<CsvVarRow>,
}

fn split_csv_line(line: &str, delim: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' && cur.is_empty() {
            in_quotes = true;
        } else if c == delim {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out
}

fn parse_vijeo_csv(text: &str) -> Result<ParsedCsv, String> {
    let mut lines = text.lines().enumerate().peekable();
    // Saltar línea de versión `'5.1.0, Vijeo-Designer ...` si está presente.
    while let Some(&(_, l)) = lines.peek() {
        let t = l.trim();
        if t.is_empty() || t.starts_with('\'') {
            lines.next();
        } else {
            break;
        }
    }
    let Some((_, header_line)) = lines.next() else {
        return Err("CSV vacío".into());
    };
    let delim = if header_line.matches(';').count() > header_line.matches(',').count() { ';' } else { ',' };
    let headers: Vec<String> = split_csv_line(header_line, delim).into_iter().map(|h| h.trim().to_ascii_lowercase()).collect();
    let col = |names: &[&str]| headers.iter().position(|h| names.iter().any(|n| h == n));

    let c_type = col(&["type"]).ok_or("falta la columna Type en la cabecera CSV")?;
    let c_name = col(&["name"]).ok_or("falta la columna Name en la cabecera CSV")?;
    let c_dt = col(&["data type"]).ok_or("falta la columna Data Type en la cabecera CSV")?;
    let c_src = col(&["data source"]);
    let c_desc = col(&["description"]);
    let c_init = col(&["initial value"]);
    let c_bytes = col(&["numofbytes"]);
    let c_sharing = col(&["data sharing"]);
    let c_alarm = col(&["alarm"]);
    let c_alarm_msg = col(&["alarm message"]);
    let c_trigger = col(&["trigger condition"]);
    let c_alarm_grp = col(&["alarm group"]);
    let c_sev = col(&["severity"]);
    let c_scan = col(&["scan group"]);
    let c_addr = col(&["device address"]);
    let c_bit = col(&["bit number"]);
    let c_ir = col(&["inputrange"]);
    let c_min = col(&["min"]);
    let c_max = col(&["max"]);
    let c_ds = col(&["datascaling"]);
    let c_rmin = col(&["rawmin"]);
    let c_rmax = col(&["rawmax"]);
    let c_smin = col(&["scaledmin"]);
    let c_smax = col(&["scaledmax"]);
    let c_ret = col(&["retentive"]);
    let c_log = col(&["logginggroup"]);

    let mut folders = Vec::new();
    let mut rows = Vec::new();
    for (line_idx, raw_line) in lines {
        let line_no = line_idx + 1;
        if raw_line.trim().is_empty() {
            continue;
        }
        let fields = split_csv_line(raw_line, delim);
        let get_f = |c: Option<usize>| -> Option<&str> { c.and_then(|i| fields.get(i)).map(|s| s.trim()).filter(|s| !s.is_empty()) };
        let kind = fields.get(c_type).map(|s| s.trim()).unwrap_or("");
        let name = fields.get(c_name).map(|s| s.trim()).unwrap_or("");
        if kind.eq_ignore_ascii_case("Folder") {
            if !name.is_empty() {
                folders.push(name.to_owned());
            }
            continue;
        }
        if !kind.eq_ignore_ascii_case("Variable") {
            continue;
        }
        if name.is_empty() {
            return Err(format!("línea {line_no}: variable sin nombre"));
        }
        let data_type = get_f(Some(c_dt)).ok_or_else(|| format!("línea {line_no}: «{name}» sin Data Type"))?.to_owned();
        let source = get_f(c_src).map(str::to_owned);
        let external = source.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("External"));
        let address = match (get_f(c_addr), get_f(c_bit)) {
            (Some(a), Some(b)) if !a.contains(':') => Some(format!("{a}:{b}")),
            (Some(a), _) => Some(a.to_owned()),
            (None, _) => None,
        };
        let string_bytes = match get_f(c_bytes) {
            Some(s) => Some(s.parse::<u32>().map_err(|_| format!("línea {line_no}: NumofBytes «{s}» no válido"))?),
            None => None,
        };
        let settings = Settings {
            source,
            scan_group: get_f(c_scan).map(str::to_owned),
            address,
            description: get_f(c_desc).map(str::to_owned),
            initial_value: if external { None } else { get_f(c_init).map(str::to_owned) },
            logging_group: get_f(c_log).map(str::to_owned),
            string_bytes,
        };
        let sharing = get_f(c_sharing).filter(|s| !s.eq_ignore_ascii_case("None")).map(str::to_owned);
        let retentive = get_f(c_ret).and_then(|s| match s.to_ascii_lowercase().as_str() {
            "enable" | "enabled" | "true" | "1" => Some(true),
            _ => None,
        });
        let input_range = if get_f(c_ir).is_some_and(|s| s.eq_ignore_ascii_case("Enable") || s.eq_ignore_ascii_case("Enabled")) {
            let min = get_f(c_min).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let max = get_f(c_max).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            Some(InputRangeSpec { enabled: true, min, max })
        } else {
            None
        };
        let data_scaling = if get_f(c_ds).is_some_and(|s| s.eq_ignore_ascii_case("Enable") || s.eq_ignore_ascii_case("Enabled")) {
            let pf = |c| get_f(c).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            Some(DataScalingSpec { enabled: true, raw_min: pf(c_rmin), raw_max: pf(c_rmax), scaled_min: pf(c_smin), scaled_max: pf(c_smax) })
        } else {
            None
        };
        let extra = ExtraSettings { sharing, retentive, input_range, data_scaling };
        let alarm = if get_f(c_alarm).is_some_and(|s| s.eq_ignore_ascii_case("Enable") || s.eq_ignore_ascii_case("Enabled")) {
            let severity = match get_f(c_sev) {
                Some(s) => Some(s.parse::<u32>().map_err(|_| format!("línea {line_no}: Severity «{s}» no válida"))?),
                None => None,
            };
            Some(AlarmSettings {
                enabled: Some(true),
                message: get_f(c_alarm_msg).map(str::to_owned),
                trigger: get_f(c_trigger).map(str::to_owned),
                severity,
                group: get_f(c_alarm_grp).map(str::to_owned),
            })
        } else {
            None
        };
        rows.push(CsvVarRow { name: name.to_owned(), data_type, settings, extra, alarm });
    }
    Ok(ParsedCsv { folders, rows })
}
