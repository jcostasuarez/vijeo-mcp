//! Variable CSV in Vijeo 6.3 Export/Import Variables format (help §6.6.3).
//!
//! Line 1: `'5.1.0, Vijeo-Designer 6.3.0 CSV output`; line 2: the 46 columns; then folders first
//! (`Folder,<dot-separated path>,,,,"",`), followed by one row per variable with 47 fields (the last
//! column ends with a comma). Which columns each type carries and which ones are quoted comes from
//! CSVs exported by Vijeo 6.3 (12,000 rows from real projects): BOOL, integers, REAL, and STRING,
//! internal and external, with and without alarms. Column 10 is `<language> ID` with the language
//! of alarm messages (`1` = L1).

use std::collections::BTreeSet;
use std::io::{Cursor, Read};

use serde::{Deserialize, Serialize};
use vijeo_core::{VariableAlarmSpec, VariableSpec, VijeoError, VijeoResult};

/// Format version written by Vijeo 6.3 on the first line.
const FORMAT_VERSION: &str = "5.1.0";

const COLUMNS: [&str; 46] = [
    "Type",
    "Name",
    "Data Type",
    "Data Source",
    "Dimension",
    "Description",
    "Initial Value",
    "NumofBytes",
    "Data Sharing",
    "Alarm",
    "{lang} ID",
    "Alarm Message",
    "Alarm Type",
    "Trigger Condition",
    "Deadband",
    "Target",
    "LoLo\\Lo\\Hi\\HiHi",
    "Minor",
    "Major",
    "Alarm Group",
    "Severity",
    "Vibration Pattern",
    "Vibration Time",
    "Sound File",
    "Play Mode",
    "Scan Group",
    "Device Address",
    "Bit Number",
    "Data Format",
    "Signed",
    "Data Length",
    "Offset Bit No",
    "Bit Width",
    "InputRange",
    "Min",
    "Max",
    "DataScaling",
    "RawMin",
    "RawMax",
    "ScaledMin",
    "ScaledMax",
    "IndirectEnabled",
    "IndirectAddress",
    "Retentive",
    "LoggingGroup",
    "LogUserOperationsOnVariable",
];

/// Vijeo reserved words (help, Appendix 3 "Reserved Words"): cannot be used as a variable or folder
/// name, case-insensitively. Import Variables halts on the first one
/// (`Import operation halted. Invalid Variable name was found … at line N`) and imports nothing
/// (verified with a folder named `Int`).
const RESERVED: &[&str] = &[
    "abstract", "APPLICATION_BUILD_DATE", "APPLICATION_BUILD_TIME", "array", "assert", "bitfield16", "bitfield32", "blockdint", "blockfloat", "blockint",
    "blockinteger", "blockudint", "blockuint", "bool", "boolean", "bottom", "break", "BUILD_NUM", "byte", "case", "catch", "char", "class", "const",
    "continue", "default", "DEFAULT_GTWY", "dint", "discrete", "DNS_ADDRESS_1", "do", "double", "E", "else", "enum", "extends", "false", "final",
    "finally", "float", "for", "FREE_KBYTE_MAIN", "FREE_KBYTE_OPTIONAL", "FREE_KBYTE_SECONDARY", "goto", "HMI", "HMI_APPLICATION_CHECKSUM", "if",
    "implements", "import", "instanceof", "int", "integer", "interface", "IP_ADDRESS_1", "IP_ADDRESS_2", "left", "long", "MAC_ADDRESS_1",
    "MAC_ADDRESS_2", "Math", "native", "new", "null", "package", "PI", "private", "PROEVIEW", "PROJECT_NAME", "protected", "public", "read", "real",
    "RecipeControl", "return", "right", "short", "Sound", "static", "STATION_NUMBER", "strictfp", "string", "StringBuffer", "structure",
    "SUBNET_MASK", "super", "switch", "synchronized", "Sys", "TARGET_NAME", "TARGET_TYPE", "this", "throw", "throws", "top", "TOTAL_DRAM_USAGE",
    "transient", "true", "try", "udint", "uint", "VERSION_NUM", "void", "volatile", "WEBGATE", "while", "write",
];

const DATA_TYPES: [&str; 8] = ["BOOL", "INT", "UINT", "DINT", "UDINT", "Integer", "REAL", "STRING"];

/// Columns (index into [`COLUMNS`]).
pub(crate) mod col {
    pub const TYPE: usize = 0;
    pub const NAME: usize = 1;
    pub const DATA_TYPE: usize = 2;
    pub const SOURCE: usize = 3;
    pub const DIMENSION: usize = 4;
    pub const DESCRIPTION: usize = 5;
    pub const INITIAL: usize = 6;
    pub const BYTES: usize = 7;
    pub const SHARING: usize = 8;
    pub const ALARM: usize = 9;
    pub const LANG: usize = 10;
    pub const ALARM_MESSAGE: usize = 11;
    pub const ALARM_TYPE: usize = 12;
    pub const TRIGGER: usize = 13;
    pub const DEADBAND: usize = 14;
    pub const TARGET: usize = 15;
    pub const LIMITS: usize = 16;
    pub const MINOR: usize = 17;
    pub const MAJOR: usize = 18;
    pub const ALARM_GROUP: usize = 19;
    pub const SEVERITY: usize = 20;
    pub const VIBRATION: usize = 21;
    pub const SOUND: usize = 23;
    pub const PLAY_MODE: usize = 24;
    pub const SCAN_GROUP: usize = 25;
    pub const ADDRESS: usize = 26;
    pub const BIT: usize = 27;
    pub const FORMAT: usize = 28;
    pub const SIGNED: usize = 29;
    pub const LENGTH: usize = 30;
    pub const INPUT_RANGE: usize = 33;
    pub const MIN: usize = 34;
    pub const MAX: usize = 35;
    pub const SCALING: usize = 36;
    pub const RAW_MIN: usize = 37;
    pub const RAW_MAX: usize = 38;
    pub const SCALED_MIN: usize = 39;
    pub const SCALED_MAX: usize = 40;
    pub const INDIRECT: usize = 41;
    pub const INDIRECT_ADDRESS: usize = 42;
    pub const RETENTIVE: usize = 43;
    pub const LOGGING_GROUP: usize = 44;
    pub const LOG_USER_OPS: usize = 45;
}

pub(crate) const NUM_COLUMNS: usize = COLUMNS.len();

pub(crate) fn csv_header_lines(language: &str, vijeo_version: &str) -> String {
    let header: Vec<String> = COLUMNS.iter().map(|c| c.replace("{lang}", language.trim())).collect();
    format!("'{FORMAT_VERSION}, Vijeo-Designer {vijeo_version} CSV output\r\n{}\r\n", header.join(","))
}

pub(crate) fn quote_csv_field(s: &str) -> String {
    quote(s)
}

fn default_true() -> bool {
    true
}

/// Filter and formatting options for [`export_variables_csv`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvExportFilter {
    /// Target display name, storage name (`Target1`), or 0-based index (defaults to target 0).
    #[serde(default)]
    pub target: Option<String>,
    /// Restrict to variables inside this folder and its subfolders (case-insensitive, e.g. `"MyController.Energy"`).
    #[serde(default)]
    pub folder: Option<String>,
    /// Restrict by data source: `"Internal"` or `"External"` (case-insensitive).
    #[serde(default)]
    pub source: Option<String>,
    /// Restrict to External variables belonging to this equipment or scan group name (case-insensitive).
    #[serde(default)]
    pub equipment: Option<String>,
    /// Restrict to variables whose full name starts with this prefix (case-insensitive).
    #[serde(default)]
    pub prefix: Option<String>,
    /// Language label for column 11 (`"{lang} ID"`); defaults to the target's first language or `"Language1"`.
    #[serde(default)]
    pub language: Option<String>,
    /// Include system variables (`_CurPanelID`, etc.); default `false`.
    #[serde(default)]
    pub include_system: bool,
    /// Include indirect variables; default `true`.
    #[serde(default = "default_true")]
    pub include_indirect: bool,
    /// Vijeo version string emitted on line 1 (default `"6.3.0"`).
    #[serde(default)]
    pub vijeo_version: Option<String>,
}

impl Default for CsvExportFilter {
    fn default() -> Self {
        Self {
            target: None,
            folder: None,
            source: None,
            equipment: None,
            prefix: None,
            language: None,
            include_system: false,
            include_indirect: true,
            vijeo_version: None,
        }
    }
}

/// Result returned by [`export_variables_csv`] and [`crate::tagdb::TagDb::export_csv`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvExportResult {
    /// Complete CRLF-delimited Vijeo-Designer 6.3 CSV text.
    pub csv_text: String,
    /// Target name exported.
    pub target: String,
    /// Language name used in the `{lang} ID` header column.
    pub language: String,
    /// Folders emitted as `Folder,...` rows (parent before child).
    pub folders: Vec<String>,
    /// Number of variable rows emitted.
    pub variable_count: usize,
    /// Variables skipped (e.g. non-scalar structure instances).
    pub skipped: Vec<String>,
}

/// Opens a `.vdz` (ZIP containing `<Project>.SwxCF`) or raw `.SwxCF` OLE compound file from raw bytes.
fn open_cfb_from_bytes(bytes: &[u8]) -> VijeoResult<cfb::CompoundFile<Cursor<Vec<u8>>>> {
    // OLE Compound File magic header: D0 CF 11 E0 A1 B1 1A E1
    if bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) {
        return cfb::CompoundFile::open(Cursor::new(bytes.to_vec()))
            .map_err(|e| VijeoError::Internal(format!("invalid .SwxCF OLE compound file: {e}")));
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| VijeoError::invalid("vdz_bytes", format!("not a valid .vdz archive: {e}")))?;
    let name = zip
        .file_names()
        .find(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf"))
        .map(str::to_owned)
        .ok_or_else(|| VijeoError::invalid("vdz_bytes", "archive does not contain any .SwxCF file"))?;
    let mut buf = Vec::new();
    zip.by_name(&name)
        .and_then(|mut f| f.read_to_end(&mut buf).map_err(Into::into))
        .map_err(|e| VijeoError::Internal(format!("failed to read {name} from .vdz: {e}")))?;
    cfb::CompoundFile::open(Cursor::new(buf))
        .map_err(|e| VijeoError::Internal(format!("{name} is not a valid OLE compound file: {e}")))
}

/// Exports variables directly from `.vdz` (or raw `.SwxCF`) bytes to Vijeo-Designer 6.3 compatible CSV.
///
/// The emitted CSV matches the format accepted by Vijeo-Designer 6.3 Import Variables and
/// `TagDb::import_csv` (`vdz_variable_import_csv`) so export → edit → import round-trips cleanly.
pub fn export_variables_csv(vdz_bytes: &[u8], filter: &CsvExportFilter) -> VijeoResult<CsvExportResult> {
    let mut cfb = open_cfb_from_bytes(vdz_bytes)?;
    let targets = crate::swx::read_targets(&mut cfb, None);
    let tagdb_bytes = crate::swx::stream(&mut cfb, "/Services/TagDatabase")
        .ok_or_else(|| VijeoError::Internal("project does not contain /Services/TagDatabase".into()))?;
    let ns_bytes = crate::swx::stream(&mut cfb, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("project does not contain /Services/NameServer".into()))?;
    let mut db = crate::tagdb::TagDb::parse(tagdb_bytes, ns_bytes)?;

    // Resolve target index and display name.
    let (target_idx, target_name) = if let Some(req_target) = filter.target.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((idx, t)) = targets
            .iter()
            .enumerate()
            .find(|(_, t)| t.name.eq_ignore_ascii_case(req_target) || t.storage.eq_ignore_ascii_case(req_target))
        {
            (idx, t.name.clone())
        } else if let Ok(idx) = req_target.parse::<usize>() {
            if idx >= db.targets {
                return Err(VijeoError::invalid(
                    "target",
                    format!("target index {idx} out of range (project has {} target(s))", db.targets),
                ));
            }
            let name = targets.get(idx).map(|t| t.name.clone()).unwrap_or_else(|| format!("Target{}", idx + 1));
            (idx, name)
        } else {
            let avail: Vec<&str> = targets.iter().map(|t| t.name.as_str()).collect();
            return Err(VijeoError::invalid(
                "target",
                format!("target '{req_target}' not found (available: {})", avail.join(", ")),
            ));
        }
    } else {
        let name = targets.first().map(|t| t.name.clone()).unwrap_or_else(|| "Target1".into());
        (0, name)
    };

    if target_idx >= db.targets {
        return Err(VijeoError::invalid(
            "target",
            format!("target index {target_idx} out of range in TagDatabase ({} target(s))", db.targets),
        ));
    }
    if target_idx != db.active {
        db.select(target_idx)?;
    }

    // Load target alarm messages & default language from LangManagerData.
    let mut detected_lang: Option<String> = None;
    if let Some((_, Ok(lang_table))) = crate::langdb::load(&mut cfb, target_idx) {
        db.messages = lang_table.texts();
        detected_lang = lang_table.language_names().first().map(|s| (*s).to_owned());
    }
    let language = filter
        .language
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(detected_lang)
        .unwrap_or_else(|| "Language1".into());

    // Resolve equipment filter to matching scan group names (combining IO Manager config + TagDatabase 4010).
    let equipment_scan_groups: Option<Vec<String>> = filter
        .equipment
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|eq| {
            let mut sgs = Vec::new();
            sgs.push(eq.to_owned());
            if let Some(t) = targets.get(target_idx) {
                for drv in &t.drivers {
                    for dev in &drv.equipment {
                        if dev.name.eq_ignore_ascii_case(eq) {
                            sgs.push(dev.name.clone());
                            for sg in &dev.scan_groups {
                                if !sg.is_empty() {
                                    sgs.push(sg.clone());
                                    sgs.push(format!("{}.{sg}", dev.name));
                                }
                            }
                        } else if dev.scan_groups.iter().any(|sg| sg.eq_ignore_ascii_case(eq)) {
                            sgs.push(dev.name.clone());
                            sgs.push(format!("{}.{eq}", dev.name));
                        }
                    }
                }
            }
            sgs
        });

    db.export_csv_with_scan_groups(&target_name, &language, filter, equipment_scan_groups.as_deref())
        .map_err(|e| VijeoError::invalid("filter", e))
}

/// A validated CSV row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub data_type: &'static str,
    pub external: bool,
    pub scan_group: Option<String>,
    fields: Vec<String>,
}

/// Complete CSV (CRLF-delimited text) and what was written.
pub struct Csv {
    pub text: String,
    pub folders: Vec<String>,
    pub rows: Vec<Row>,
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn bad(field: String, why: impl Into<String>) -> VijeoError {
    VijeoError::invalid(field, why)
}

fn is_integer(t: &str) -> bool {
    matches!(t, "INT" | "UINT" | "DINT" | "UDINT" | "Integer")
}

fn check_name(field: &str, name: &str) -> VijeoResult<()> {
    if name.is_empty() || name.len() > 255 {
        return Err(bad(field.into(), "name cannot be empty"));
    }
    for seg in name.split('.') {
        let mut chars = seg.chars();
        let ok_start = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
        if !ok_start || !seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(bad(field.into(), format!("'{name}': each segment must start with a letter or `_` and contain only ASCII letters, digits, and `_` (folders are separated by dots)")));
        }
        if let Some(r) = RESERVED.iter().find(|r| r.eq_ignore_ascii_case(seg)) {
            return Err(bad(field.into(), format!("'{name}': '{seg}' is a Vijeo reserved word ({r}) and cannot be used as a variable or folder name")));
        }
    }
    Ok(())
}

/// Initial value formatted as Vijeo expects for the type (`Off`/`On`, number, text).
fn initial_value(field: &str, t: &str, v: Option<&str>) -> VijeoResult<String> {
    let Some(v) = v.map(str::trim) else {
        return Ok(match t {
            "BOOL" => "Off",
            "STRING" => "",
            _ => "0",
        }
        .to_owned());
    };
    let range = |lo: i64, hi: i64| -> VijeoResult<String> {
        match v.parse::<i64>() {
            Ok(n) if (lo..=hi).contains(&n) => Ok(n.to_string()),
            _ => Err(bad(field.into(), format!("'{v}' is not a valid {t} integer ({lo} to {hi})"))),
        }
    };
    match t {
        "BOOL" => match v.to_ascii_lowercase().as_str() {
            "on" | "1" | "true" => Ok("On".into()),
            "off" | "0" | "false" => Ok("Off".into()),
            _ => Err(bad(field.into(), format!("'{v}': a BOOL initial value must be On or Off"))),
        },
        "INT" => range(i16::MIN as i64, i16::MAX as i64),
        "UINT" => range(0, u16::MAX as i64),
        "DINT" | "Integer" => range(i32::MIN as i64, i32::MAX as i64),
        "UDINT" => range(0, u32::MAX as i64),
        "REAL" => match v.parse::<f32>() {
            // Vijeo only accepts a dot as the decimal separator.
            Ok(x) if x.is_finite() && !v.contains(',') => Ok(v.to_owned()),
            _ => Err(bad(field.into(), format!("'{v}' is not a valid REAL (use a decimal point)"))),
        },
        _ => Ok(v.to_owned()),
    }
}

fn alarm_fields(i: usize, f: &mut [String], t: &str, a: &VariableAlarmSpec) -> VijeoResult<()> {
    let field = |s: &str| format!("variables[{i}].alarm.{s}");
    if t != "BOOL" {
        return Err(bad(field("message"), "only BOOL alarms are generated (numeric limit alarms are not verified)"));
    }
    if a.message.trim().is_empty() || a.message.chars().count() > 160 {
        return Err(bad(field("message"), "alarm message cannot be empty and must be at most 160 characters"));
    }
    let trigger = match a.trigger.as_deref().map(|s| s.trim().to_ascii_lowercase()) {
        None => "when high",
        Some(s) if s == "when high" || s == "high" => "when high",
        Some(s) if s == "when low" || s == "low" => "when low",
        Some(s) => return Err(bad(field("trigger"), format!("'{s}': use when high or when low"))),
    };
    let severity = a.severity.unwrap_or(1);
    if !(1..=999).contains(&severity) {
        return Err(bad(field("severity"), "must be between 1 and 999"));
    }
    f[col::ALARM] = "Enable".into();
    f[col::ALARM_MESSAGE] = quote(a.message.trim());
    f[col::ALARM_TYPE] = quote("");
    f[col::TRIGGER] = quote(trigger);
    f[col::LIMITS] = quote("_\\_\\_\\_");
    f[col::ALARM_GROUP] = a.group.as_deref().map(str::trim).filter(|g| !g.is_empty()).unwrap_or("None").to_owned();
    f[col::SEVERITY] = severity.to_string();
    for c in [col::VIBRATION, col::SOUND, col::PLAY_MODE] {
        f[c] = quote("");
    }
    Ok(())
}

/// Validates a variable and builds its CSV row.
pub fn row(i: usize, v: &VariableSpec) -> VijeoResult<Row> {
    let field = |s: &str| format!("variables[{i}].{s}");
    let name = v.name.trim();
    check_name(&field("name"), name)?;
    let t = DATA_TYPES
        .iter()
        .find(|t| t.eq_ignore_ascii_case(v.data_type.trim()))
        .copied()
        .ok_or_else(|| bad(field("data_type"), format!("'{}': supported types are {}", v.data_type, DATA_TYPES.join(", "))))?;
    let external = match v.source.as_deref().map(|s| s.trim().to_ascii_lowercase()) {
        None => v.address.is_some(),
        Some(s) if s == "external" => true,
        Some(s) if s == "internal" => false,
        Some(s) => return Err(bad(field("source"), format!("'{s}': must be Internal or External"))),
    };
    let mut f = vec![String::new(); COLUMNS.len() + 1];
    f[col::TYPE] = "Variable".into();
    f[col::NAME] = name.to_owned();
    f[col::DATA_TYPE] = t.into();
    f[col::SOURCE] = if external { "External" } else { "Internal" }.into();
    f[col::DIMENSION] = "0".into();
    let desc = v.description.as_deref().unwrap_or("").trim();
    if desc.chars().count() > 256 {
        return Err(bad(field("description"), "at most 256 characters"));
    }
    f[col::DESCRIPTION] = quote(desc);
    f[col::SHARING] = match v.sharing.as_deref().map(|s| s.trim().to_ascii_lowercase().replace(['_', '-'], " ")) {
        None => "None".into(),
        Some(s) if s == "none" => "None".into(),
        Some(s) if s == "read only" || s == "readonly" => "Read Only".into(),
        Some(s) => return Err(bad(field("sharing"), format!("'{s}': must be None or Read Only"))),
    };
    // STRING variables do not have the Alarm column populated.
    f[col::ALARM] = if t == "STRING" { String::new() } else { "Disable".into() };
    f[col::LANG] = "1".into();
    if t == "STRING" {
        let n = v.string_length.unwrap_or(20);
        if !(2..=100).contains(&n) || !n.is_multiple_of(2) {
            return Err(bad(field("string_length"), "must be an even number from 2 to 100"));
        }
        f[col::BYTES] = n.to_string();
    } else if v.string_length.is_some() {
        return Err(bad(field("string_length"), "only valid for STRING"));
    }
    if let Some(a) = &v.alarm {
        alarm_fields(i, &mut f, t, a)?;
    }
    let numeric = is_integer(t) || t == "REAL";
    if numeric {
        f[col::INPUT_RANGE] = "Disable".into();
    }
    if external {
        if v.initial_value.is_some() || v.retentive {
            return Err(bad(field("initial_value"), "initial_value and retentive are only valid for Internal variables"));
        }
        let sg = v.scan_group.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| bad(field("scan_group"), "an External variable requires scan_group"))?;
        let addr = v.address.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| bad(field("address"), "an External variable requires address"))?;
        f[col::SCAN_GROUP] = sg.to_owned();
        f[col::ADDRESS] = quote(addr);
        if let Some(b) = v.bit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if t != "BOOL" {
                return Err(bad(field("bit"), "only valid for BOOL"));
            }
            f[col::BIT] = b.to_owned();
        }
        if is_integer(t) {
            let signed = v.signed.unwrap_or(matches!(t, "INT" | "DINT"));
            let bits = v.data_length.unwrap_or(if matches!(t, "DINT" | "UDINT") { 32 } else { 16 });
            if bits != 16 && bits != 32 {
                return Err(bad(field("data_length"), "must be 16 or 32"));
            }
            f[col::FORMAT] = "BIN".into();
            f[col::SIGNED] = if signed { "2sComplement" } else { "Unsigned" }.into();
            f[col::LENGTH] = format!("{bits}Bits");
        } else if v.signed.is_some() || v.data_length.is_some() {
            return Err(bad(field("signed"), "signed and data_length are only valid for integer types"));
        }
        if numeric {
            f[col::SCALING] = "Disable".into();
        }
        f[col::INDIRECT] = "Disable".into();
    } else {
        if v.address.is_some() || v.scan_group.is_some() || v.bit.is_some() {
            return Err(bad(field("address"), "address, scan_group, and bit are only valid for External variables"));
        }
        if v.signed.is_some() || v.data_length.is_some() {
            return Err(bad(field("signed"), "signed and data_length are only valid for External variables"));
        }
        f[col::INITIAL] = quote(&initial_value(&field("initial_value"), t, v.initial_value.as_deref())?);
        f[col::RETENTIVE] = if v.retentive { "Enable" } else { "Disable" }.into();
    }
    f[col::LOG_USER_OPS] = "Disable".into();
    Ok(Row { name: name.to_owned(), data_type: t, external, scan_group: external.then(|| f[col::SCAN_GROUP].clone()), fields: f })
}

/// Validates all variables and builds the CSV. `vijeo_version` is used in the header line (`6.3.0`).
pub fn build(vars: &[VariableSpec], language: &str, vijeo_version: &str) -> VijeoResult<Csv> {
    if vars.is_empty() {
        return Err(VijeoError::invalid("variables", "no variables provided"));
    }
    if language.trim().is_empty() || language.contains([',', '"', '\r', '\n']) {
        return Err(VijeoError::invalid("language", "language name is empty or contains commas, quotes, or newlines"));
    }
    let rows: Vec<Row> = vars.iter().enumerate().map(|(i, v)| row(i, v)).collect::<VijeoResult<_>>()?;
    let mut seen = BTreeSet::new();
    let mut folders: Vec<String> = Vec::new();
    for r in &rows {
        if !seen.insert(r.name.to_ascii_lowercase()) {
            return Err(VijeoError::invalid("variables", format!("'{}' is duplicated (Vijeo variable names are case-insensitive)", r.name)));
        }
        let parts: Vec<&str> = r.name.split('.').collect();
        for k in 1..parts.len() {
            let folder = parts[..k].join(".");
            if !folders.iter().any(|f| f.eq_ignore_ascii_case(&folder)) {
                folders.push(folder);
            }
        }
    }
    if let Some(r) = rows.iter().find(|r| folders.iter().any(|f| f.eq_ignore_ascii_case(&r.name))) {
        return Err(VijeoError::invalid("variables", format!("'{}' is both a variable and a folder", r.name)));
    }
    let header: Vec<String> = COLUMNS.iter().map(|c| c.replace("{lang}", language.trim())).collect();
    let mut text = format!("'{FORMAT_VERSION}, Vijeo-Designer {vijeo_version} CSV output\r\n{}\r\n", header.join(","));
    for f in &folders {
        text.push_str(&format!("Folder,{f},,,,\"\",\r\n"));
    }
    for r in &rows {
        text.push_str(&r.fields.join(","));
        text.push_str("\r\n");
    }
    Ok(Csv { text, folders, rows })
}

/// File bytes: UTF-16 LE with BOM, or the system OEM code page (returning whether any characters were lossy).
pub fn encode(text: &str, unicode: bool) -> (Vec<u8>, bool) {
    if unicode {
        let mut b = vec![0xFF, 0xFE];
        b.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        (b, false)
    } else {
        to_oem(text)
    }
}

/// Converts `s` to the system OEM code page (on Windows via `kernel32::WideCharToMultiByte`,
/// without depending on the `windows` crate; on other platforms uses ASCII with `?` for non-ASCII characters).
#[cfg(windows)]
fn to_oem(s: &str) -> (Vec<u8>, bool) {
    const CP_OEMCP: u32 = 1;
    const WC_NO_BEST_FIT_CHARS: u32 = 0x0000_0400;

    #[link(name = "kernel32")]
    extern "system" {
        fn WideCharToMultiByte(
            code_page: u32,
            flags: u32,
            wide_str: *const u16,
            wide_len: i32,
            multi_byte_str: *mut u8,
            multi_byte_len: i32,
            default_char: *const u8,
            used_default_char: *mut i32,
        ) -> i32;
    }

    let wide: Vec<u16> = s.encode_utf16().collect();
    if wide.is_empty() {
        return (Vec::new(), false);
    }
    let mut lossy: i32 = 0;
    let n = unsafe {
        WideCharToMultiByte(
            CP_OEMCP,
            WC_NO_BEST_FIT_CHARS,
            wide.as_ptr(),
            wide.len() as i32,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            &mut lossy,
        )
    };
    let mut out = vec![0u8; n.max(0) as usize];
    let n = unsafe {
        WideCharToMultiByte(
            CP_OEMCP,
            WC_NO_BEST_FIT_CHARS,
            wide.as_ptr(),
            wide.len() as i32,
            out.as_mut_ptr(),
            out.len() as i32,
            std::ptr::null(),
            &mut lossy,
        )
    };
    out.truncate(n.max(0) as usize);
    (out, lossy != 0)
}

#[cfg(not(windows))]
fn to_oem(s: &str) -> (Vec<u8>, bool) {
    let mut out = Vec::with_capacity(s.len());
    let mut lossy = false;
    for ch in s.chars() {
        if ch.is_ascii() {
            out.push(ch as u8);
        } else {
            out.push(b'?');
            lossy = true;
        }
    }
    (out, lossy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str, t: &str) -> VariableSpec {
        serde_json::from_value(serde_json::json!({ "name": name, "data_type": t })).unwrap()
    }

    fn line(v: VariableSpec) -> String {
        row(0, &v).unwrap().fields.join(",")
    }

    /// Rows exported by Vijeo 6.3 (user's Tags-*.CSV), with language "Idioma1".
    #[test]
    fn rows_match_vijeo_export() {
        let mut v = spec("QE1", "BOOL");
        v.scan_group = Some("EquipoModbus01".into());
        v.address = Some("%MW610".into());
        v.bit = Some("X3".into());
        assert_eq!(line(v), r#"Variable,QE1,BOOL,External,0,"",,,None,Disable,1,,,,,,,,,,,,,,,EquipoModbus01,"%MW610",X3,,,,,,,,,,,,,,Disable,,,,Disable,"#);

        let mut v = spec("sde_qb2", "BOOL");
        v.scan_group = Some("EquipoModbus01".into());
        v.address = Some("%MW612".into());
        v.bit = Some("X1".into());
        v.alarm = Some(VariableAlarmSpec { message: "/SET PRINCIPAL: DISPARO/".into(), trigger: None, group: Some("GrupoDeAlarmas1".into()), severity: None });
        assert_eq!(
            line(v),
            r#"Variable,sde_qb2,BOOL,External,0,"",,,None,Enable,1,"/SET PRINCIPAL: DISPARO/","","when high",,,"_\_\_\_",,,GrupoDeAlarmas1,1,"",,"","",EquipoModbus01,"%MW612",X1,,,,,,,,,,,,,,Disable,,,,Disable,"#
        );

        let mut v = spec("SET1_C1E1_PAT", "int");
        v.scan_group = Some("PLC_MT".into());
        v.address = Some("%MW4001".into());
        assert_eq!(line(v), r#"Variable,SET1_C1E1_PAT,INT,External,0,"",,,None,Disable,1,,,,,,,,,,,,,,,PLC_MT,"%MW4001",,BIN,2sComplement,16Bits,,,Disable,,,Disable,,,,,Disable,,,,Disable,"#);

        let mut v = spec("ZONA_PM1.UDINT01", "UDINT");
        v.scan_group = Some("TPLCN".into());
        v.address = Some("%MW1800".into());
        assert_eq!(line(v), r#"Variable,ZONA_PM1.UDINT01,UDINT,External,0,"",,,None,Disable,1,,,,,,,,,,,,,,,TPLCN,"%MW1800",,BIN,Unsigned,32Bits,,,Disable,,,Disable,,,,,Disable,,,,Disable,"#);

        let mut v = spec("N2R_GW_SLP_Temperatura", "REAL");
        v.description = Some("Gateway SLP - Lectura de Sensor de Temperatura".into());
        v.scan_group = Some("PLC_MT".into());
        v.address = Some("%MW6200".into());
        assert_eq!(
            line(v),
            r#"Variable,N2R_GW_SLP_Temperatura,REAL,External,0,"Gateway SLP - Lectura de Sensor de Temperatura",,,None,Disable,1,,,,,,,,,,,,,,,PLC_MT,"%MW6200",,,,,,,Disable,,,Disable,,,,,Disable,,,,Disable,"#
        );

        let mut v = spec("ZONA_UPS1.TIPO_EQUIP", "STRING");
        v.string_length = Some(10);
        v.scan_group = Some("TPLCN".into());
        v.address = Some("%MW1198".into());
        assert_eq!(line(v), r#"Variable,ZONA_UPS1.TIPO_EQUIP,STRING,External,0,"",,10,None,,1,,,,,,,,,,,,,,,TPLCN,"%MW1198",,,,,,,,,,,,,,,Disable,,,,Disable,"#);

        let mut v = spec("Osc_0_6s", "BOOL");
        v.description = Some("oscilador de 1 seg. interno".into());
        assert_eq!(line(v), r#"Variable,Osc_0_6s,BOOL,Internal,0,"oscilador de 1 seg. interno","Off",,None,Disable,1,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,Disable,,Disable,"#);

        let mut v = spec("Anim_3_estados", "INT");
        v.description = Some("palabra de 3 estados".into());
        assert_eq!(line(v), r#"Variable,Anim_3_estados,INT,Internal,0,"palabra de 3 estados","0",,None,Disable,1,,,,,,,,,,,,,,,,,,,,,,,Disable,,,,,,,,,,Disable,,Disable,"#);

        let mut v = spec("G45", "Integer");
        v.initial_value = Some("45".into());
        v.retentive = true;
        assert_eq!(line(v), r#"Variable,G45,Integer,Internal,0,"","45",,None,Disable,1,,,,,,,,,,,,,,,,,,,,,,,Disable,,,,,,,,,,Enable,,Disable,"#);

        let mut v = spec("ZONA_Generales.Paros_Emergencia.Paro_Emerg_Planta", "BOOL");
        v.description = Some("Paro de emergencia Planta".into());
        v.sharing = Some("read only".into());
        v.alarm = Some(VariableAlarmSpec { message: "Paro de emergencia Planta".into(), trigger: Some("When High".into()), group: None, severity: Some(1) });
        assert_eq!(
            line(v),
            r#"Variable,ZONA_Generales.Paros_Emergencia.Paro_Emerg_Planta,BOOL,Internal,0,"Paro de emergencia Planta","Off",,Read Only,Enable,1,"Paro de emergencia Planta","","when high",,,"_\_\_\_",,,None,1,"",,"","",,,,,,,,,,,,,,,,,,,Disable,,Disable,"#
        );
    }

    #[test]
    fn every_row_has_47_fields() {
        for t in DATA_TYPES {
            let v = spec("X", t);
            assert_eq!(row(0, &v).unwrap().fields.len(), 47);
        }
    }

    #[test]
    fn builds_file_with_folders_first() {
        let mut a = spec("Planta.Linea1.Marcha", "BOOL");
        a.scan_group = Some("PLC".into());
        a.address = Some("%M1".into());
        let csv = build(&[spec("Contador", "INT"), a, spec("Planta.Total", "DINT")], "Español", "6.3.0").unwrap();
        let lines: Vec<&str> = csv.text.split("\r\n").collect();
        assert_eq!(lines[0], "'5.1.0, Vijeo-Designer 6.3.0 CSV output");
        assert!(lines[1].starts_with("Type,Name,Data Type,Data Source,Dimension,Description,Initial Value,NumofBytes,Data Sharing,Alarm,Español ID,Alarm Message,"));
        assert!(lines[1].ends_with(",IndirectEnabled,IndirectAddress,Retentive,LoggingGroup,LogUserOperationsOnVariable"));
        assert_eq!(&lines[2..4], ["Folder,Planta,,,,\"\",", "Folder,Planta.Linea1,,,,\"\","]);
        assert!(lines[4].starts_with("Variable,Contador,INT,Internal"));
        assert_eq!(csv.rows.len(), 3);
        assert_eq!(*lines.last().unwrap(), "");
    }

    #[test]
    fn rejects_what_vijeo_would_not_import() {
        let ext = |t: &str| {
            let mut v = spec("V", t);
            v.scan_group = Some("PLC".into());
            v.address = Some("%MW1".into());
            v
        };
        assert!(row(0, &spec("1abc", "BOOL")).is_err());
        assert!(row(0, &spec("año", "BOOL")).is_err());
        assert!(row(0, &spec("a..b", "BOOL")).is_err());
        assert!(row(0, &spec("Planta.Int.Consigna", "INT")).is_err(), "folder with reserved word");
        assert!(row(0, &spec("Top", "BOOL")).is_err());
        assert!(row(0, &spec("E", "REAL")).is_err());
        assert!(row(0, &spec("Interno.Topes", "INT")).is_ok());
        assert!(row(0, &spec("V", "WORD")).is_err());
        let mut v = spec("V", "INT");
        v.initial_value = Some("40000".into());
        assert!(row(0, &v).is_err());
        let mut v = spec("V", "REAL");
        v.initial_value = Some("0,5".into());
        assert!(row(0, &v).is_err());
        let mut v = spec("V", "STRING");
        v.string_length = Some(7);
        assert!(row(0, &v).is_err());
        let mut v = ext("INT");
        v.alarm = Some(VariableAlarmSpec { message: "x".into(), trigger: None, group: None, severity: None });
        assert!(row(0, &v).is_err(), "alarm on an INT");
        let mut v = ext("BOOL");
        v.scan_group = None;
        assert!(row(0, &v).is_err(), "External without scan_group");
        let mut v = ext("BOOL");
        v.initial_value = Some("On".into());
        assert!(row(0, &v).is_err(), "initial value on External");
        let mut v = spec("V", "INT");
        v.source = Some("External".into());
        assert!(row(0, &v).is_err(), "External without address");
        assert!(build(&[spec("A", "INT"), spec("a", "BOOL")], "L", "6.3.0").is_err(), "duplicate");
        assert!(build(&[spec("A", "INT"), spec("A.B", "BOOL")], "L", "6.3.0").is_err(), "variable and folder");
        assert!(build(&[], "L", "6.3.0").is_err());
    }

    #[test]
    fn source_defaults_to_external_with_address() {
        let mut v = spec("V", "UINT");
        v.address = Some("%MW3".into());
        v.scan_group = Some("PLC".into());
        let r = row(0, &v).unwrap();
        assert!(r.external);
        assert_eq!(r.fields[col::SIGNED], "Unsigned");
        let mut v = spec("Q", "BOOL");
        v.description = Some("dice \"hola\"".into());
        assert_eq!(row(0, &v).unwrap().fields[col::DESCRIPTION], "\"dice \"\"hola\"\"\"");
    }

    #[test]
    fn unicode_has_bom() {
        let (b, lossy) = encode("Añ", true);
        assert!(!lossy);
        assert_eq!(b, [0xFF, 0xFE, b'A', 0, 0xF1, 0]);
    }

    #[test]
    fn export_variables_csv_filters_on_modbus_corpus() {
        let p = std::path::Path::new(
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz",
        );
        if !p.is_file() {
            return;
        }
        let vdz_bytes = std::fs::read(p).unwrap();

        // 1. Default export (all non-system variables).
        let all = export_variables_csv(&vdz_bytes, &CsvExportFilter::default()).unwrap();
        assert_eq!(all.variable_count, 183);
        let lines: Vec<&str> = all.csv_text.split("\r\n").collect();
        assert!(lines[0].starts_with("'5.1.0, Vijeo-Designer 6.3.0 CSV output"));
        assert!(lines[1].starts_with("Type,Name,Data Type,Data Source,"));
        // Every Variable row has 47 comma-separated fields (counting outside quotes).
        assert!(all.csv_text.contains("Variable,MyController.Energy.reTotalEnergy,REAL,External,"));
        assert!(all.csv_text.contains("Variable,wRefComErrorCode,UINT,Internal,"));
        assert!(all.csv_text.contains("\"MyController.%s.wComErrorCode\""));

        // 2. Folder filter.
        let energy = export_variables_csv(
            &vdz_bytes,
            &CsvExportFilter { folder: Some("MyController.Energy".into()), ..Default::default() },
        )
        .unwrap();
        assert!(energy.variable_count > 0 && energy.variable_count < all.variable_count);
        for l in energy.csv_text.lines().filter(|l| l.starts_with("Variable,")) {
            let name = l.split(',').nth(1).unwrap();
            assert!(name.to_ascii_lowercase().starts_with("mycontroller.energy."), "unexpected var: {name}");
        }

        // 3. Source filter (Internal + External == All).
        let internal = export_variables_csv(
            &vdz_bytes,
            &CsvExportFilter { source: Some("Internal".into()), ..Default::default() },
        )
        .unwrap();
        let external = export_variables_csv(
            &vdz_bytes,
            &CsvExportFilter { source: Some("External".into()), ..Default::default() },
        )
        .unwrap();
        assert_eq!(internal.variable_count + external.variable_count, all.variable_count);

        // 4. Equipment filter.
        let eq = export_variables_csv(
            &vdz_bytes,
            &CsvExportFilter { equipment: Some("M221_Controller".into()), ..Default::default() },
        )
        .unwrap();
        assert_eq!(eq.variable_count, external.variable_count);

        // 5. Prefix filter.
        let pre = export_variables_csv(
            &vdz_bytes,
            &CsvExportFilter { prefix: Some("MyController.Energy.iTime".into()), ..Default::default() },
        )
        .unwrap();
        assert_eq!(pre.variable_count, 3);

        // 6. Invalid source rejected.
        assert!(export_variables_csv(
            &vdz_bytes,
            &CsvExportFilter { source: Some("Bogus".into()), ..Default::default() },
        )
        .is_err());
    }

    #[test]
    fn export_edit_import_round_trip_with_alarms_and_retype() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus/McpAlarmas.vdz");
        if !p.is_file() {
            return;
        }
        let vdz_bytes = std::fs::read(&p).unwrap();
        let exported = export_variables_csv(&vdz_bytes, &CsvExportFilter::default()).unwrap();
        assert!(exported.variable_count >= 5);
        assert!(exported.csv_text.contains("Variable,AlLow999,BOOL,Internal,"));

        // Edit the exported CSV: change SinAlarma's type from BOOL -> DINT and description, and edit AlHigh's alarm message.
        let edited_csv = exported
            .csv_text
            .replace(
                "Variable,SinAlarma,BOOL,Internal,0,\"\",\"Off\"",
                "Variable,SinAlarma,DINT,Internal,0,\"Edited via CSV\",\"42\"",
            )
            .replace("Alarma por alto", "Alarma editada CSV");

        // Import back into TagDb with replace_existing = true.
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let mut db = crate::tagdb::TagDb::parse(
            crate::swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            crate::swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .unwrap();
        let mut lang = crate::langdb::load(&mut cfb, 0).unwrap().1.unwrap();
        let orig_sin_id = db.find_var("SinAlarma").unwrap().id;

        let rep = db
            .import_csv(
                &edited_csv,
                Some(&mut lang),
                &crate::tagdb::CsvImportOptions { replace_existing: true, dry_run: false },
            )
            .unwrap();
        assert_eq!(rep.updated, exported.variable_count);

        let (b, ns) = db.into_streams();
        let mut again = crate::tagdb::TagDb::parse(b, ns).unwrap();
        again.messages = crate::langdb::LangTable::parse(lang.b).unwrap().texts();
        assert_eq!(again.find_var("SinAlarma").unwrap().id, orig_sin_id, "OID preserved on CSV retype");
        let vars = again.variables("T", false, false);
        let sin = vars.iter().find(|v| v.name == "SinAlarma").unwrap();
        assert_eq!(sin.data_type, "DINT");
        assert_eq!(sin.description.as_deref(), Some("Edited via CSV"));
        assert_eq!(sin.extra.get("InitialValue").map(String::as_str), Some("42"));
        let high = vars.iter().find(|v| v.name == "AlHigh").unwrap();
        assert_eq!(high.extra.get("AlarmMessage").map(String::as_str), Some("Alarma editada CSV"));
    }

    #[test]
    fn export_and_import_numeric_alarms_on_analog_corpus() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus/analogicalarm/analogicalarm.SwxCF");
        if !p.is_file() {
            return;
        }
        let swx_bytes = std::fs::read(&p).unwrap();
        let exported = export_variables_csv(&swx_bytes, &CsvExportFilter::default()).unwrap();
        assert!(exported.csv_text.contains("\"Limit Alarms\""), "csv:\n{}", exported.csv_text);
        assert!(exported.csv_text.contains("\"0\\23\\123\\1241\""), "csv:\n{}", exported.csv_text);

        // Edit REAL01's Hi limit from 123 to 250 and re-import.
        let edited = exported.csv_text.replace("\"0\\23\\123\\1241\"", "\"0\\23\\250\\1241\"");
        let mut cfb = crate::swx::open_swx(&p).unwrap();
        let mut db = crate::tagdb::TagDb::parse(
            crate::swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            crate::swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .unwrap();
        let mut lang = crate::langdb::load(&mut cfb, 0).unwrap().1.unwrap();
        let rep = db
            .import_csv(
                &edited,
                Some(&mut lang),
                &crate::tagdb::CsvImportOptions { replace_existing: true, dry_run: false },
            )
            .unwrap();
        assert!(rep.warnings.is_empty(), "warnings: {:?}", rep.warnings);
        let (b, ns) = db.into_streams();
        let again = crate::tagdb::TagDb::parse(b, ns).unwrap();
        let num = again.alarm_info_by_name("REAL01").unwrap().numeric.unwrap();
        assert_eq!((num.lolo, num.lo, num.hi, num.hihi), (Some(0.0), Some(23.0), Some(250.0), Some(1241.0)));
    }

    #[test]
    fn export_variables_csv_selects_multi_target() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus/McpDosTargets.vdz");
        if !p.is_file() {
            return;
        }
        let vdz_bytes = std::fs::read(&p).unwrap();
        let t0 = export_variables_csv(
            &vdz_bytes,
            &CsvExportFilter { target: Some("Primero".into()), ..Default::default() },
        )
        .unwrap();
        let t1 = export_variables_csv(
            &vdz_bytes,
            &CsvExportFilter { target: Some("Segundo".into()), ..Default::default() },
        )
        .unwrap();
        assert!(t0.csv_text.contains("Variable,UnoRaiz,INT,Internal"));
        assert!(!t0.csv_text.contains("DosRaiz"));
        assert!(t1.csv_text.contains("Variable,DosRaiz,REAL,Internal"));
        assert!(!t1.csv_text.contains("UnoRaiz"));
    }
}
