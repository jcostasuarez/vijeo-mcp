//! Bulk import and export of Vijeo CSV (`Export/Import Variables` 6.3) on `TagDb`.

use serde::{Deserialize, Serialize};

use super::edit::{
    AlarmSettings, DataScalingSpec, ExtraSettings, InputRangeSpec, NumericAlarmSettings, Settings,
    CREATABLE_TYPES,
};
use super::props::{get, Prop};
use super::{
    is_numeric_type, is_signed_int_type, prop, prop_numeric_f64, NumericAlarmType, TagDb, Var,
};
use crate::varcsv::{
    col, csv_header_lines, quote_csv_field, CsvExportFilter, CsvExportResult, NUM_COLUMNS,
};

/// Options for bulk import from Vijeo CSV (`import_csv` / `import_csv_bytes`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvImportOptions {
    #[serde(default)]
    pub replace_existing: bool,
    #[serde(default)]
    pub dry_run: bool,
}

/// Summary of an offline CSV import into `TagDb`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvImportReport {
    pub added: usize,
    pub updated: usize,
    pub skipped: Vec<String>,
    pub folders_created: usize,
    pub warnings: Vec<String>,
}

fn format_csv_num(v: f64) -> String {
    if v == 0.0 {
        "0".into()
    } else if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        v.to_string()
    }
}

fn is_integer_type(t: &str) -> bool {
    matches!(t, "INT" | "UINT" | "DINT" | "UDINT" | "Integer")
}

/// Splits a BOOL bit-in-word address like `"%MW610:X3"` into `("%MW610", Some("X3"))`.
fn split_bit_address<'a>(data_type: &str, addr: &'a str) -> (&'a str, Option<&'a str>) {
    if data_type == "BOOL" {
        if let Some((base, suffix)) = addr.rsplit_once(':') {
            let s = suffix.trim();
            if (s.starts_with('X') || s.starts_with('x'))
                && s.len() > 1
                && s[1..].chars().all(|c| c.is_ascii_digit())
            {
                return (base, Some(s));
            }
        }
    }
    (addr, None)
}

impl TagDb {
    /// Exports variables from the active target of `TagDb` into Vijeo-Designer 6.3 compatible CSV.
    ///
    /// For direct `.vdz` byte export (automatically loading `LangManagerData` alarm texts and resolving
    /// equipment scan groups from IO Manager config), see [`crate::varcsv::export_variables_csv`].
    pub fn export_csv(
        &self,
        target: &str,
        language: &str,
        filter: &CsvExportFilter,
    ) -> Result<CsvExportResult, String> {
        let eq_sgs = filter
            .equipment
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|eq| vec![eq.to_owned()]);
        self.export_csv_with_scan_groups(target, language, filter, eq_sgs.as_deref())
    }

    /// Internal export implementation accepting an optional pre-resolved list of scan group names for `filter.equipment`.
    pub(crate) fn export_csv_with_scan_groups(
        &self,
        target: &str,
        language: &str,
        filter: &CsvExportFilter,
        equipment_scan_groups: Option<&[String]>,
    ) -> Result<CsvExportResult, String> {
        let lang = language.trim();
        if lang.is_empty() || lang.contains([',', '"', '\r', '\n']) {
            return Err("language name is empty or contains commas, quotes, or newlines".into());
        }
        let want_external: Option<bool> = match filter.source.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None => None,
            Some(s) if s.eq_ignore_ascii_case("External") => Some(true),
            Some(s) if s.eq_ignore_ascii_case("Internal") => Some(false),
            Some(s) => return Err(format!("invalid source filter '{s}': expected Internal or External")),
        };
        let folder_filter = filter
            .folder
            .as_deref()
            .map(|s| s.trim().trim_matches('.'))
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
        let prefix_filter = filter
            .prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
        let eq_raw = filter
            .equipment
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());

        let mut matched: Vec<&Var> = Vec::new();
        let mut skipped: Vec<String> = Vec::new();

        for v in &self.vars {
            if v.system && !filter.include_system {
                continue;
            }
            let name_lower = v.name.to_ascii_lowercase();
            if let Some(ref fl) = folder_filter {
                let fprefix = format!("{fl}.");
                if !name_lower.starts_with(&fprefix) {
                    continue;
                }
            }
            if let Some(ref pre) = prefix_filter {
                if !name_lower.starts_with(pre) {
                    continue;
                }
            }
            let sg_id = get(&v.props, prop::SCAN_GROUP).and_then(Prop::int);
            let is_external = sg_id.is_some();
            if let Some(want_ext) = want_external {
                if is_external != want_ext {
                    continue;
                }
            }
            if let Some(ref eq_lower) = eq_raw {
                if !is_external {
                    continue;
                }
                let sg_name = self.group("scan", sg_id).unwrap_or_default();
                let sg_lower = sg_name.to_ascii_lowercase();
                let eq_dot = format!("{eq_lower}.");
                let sg_hit = sg_lower == *eq_lower
                    || sg_lower.starts_with(&eq_dot)
                    || equipment_scan_groups.is_some_and(|list| {
                        list.iter().any(|cand| cand.eq_ignore_ascii_case(&sg_name))
                    });
                if !sg_hit {
                    continue;
                }
            }
            let indirect = get(&v.props, prop::INDIRECT)
                .and_then(Prop::int)
                .is_some_and(|x| x != 0);
            if indirect && !filter.include_indirect {
                continue;
            }
            let dt = self.data_type_name(get(&v.props, prop::TYPE).and_then(Prop::int));
            if !self.elements(v).is_empty()
                || !CREATABLE_TYPES.iter().any(|(t, _)| t.eq_ignore_ascii_case(&dt))
            {
                skipped.push(v.name.clone());
                continue;
            }
            matched.push(v);
        }

        matched.sort_by(|a, b| a.name.cmp(&b.name));
        skipped.sort();

        // Collect folders in parent-before-child order.
        let mut folders: Vec<String> = Vec::new();
        let mut push_folder_chain = |path: &str| {
            let parts: Vec<&str> = path.split('.').collect();
            for k in 1..=parts.len() {
                let fp = parts[..k].join(".");
                if !folders.iter().any(|f| f.eq_ignore_ascii_case(&fp)) {
                    folders.push(fp);
                }
            }
        };

        // Include empty folders only when no variable-narrowing filter (source/equipment/prefix) is active.
        if want_external.is_none() && eq_raw.is_none() && prefix_filter.is_none() {
            let mut all_folders = self.folder_paths();
            all_folders.sort();
            for fp in all_folders {
                let fp_lower = fp.to_ascii_lowercase();
                let keep = match &folder_filter {
                    None => true,
                    Some(fl) => fp_lower == *fl || fp_lower.starts_with(&format!("{fl}.")),
                };
                if keep {
                    push_folder_chain(&fp);
                }
            }
        }
        for v in &matched {
            if let Some((dir, _)) = v.name.rsplit_once('.') {
                push_folder_chain(dir);
            }
        }

        let version = filter
            .vijeo_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("6.3.0");
        let mut text = csv_header_lines(lang, version);
        for f in &folders {
            text.push_str(&format!("Folder,{f},,,,\"\",\r\n"));
        }

        for v in &matched {
            let fields = self.format_csv_row(v);
            text.push_str(&fields.join(","));
            text.push_str("\r\n");
        }

        Ok(CsvExportResult {
            csv_text: text,
            target: target.to_owned(),
            language: lang.to_owned(),
            folders,
            variable_count: matched.len(),
            skipped,
        })
    }

    fn format_csv_row(&self, v: &Var) -> Vec<String> {
        let int = |id| get(&v.props, id).and_then(Prop::int);
        let raw_dt = self.data_type_name(int(prop::TYPE));
        let dt = CREATABLE_TYPES
            .iter()
            .find(|(t, _)| t.eq_ignore_ascii_case(&raw_dt))
            .map(|(t, _)| *t)
            .unwrap_or("BOOL");
        let sg_id = int(prop::SCAN_GROUP);
        let external = sg_id.is_some();
        let indirect = int(prop::INDIRECT).is_some_and(|x| x != 0);
        let numeric = is_numeric_type(dt);
        let signed_ty = is_signed_int_type(dt);

        let mut f = vec![String::new(); NUM_COLUMNS + 1];
        f[col::TYPE] = "Variable".into();
        f[col::NAME] = v.name.clone();
        f[col::DATA_TYPE] = dt.into();
        f[col::SOURCE] = if external { "External" } else { "Internal" }.into();
        f[col::DIMENSION] = "0".into();

        let desc = get(&v.props, prop::DESCRIPTION).and_then(Prop::text).unwrap_or_default();
        f[col::DESCRIPTION] = quote_csv_field(&desc);

        if dt == "STRING" {
            let bytes = int(prop::BYTES).unwrap_or(20);
            f[col::BYTES] = bytes.to_string();
        }

        f[col::SHARING] = match int(prop::SHARING) {
            Some(2) => "Read Only".into(),
            _ => "None".into(),
        };

        f[col::LANG] = "1".into();
        if dt == "STRING" {
            f[col::ALARM] = String::new();
        } else if let Some(info) = self.alarm_info_of(&v.props, dt) {
            if info.enabled {
                f[col::ALARM] = "Enable".into();
                f[col::ALARM_MESSAGE] = quote_csv_field(info.message.as_deref().unwrap_or(""));
                f[col::ALARM_GROUP] = info.group;
                f[col::SEVERITY] = info.severity.to_string();
                f[col::VIBRATION] = quote_csv_field("");
                f[col::SOUND] = quote_csv_field("");
                f[col::PLAY_MODE] = quote_csv_field("");
                if dt == "BOOL" {
                    f[col::ALARM_TYPE] = quote_csv_field("");
                    let trig = if info.trigger.as_deref() == Some("When Low") {
                        "when low"
                    } else {
                        "when high"
                    };
                    f[col::TRIGGER] = quote_csv_field(trig);
                    f[col::LIMITS] = quote_csv_field("_\\_\\_\\_");
                } else if let Some(num) = info.numeric {
                    f[col::ALARM_TYPE] = quote_csv_field(num.alarm_type.as_vijeo_str());
                    f[col::DEADBAND] = format_csv_num(num.deadband);
                    if num.alarm_type == NumericAlarmType::Limit {
                        let fmt_lim = |o: Option<f64>| o.map(format_csv_num).unwrap_or_else(|| "_".into());
                        let lims = format!(
                            "{}\\{}\\{}\\{}",
                            fmt_lim(num.lolo),
                            fmt_lim(num.lo),
                            fmt_lim(num.hi),
                            fmt_lim(num.hihi)
                        );
                        f[col::LIMITS] = quote_csv_field(&lims);
                    } else {
                        if let Some(tgt) = num.target {
                            f[col::TARGET] = format_csv_num(tgt);
                        }
                        f[col::LIMITS] = quote_csv_field("_\\_\\_\\_");
                        if let Some(mn) = num.minor {
                            f[col::MINOR] = format_csv_num(mn);
                        }
                        if let Some(mj) = num.major {
                            f[col::MAJOR] = format_csv_num(mj);
                        }
                    }
                }
            } else {
                f[col::ALARM] = "Disable".into();
            }
        } else {
            f[col::ALARM] = "Disable".into();
        }

        if numeric {
            if int(prop::INPUT_RANGE).is_some_and(|x| x != 0) {
                f[col::INPUT_RANGE] = "Enable".into();
                let mn = prop_numeric_f64(&v.props, prop::MIN, signed_ty).unwrap_or(0.0);
                let mx = prop_numeric_f64(&v.props, prop::MAX, signed_ty).unwrap_or(0.0);
                f[col::MIN] = format_csv_num(mn);
                f[col::MAX] = format_csv_num(mx);
            } else {
                f[col::INPUT_RANGE] = "Disable".into();
            }
        }

        if external {
            if let Some(sg) = self.group("scan", sg_id) {
                f[col::SCAN_GROUP] = sg;
            }
            if let Some(addr) = get(&v.props, prop::ADDRESS).and_then(Prop::text) {
                let (base, bit) = split_bit_address(dt, &addr);
                f[col::ADDRESS] = quote_csv_field(base);
                if let Some(b) = bit {
                    f[col::BIT] = b.to_owned();
                }
            }
            if is_integer_type(dt) {
                let signed = match int(0x2F) {
                    Some(0) => true,
                    Some(2) => false,
                    _ => matches!(dt, "INT" | "DINT"),
                };
                let bits = match int(0x30) {
                    Some(1) => 32,
                    Some(0) => 16,
                    _ => if matches!(dt, "DINT" | "UDINT") { 32 } else { 16 },
                };
                f[col::FORMAT] = "BIN".into();
                f[col::SIGNED] = if signed { "2sComplement" } else { "Unsigned" }.into();
                f[col::LENGTH] = format!("{bits}Bits");
            }
            if numeric {
                if int(prop::DATA_SCALING).is_some_and(|x| x != 0) {
                    f[col::SCALING] = "Enable".into();
                    let rmin = prop_numeric_f64(&v.props, prop::RAW_MIN, signed_ty).unwrap_or(0.0);
                    let rmax = prop_numeric_f64(&v.props, prop::RAW_MAX, signed_ty).unwrap_or(100.0);
                    let smin = prop_numeric_f64(&v.props, prop::SCALED_MIN, signed_ty).unwrap_or(0.0);
                    let smax = prop_numeric_f64(&v.props, prop::SCALED_MAX, signed_ty).unwrap_or(100.0);
                    f[col::RAW_MIN] = format_csv_num(rmin);
                    f[col::RAW_MAX] = format_csv_num(rmax);
                    f[col::SCALED_MIN] = format_csv_num(smin);
                    f[col::SCALED_MAX] = format_csv_num(smax);
                } else {
                    f[col::SCALING] = "Disable".into();
                }
            }
            f[col::INDIRECT] = "Disable".into();
        } else {
            if !indirect {
                let init_str = match dt {
                    "BOOL" => {
                        if int(prop::INITIAL).is_some_and(|x| x != 0) {
                            "On".into()
                        } else {
                            "Off".into()
                        }
                    }
                    "STRING" => get(&v.props, prop::INITIAL).and_then(Prop::text).unwrap_or_default(),
                    "REAL" => {
                        let d = prop_numeric_f64(&v.props, prop::INITIAL, false).unwrap_or(0.0);
                        format_csv_num(d)
                    }
                    _ => {
                        let d = prop_numeric_f64(&v.props, prop::INITIAL, signed_ty).unwrap_or(0.0);
                        format_csv_num(d)
                    }
                };
                f[col::INITIAL] = quote_csv_field(&init_str);
            }
            f[col::RETENTIVE] = if int(prop::RETENTIVE).is_some_and(|x| x != 0) {
                "Enable".into()
            } else {
                "Disable".into()
            };
        }

        if indirect {
            f[col::INDIRECT] = "Enable".into();
            if let Some(tmpl) = get(&v.props, prop::INDIRECT_ADDRESS).and_then(Prop::text) {
                f[col::INDIRECT_ADDRESS] = quote_csv_field(&tmpl);
            }
        }

        if let Some(lg) = self.group("logging", int(prop::LOGGING_GROUP)) {
            f[col::LOGGING_GROUP] = lg;
        }
        f[col::LOG_USER_OPS] = "Disable".into();
        f
    }

    /// Imports variables and folders from raw Vijeo CSV bytes (UTF-16 LE with BOM, UTF-8 with/without BOM, or OEM/Latin-1).
    pub fn import_csv_bytes(
        &mut self,
        bytes: &[u8],
        lang: Option<&mut crate::langdb::LangTable>,
        opts: &CsvImportOptions,
    ) -> Result<CsvImportReport, String> {
        let text = decode_csv_bytes(bytes);
        self.import_csv(&text, lang, opts)
    }

    /// Bulk-imports folders and variables from Vijeo CSV text (`varcsv.rs` / Export Variables 6.3)
    /// inside an O(N) transactional batch. If `opts.dry_run` is set, validates everything and discards changes on exit.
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
                let existing = db.find_var(&row.name).cloned();
                let exists = existing.is_some();
                if exists && !opts.replace_existing {
                    report.skipped.push(row.name.clone());
                    continue;
                }
                if row.indirect {
                    if let Some(ev) = existing {
                        if get(&ev.props, prop::INDIRECT).is_some() {
                            if let Some(ref tmpl) = row.indirect_address {
                                db.set_indirect_template(&row.name, tmpl)?;
                                report.updated += 1;
                            } else {
                                report.skipped.push(row.name.clone());
                            }
                        } else {
                            report.warnings.push(format!(
                                "{}: cannot convert scalar variable to indirect via CSV; skipped",
                                row.name
                            ));
                            report.skipped.push(row.name.clone());
                        }
                    } else {
                        report.warnings.push(format!(
                            "{}: indirect variable cannot be created via CSV without parameter variable; skipped",
                            row.name
                        ));
                        report.skipped.push(row.name.clone());
                    }
                    continue;
                }

                if let Some(ev) = existing {
                    let cur_dt = db.data_type_name(get(&ev.props, prop::TYPE).and_then(Prop::int));
                    if !cur_dt.eq_ignore_ascii_case(&row.data_type) {
                        db.retype_variable(
                            &row.name,
                            &row.data_type,
                            row.settings.string_bytes,
                            lang.as_deref_mut(),
                        )?;
                    }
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
                            None => report.warnings.push(format!(
                                "{}: alarm skipped (no LangTable text table)",
                                row.name
                            )),
                        }
                    }
                } else if let Some(num_alarm) = &row.numeric_alarm {
                    if is_numeric_type(&row.data_type) {
                        match lang.as_deref_mut() {
                            Some(t) => {
                                db.set_numeric_alarm(&row.name, num_alarm, t)?;
                            }
                            None => report.warnings.push(format!(
                                "{}: numeric alarm skipped (no LangTable text table)",
                                row.name
                            )),
                        }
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
        if let Some(t) = lang {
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
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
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
    numeric_alarm: Option<NumericAlarmSettings>,
    indirect: bool,
    indirect_address: Option<String>,
}

impl CsvVarRow {
    fn has_extra(&self) -> bool {
        self.extra.sharing.is_some()
            || self.extra.retentive.is_some()
            || self.extra.input_range.is_some()
            || self.extra.data_scaling.is_some()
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

fn parse_limit_slot(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() || t == "_" {
        None
    } else {
        t.parse::<f64>().ok()
    }
}

fn parse_vijeo_csv(text: &str) -> Result<ParsedCsv, String> {
    let mut lines = text.lines().enumerate().peekable();
    // Skip version header line `'5.1.0, Vijeo-Designer ...` if present.
    while let Some(&(_, l)) = lines.peek() {
        let t = l.trim();
        if t.is_empty() || t.starts_with('\'') {
            lines.next();
        } else {
            break;
        }
    }
    let Some((_, header_line)) = lines.next() else {
        return Err("empty CSV".into());
    };
    let delim = if header_line.matches(';').count() > header_line.matches(',').count() {
        ';'
    } else {
        ','
    };
    let headers: Vec<String> = split_csv_line(header_line, delim)
        .into_iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    let col_idx = |names: &[&str]| headers.iter().position(|h| names.iter().any(|n| h == n));

    let c_type = col_idx(&["type"]).ok_or("missing Type column in CSV header")?;
    let c_name = col_idx(&["name"]).ok_or("missing Name column in CSV header")?;
    let c_dt = col_idx(&["data type"]).ok_or("missing Data Type column in CSV header")?;
    let c_src = col_idx(&["data source"]);
    let c_desc = col_idx(&["description"]);
    let c_init = col_idx(&["initial value"]);
    let c_bytes = col_idx(&["numofbytes"]);
    let c_sharing = col_idx(&["data sharing"]);
    let c_alarm = col_idx(&["alarm"]);
    let c_alarm_msg = col_idx(&["alarm message"]);
    let c_alarm_type = col_idx(&["alarm type"]);
    let c_trigger = col_idx(&["trigger condition"]);
    let c_deadband = col_idx(&["deadband"]);
    let c_target = col_idx(&["target"]);
    let c_limits = col_idx(&["lolo\\lo\\hi\\hihi"]);
    let c_minor = col_idx(&["minor"]);
    let c_major = col_idx(&["major"]);
    let c_alarm_grp = col_idx(&["alarm group"]);
    let c_sev = col_idx(&["severity"]);
    let c_scan = col_idx(&["scan group"]);
    let c_addr = col_idx(&["device address"]);
    let c_bit = col_idx(&["bit number"]);
    let c_ir = col_idx(&["inputrange"]);
    let c_min = col_idx(&["min"]);
    let c_max = col_idx(&["max"]);
    let c_ds = col_idx(&["datascaling"]);
    let c_rmin = col_idx(&["rawmin"]);
    let c_rmax = col_idx(&["rawmax"]);
    let c_smin = col_idx(&["scaledmin"]);
    let c_smax = col_idx(&["scaledmax"]);
    let c_indirect = col_idx(&["indirectenabled"]);
    let c_indirect_addr = col_idx(&["indirectaddress"]);
    let c_ret = col_idx(&["retentive"]);
    let c_log = col_idx(&["logginggroup"]);

    let mut folders = Vec::new();
    let mut rows = Vec::new();
    for (line_idx, raw_line) in lines {
        let line_no = line_idx + 1;
        if raw_line.trim().is_empty() {
            continue;
        }
        let fields = split_csv_line(raw_line, delim);
        let get_f = |c: Option<usize>| -> Option<&str> {
            c.and_then(|i| fields.get(i))
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
        };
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
            return Err(format!("line {line_no}: variable without name"));
        }
        let data_type = get_f(Some(c_dt))
            .ok_or_else(|| format!("line {line_no}: '{name}' missing Data Type"))?
            .to_owned();
        let source = get_f(c_src).map(str::to_owned);
        let external = source
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("External"));
        let indirect = get_f(c_indirect)
            .is_some_and(|s| s.eq_ignore_ascii_case("Enable") || s.eq_ignore_ascii_case("Enabled"));
        let indirect_address = get_f(c_indirect_addr).map(str::to_owned);
        let address = match (get_f(c_addr), get_f(c_bit)) {
            (Some(a), Some(b)) if !a.contains(':') => Some(format!("{a}:{b}")),
            (Some(a), _) => Some(a.to_owned()),
            (None, _) => None,
        };
        let string_bytes = match get_f(c_bytes) {
            Some(s) => Some(
                s.parse::<u32>()
                    .map_err(|_| format!("line {line_no}: invalid NumofBytes '{s}'"))?,
            ),
            None => None,
        };
        let settings = Settings {
            source,
            scan_group: get_f(c_scan).map(str::to_owned),
            address,
            description: get_f(c_desc).map(str::to_owned),
            initial_value: if external {
                None
            } else {
                get_f(c_init).map(str::to_owned)
            },
            logging_group: get_f(c_log).map(str::to_owned),
            string_bytes,
        };
        let sharing = get_f(c_sharing)
            .filter(|s| !s.eq_ignore_ascii_case("None"))
            .map(str::to_owned);
        let retentive = get_f(c_ret).and_then(|s| match s.to_ascii_lowercase().as_str() {
            "enable" | "enabled" | "true" | "1" => Some(true),
            _ => None,
        });
        let input_range = if get_f(c_ir)
            .is_some_and(|s| s.eq_ignore_ascii_case("Enable") || s.eq_ignore_ascii_case("Enabled"))
        {
            let min = get_f(c_min).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let max = get_f(c_max).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            Some(InputRangeSpec { enabled: true, min, max })
        } else {
            None
        };
        let data_scaling = if get_f(c_ds)
            .is_some_and(|s| s.eq_ignore_ascii_case("Enable") || s.eq_ignore_ascii_case("Enabled"))
        {
            let pf = |c| get_f(c).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            Some(DataScalingSpec {
                enabled: true,
                raw_min: pf(c_rmin),
                raw_max: pf(c_rmax),
                scaled_min: pf(c_smin),
                scaled_max: pf(c_smax),
            })
        } else {
            None
        };
        let extra = ExtraSettings { sharing, retentive, input_range, data_scaling };

        let alarm_enabled = get_f(c_alarm)
            .is_some_and(|s| s.eq_ignore_ascii_case("Enable") || s.eq_ignore_ascii_case("Enabled"));
        let mut alarm = None;
        let mut numeric_alarm = None;
        if alarm_enabled {
            let severity = match get_f(c_sev) {
                Some(s) => Some(
                    s.parse::<u32>()
                        .map_err(|_| format!("line {line_no}: invalid Severity '{s}'"))?,
                ),
                None => None,
            };
            if data_type.eq_ignore_ascii_case("BOOL") {
                alarm = Some(AlarmSettings {
                    enabled: Some(true),
                    message: get_f(c_alarm_msg).map(str::to_owned),
                    trigger: get_f(c_trigger).map(str::to_owned),
                    severity,
                    group: get_f(c_alarm_grp).map(str::to_owned),
                });
            } else {
                let pf_opt = |c| get_f(c).and_then(|s| s.parse::<f64>().ok());
                let (lolo, lo, hi, hihi) = if let Some(raw_lim) = get_f(c_limits) {
                    let parts: Vec<&str> = raw_lim.split('\\').collect();
                    if parts.len() == 4 {
                        (
                            parse_limit_slot(parts[0]).map(Some),
                            parse_limit_slot(parts[1]).map(Some),
                            parse_limit_slot(parts[2]).map(Some),
                            parse_limit_slot(parts[3]).map(Some),
                        )
                    } else {
                        (None, None, None, None)
                    }
                } else {
                    (None, None, None, None)
                };
                numeric_alarm = Some(NumericAlarmSettings {
                    enabled: Some(true),
                    message: get_f(c_alarm_msg).map(str::to_owned),
                    alarm_type: get_f(c_alarm_type).map(str::to_owned),
                    deadband: pf_opt(c_deadband),
                    lolo,
                    lo,
                    hi,
                    hihi,
                    target: pf_opt(c_target),
                    minor: pf_opt(c_minor).map(Some),
                    major: pf_opt(c_major).map(Some),
                    severity,
                    group: get_f(c_alarm_grp).map(str::to_owned),
                });
            }
        }
        rows.push(CsvVarRow {
            name: name.to_owned(),
            data_type,
            settings,
            extra,
            alarm,
            numeric_alarm,
            indirect,
            indirect_address,
        });
    }
    Ok(ParsedCsv { folders, rows })
}
