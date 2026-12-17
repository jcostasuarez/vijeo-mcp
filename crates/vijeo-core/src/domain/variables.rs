use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ProjectId;

/// Distinguishes an omitted field (`None`) from an explicit `null` (`Some(None)`) and a value (`Some(Some(v))`).
fn double_option<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
    Deserialize::deserialize(d).map(Some)
}

/// Text value that may arrive in JSON as a string or a number (`"initial_value": 5`).
fn string_or_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Option::<serde_json::Value>::deserialize(d)? {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s),
        Some(serde_json::Value::Bool(b)) => Some(if b { "1" } else { "0" }.to_owned()),
        Some(v) => Some(v.to_string()),
    })
}

/// Input range (`0x14` enabled, `0x15` min f64, `0x16` max f64) of a numeric variable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InputRangeSpec {
    pub enabled: bool,
    pub min: f64,
    pub max: f64,
}

/// Data scaling (`0x36` enabled, `0x37`..`0x3A` f64) of an external numeric variable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DataScalingSpec {
    pub enabled: bool,
    pub raw_min: f64,
    pub raw_max: f64,
    pub scaled_min: f64,
    pub scaled_max: f64,
}

/// Member of a structured data type (UDT) in `vdz_variable_edit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DataTypeMemberSpec {
    pub name: String,
    pub data_type: String,
    /// Byte length of a `STRING` member (defaults to 20).
    #[serde(default)]
    pub string_bytes: Option<u32>,
}

/// Member rename entry for `VariableEdit::EditDataType`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DataTypeMemberRename {
    pub old_name: String,
    pub new_name: String,
}

/// Member retype entry for `VariableEdit::EditDataType`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DataTypeMemberRetype {
    pub name: String,
    pub data_type: String,
    /// Byte length when retyping to `STRING` (defaults to 20).
    #[serde(default)]
    pub string_bytes: Option<u32>,
}

/// Variable settings in `vdz_variable_edit`. Omitted fields are untouched; an empty string clears the setting.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct VariableSettings {
    /// `Internal` or `External`.
    #[serde(default)]
    pub source: Option<String>,
    /// Scan group (External variables; if the project has only one, that one is used).
    #[serde(default)]
    pub scan_group: Option<String>,
    /// Device address (`%MW10`, `%M3`…; External variables and structure elements).
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Initial value (Internal variables): number, `0`/`1` for BOOL, text for STRING.
    #[serde(default, deserialize_with = "string_or_number")]
    #[schemars(with = "Option<String>")]
    pub initial_value: Option<String>,
    /// Data logging group.
    #[serde(default)]
    pub logging_group: Option<String>,
    /// Byte length of a STRING (defaults to 20 on creation).
    #[serde(default)]
    pub string_bytes: Option<u32>,
    /// Variable alarm (BOOL or numeric `INT`/`UINT`/`DINT`/`UDINT`/`Integer`/`REAL`): creates it or updates
    /// the specified fields. Removed with `delete_alarm`.
    #[serde(default)]
    pub alarm: Option<AlarmSettings>,
    /// Variable sharing: `"None"` or `"Read Only"`.
    #[serde(default)]
    pub sharing: Option<String>,
    /// Retentive (Internal variables only).
    #[serde(default)]
    pub retentive: Option<bool>,
    /// Input range (numeric variables only).
    #[serde(default)]
    pub input_range: Option<InputRangeSpec>,
    /// Data scaling (External numeric variables only).
    #[serde(default)]
    pub data_scaling: Option<DataScalingSpec>,
}

/// Variable alarm (BOOL or numeric) in `vdz_variable_edit`. Omitted fields are untouched.
/// For BOOL: on creation, defaults to enabled, `When High`, severity 1, and no group (`message` required).
/// For numerics (`INT`/`UINT`/`DINT`/`UDINT`/`Integer`/`REAL`): supports limits (`lolo`/`lo`/`hi`/`hihi`) or
/// deviation (`target`/`minor`/`major`) with `deadband`; passing `null` for a limit disables it.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct AlarmSettings {
    /// Enabled or disabled (when disabled, preserves the message and other fields, matching Vijeo).
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Alarm message (single line, at most 160 characters). Required when creating on BOOL; optional on numerics.
    #[serde(default)]
    pub message: Option<String>,
    /// BOOL only: `when high` or `when low`.
    #[serde(default)]
    pub trigger: Option<String>,
    /// Severity, from 1 (highest) to 999.
    #[serde(default)]
    pub severity: Option<u32>,
    /// Target alarm group (`None` or empty = no group).
    #[serde(default)]
    pub group: Option<String>,
    /// Numerics only: `"Limit Alarms"` (`"limit"`), `"Deviation (Percent)"` (`"deviation_percent"`), or `"Deviation (Fixed)"` (`"deviation_fixed"`).
    #[serde(default)]
    pub alarm_type: Option<String>,
    /// Numerics only: deadband (>= 0).
    #[serde(default)]
    pub deadband: Option<f64>,
    /// Numerics only (Limit): LoLo threshold (`null` disables the limit).
    #[serde(default, deserialize_with = "double_option")]
    pub lolo: Option<Option<f64>>,
    /// Numerics only (Limit): Lo threshold (`null` disables the limit).
    #[serde(default, deserialize_with = "double_option")]
    pub lo: Option<Option<f64>>,
    /// Numerics only (Limit): Hi threshold (`null` disables the limit).
    #[serde(default, deserialize_with = "double_option")]
    pub hi: Option<Option<f64>>,
    /// Numerics only (Limit): HiHi threshold (`null` disables the limit).
    #[serde(default, deserialize_with = "double_option")]
    pub hihi: Option<Option<f64>>,
    /// Numerics only (Deviation): target value.
    #[serde(default)]
    pub target: Option<f64>,
    /// Numerics only (Deviation): minor deviation (`null` disables).
    #[serde(default, deserialize_with = "double_option")]
    pub minor: Option<Option<f64>>,
    /// Numerics only (Deviation): major deviation (`null` disables).
    #[serde(default, deserialize_with = "double_option")]
    pub major: Option<Option<f64>>,
}

/// A single operation in `vdz_variable_edit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum VariableEdit {
    /// Creates a variable `Folder.Name` (missing folders are created automatically). Types: BOOL, INT, UINT, DINT, UDINT,
    /// Integer, REAL, STRING.
    Add {
        name: String,
        data_type: String,
        #[serde(flatten)]
        settings: VariableSettings,
    },
    /// Updates settings of a variable or structure element (`Instance.Member`: address, description, initial_value).
    /// When `data_type` is provided on a simple variable, retypes the variable in-place (preserving OID and references) before applying other settings.
    Set {
        name: String,
        #[serde(default)]
        data_type: Option<String>,
        #[serde(flatten)]
        settings: VariableSettings,
    },
    /// Retypes an existing simple variable in-place (preserving its OID, name, folder, description, sharing,
    /// retentive, scan/logging groups, and device address while updating format, range, scaling, and alarms).
    Retype {
        name: String,
        data_type: String,
        /// Byte length when retyping to `STRING` (defaults to 20).
        #[serde(default)]
        string_bytes: Option<u32>,
    },
    /// Deletes a variable (for a structure instance, also its elements). Refuses if referenced by screens, scripts,
    /// or other parts of the project unless `force` is true.
    Delete {
        name: String,
        #[serde(default)]
        force: bool,
    },
    /// Renames a variable (`Folder.Old`) within its folder (`new_name`: bare name only) and updates all references
    /// across screens, actions, alarms, and scripts. Refuses if any reference cannot be updated (e.g. if it is the
    /// parameter of an indirect reference).
    Rename { name: String, new_name: String },
    /// Renames a folder (`A.Old`) within its parent folder (`new_name`: bare name only) and everything inside it,
    /// including references, with the same safety checks as `rename`.
    RenameFolder { path: String, new_name: String },
    /// Moves a variable (`A.Var`) into folder `to` (`B.C`; empty = root; missing folders are created), keeping its
    /// name, and updates all references with the same safety checks as `rename`.
    Move { name: String, to: String },
    /// Moves a folder (`A.Sub`), with all its contents, into folder `to` (empty = root; missing folders are created),
    /// keeping its name, and updates all references with the same safety checks as `rename_folder`.
    MoveFolder { path: String, to: String },
    /// Removes the alarm from a BOOL or numeric variable (and its text-table message if not shared).
    DeleteAlarm { name: String },
    /// Creates a folder (`A.B`, including any missing parent folders).
    AddFolder { path: String },
    /// Deletes an empty folder.
    DeleteFolder { path: String },
    /// Creates a structured data type (UDT) with its members.
    AddDataType { name: String, members: Vec<DataTypeMemberSpec> },
    /// Edits an existing user-defined structured data type (UDT) atomically across all targets and structure instances.
    EditDataType {
        name: String,
        #[serde(default)]
        new_name: Option<String>,
        #[serde(default)]
        add_members: Vec<DataTypeMemberSpec>,
        #[serde(default)]
        remove_members: Vec<String>,
        #[serde(default)]
        rename_members: Vec<DataTypeMemberRename>,
        #[serde(default)]
        retype_members: Vec<DataTypeMemberRetype>,
    },
    /// Deletes a user-defined structured data type (UDT). Refuses if instances exist unless `force: true`.
    DeleteDataType {
        name: String,
        #[serde(default)]
        force: bool,
    },
    /// Creates an instance of an existing structured data type.
    AddStructureVariable {
        name: String,
        data_type: String,
        #[serde(flatten)]
        settings: VariableSettings,
        #[serde(default)]
        member_settings: std::collections::BTreeMap<String, VariableSettings>,
    },
    /// Creates an indirect variable (`%s` template and parameter variable).
    AddIndirect {
        name: String,
        data_type: String,
        template: String,
        param_var: String,
        #[serde(default)]
        description: Option<String>,
    },
    /// Updates the `%s` template of an existing indirect variable.
    SetIndirectTemplate { name: String, template: String },
    /// Renames an existing alarm group.
    RenameAlarmGroup { old_name: String, new_name: String },
    /// Creates a new alarm group in `TagDatabase`, `NameServer`, `LangManagerData`,
    /// `Alarms/AlarmUnitManager`, and `Alarms/AlarmUnits`.
    AddAlarmGroup { name: String },
    /// Clones an existing simple variable (`source`) under `name` (creating folders if needed),
    /// preserving all properties and optionally overriding `scan_group`, `alarm_group`, `description`,
    /// and/or `alarm_message`.
    Clone {
        source: String,
        name: String,
        #[serde(default)]
        scan_group: Option<String>,
        #[serde(default)]
        alarm_group: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        alarm_message: Option<String>,
    },
}

/// Request for `vdz_variable_edit`: variables and folders edited directly in a `.vdz`, without Vijeo.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VariablesEditRequest {
    /// Source `.vdz`.
    pub path: PathBuf,
    /// Target whose variables are edited (each target has its own); required if the project has multiple targets.
    #[serde(default)]
    pub target: Option<String>,
    /// Where to write the result (defaults to overwriting `path`).
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Replace `save_as` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    /// Validate and report what would change without writing.
    #[serde(default)]
    pub dry_run: bool,
    /// If `true`, validates offline before and after writing and returns `validation_diff`.
    #[serde(default)]
    pub validate: Option<bool>,
    /// Applied in order; if any fails, nothing is written.
    pub edits: Vec<VariableEdit>,
}

/// Result of `vdz_variable_edit`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VariablesEditResult {
    pub path: PathBuf,
    pub written: bool,
    /// Summary of actions taken, one line per operation.
    pub changes: Vec<String>,
    /// Created or modified variables as they stand (re-read from the written file).
    pub variables: Vec<VariableInfo>,
    /// Offline diagnostic delta (`before` vs `after`) when `validate: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_diff: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Where a variable is used.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CrossReference {
    pub target: String,
    pub variable: String,
    /// Usage locations: `Panel «Start» › Switch «Switch1»`, `Window «Pop» › Panel «Panel1» › DataDisplay «D1»`,
    /// `Actions`, `Alarms`, `Variables › Variable «V» › Parameter` (indirect reference), `… › Alarm (n)`.
    pub references: Vec<String>,
}

/// Link to a variable (`{T,2:1.<id>,Name}`) whose ID is no longer in the variable database.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BrokenLink {
    pub target: String,
    pub location: String,
    /// Name stored in the link (the variable's previous name).
    pub name: String,
    pub id: u32,
}

/// Variable usage across a project, read from the `.vdz`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VariableUsage {
    /// All variables, including unused ones (with empty `references`).
    pub references: Vec<CrossReference>,
    pub broken: Vec<BrokenLink>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VariableInfo {
    pub target: String,
    pub name: String,
    pub data_type: String,
    /// `Internal` / `External`.
    pub source: String,
    pub address: Option<String>,
    pub description: Option<String>,
    /// Additional report columns without a dedicated field.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub extra: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VariableLookup {
    pub name: String,
    pub exists: bool,
    pub data_type: Option<String>,
}

/// Encoding of the variable CSV file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CsvEncoding {
    /// System OEM code page, matching Vijeo's "ANSI CSV" export (437 or 850 on Western Windows).
    #[default]
    Oem,
    /// UTF-16 LE with BOM ("Unicode CSV").
    Unicode,
}

/// A variable entry for `variables_generate_csv`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VariableSpec {
    /// Full name; folders are dot-separated (`Folder.Sub.Variable`). Letters, digits, and `_`.
    pub name: String,
    /// BOOL, INT, UINT, DINT, UDINT, Integer, REAL, or STRING.
    pub data_type: String,
    /// Internal or External. Defaults to External if `address` is set, otherwise Internal.
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Initial value (Internal only): number, On/Off for BOOL, or text for STRING.
    #[serde(default)]
    pub initial_value: Option<String>,
    /// Byte length of a STRING: even, from 2 to 100 (defaults to 20).
    #[serde(default)]
    pub string_length: Option<u32>,
    /// Equipment scan group (or the equipment name if it has no scan groups). External only.
    #[serde(default)]
    pub scan_group: Option<String>,
    /// Device address (`%MW610`). External only.
    #[serde(default)]
    pub address: Option<String>,
    /// Bit within a word (`X3`), for BOOL over a word address.
    #[serde(default)]
    pub bit: Option<String>,
    /// Signed (2sComplement) or unsigned (Unsigned). Defaults to signed for INT/DINT, unsigned for UINT/UDINT/Integer.
    #[serde(default)]
    pub signed: Option<bool>,
    /// 16 or 32 bits. Defaults to 16 for INT/UINT/Integer and 32 for DINT/UDINT.
    #[serde(default)]
    pub data_length: Option<u32>,
    /// Variable sharing: None (default) or Read Only.
    #[serde(default)]
    pub sharing: Option<String>,
    /// Retain value across power cycles (Internal only).
    #[serde(default)]
    pub retentive: bool,
    /// Variable alarm (BOOL only).
    #[serde(default)]
    pub alarm: Option<VariableAlarmSpec>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VariableAlarmSpec {
    /// Message (at most 160 characters).
    pub message: String,
    /// `when high` (default) or `when low`.
    #[serde(default)]
    pub trigger: Option<String>,
    /// Alarm group (defaults to None).
    #[serde(default)]
    pub group: Option<String>,
    /// Priority from 1 (highest) to 999. Defaults to 1.
    #[serde(default)]
    pub severity: Option<u32>,
}

/// Request for `variables_generate_csv`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VariableCsvRequest {
    /// Absolute path of the `.csv` file to write.
    pub path: PathBuf,
    /// Replace the file if it already exists.
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub encoding: CsvEncoding,
    /// Language for alarm messages (`<language> ID` column): name of the project's first language
    /// (e.g. `English`). When `project` is provided, read from the project; otherwise defaults to `Language1`.
    #[serde(default)]
    pub language: Option<String>,
    /// Open project to validate names, scan groups, and language against.
    #[serde(default)]
    pub project: Option<ProjectId>,
    /// Project target (may be omitted if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    pub variables: Vec<VariableSpec>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VariableCsvResult {
    pub path: PathBuf,
    pub variables: usize,
    pub folders: usize,
    pub encoding: CsvEncoding,
    pub language: String,
    /// Items to review before importing (already existing variables, unknown scan groups, etc.).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Request for `variables_import`: either an existing CSV (`csv`) or variables to generate one from (`variables`).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VariableImportRequest {
    /// Open project.
    pub project: ProjectId,
    /// Target (may be omitted if the project has only one).
    #[serde(default)]
    pub target: Option<String>,
    /// Absolute path of a comma-delimited variable CSV (from Vijeo's Export Variables or `variables_generate_csv`).
    #[serde(default)]
    pub csv: Option<PathBuf>,
    /// Variables to import (as in `variables_generate_csv`): generates a CSV and imports it. Mutually exclusive with `csv`.
    #[serde(default)]
    pub variables: Option<Vec<VariableSpec>>,
    /// With `variables`: language for alarm messages (defaults to the project's first language).
    #[serde(default)]
    pub language: Option<String>,
    /// Replace existing variables ("Overwrite existing variables"). Otherwise, existing project variables are preserved.
    #[serde(default)]
    pub replace_existing: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VariableImportResult {
    pub target: String,
    /// Imported CSV (with `variables`, the generated file in the working folder, deleted when the project closes).
    pub csv: PathBuf,
    /// Number of variables Vijeo reported importing (`N variables were imported.`).
    pub imported: Option<usize>,
    /// Lines Vijeo wrote to the output window.
    pub feedback: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// `DataConverter.exe` conversion mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DataConvertMode {
    /// Recipes (`.rcp`) and data logs (`.dat`) to `.csv` (or `.txt` with another delimiter).
    ToCsv,
    /// `.rcp` to simplified CSV (`-csr`).
    RcpToSimpleCsv,
    /// `.rcp` to runtime common CSV (`-crf`).
    RcpToRuntimeCsv,
    /// Simplified CSV/TXT to `.rcp`, validated against recipes in `recipe_dir` (`-ccr`).
    CsvToRcp,
    /// Runtime common CSV to `.rcp` (`-cfr`).
    RuntimeCsvToRcp,
}

/// Date format for `.dat` timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DataDateFormat {
    /// MM/DD/YY (`-ct`).
    MmDdYy,
    /// YY/MM/DD (`-ct0`).
    YyMmDd,
    /// DD/MM/YY (`-ct1`).
    DdMmYy,
    /// YYYY/MM/DD (`-ct3`).
    YyyyMmDd,
    /// DD/MM/YYYY (`-ct4`).
    DdMmYyyy,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct DataConvertRequest {
    /// Input file or directory (absolute path).
    pub input: PathBuf,
    /// Output directory (absolute path; created if missing). Output filenames match their sources.
    pub output: PathBuf,
    pub mode: DataConvertMode,
    /// Directory containing `.rcp` recipes downloaded from the HMI to validate the CSV against (`-rp`); required
    /// for `csv_to_rcp` and must differ from `output`.
    #[serde(default)]
    pub recipe_dir: Option<PathBuf>,
    /// Include subfolders of `input` (`-s`).
    #[serde(default)]
    pub subfolders: bool,
    /// With `subfolders`, mirror the folder structure in the output (`-b`).
    #[serde(default)]
    pub keep_structure: bool,
    /// Overwrite existing files in the output directory (`-cw`).
    #[serde(default)]
    pub overwrite: bool,
    /// Add headers (Time stamp, Data, Quality) to converted `.dat` files (`-ch`).
    #[serde(default)]
    pub headers: bool,
    /// Convert `.dat` timestamps to formatted dates.
    #[serde(default)]
    pub date_format: Option<DataDateFormat>,
    /// Field delimiter: a single character (not `|`) or `tab`. Anything other than comma outputs `.txt`.
    #[serde(default)]
    pub delimiter: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct DataConvertResult {
    /// `DataConverter` exited with 0 and reported no invalid files (note: an invalid file also returns
    /// exit code 0 and leaves an empty CSV).
    pub ok: bool,
    pub exit_code: Option<i32>,
    /// Output lines indicating a file could not be converted (`<file>:  Not a valid DAT file`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
    /// Newly created or modified files in the output directory.
    pub output_files: Vec<PathBuf>,
    /// Output produced by DataConverter (with `-v`, includes progress).
    pub log: Vec<String>,
    pub duration_ms: u64,
}

// ---------------------------------------------------------------- offline CSV variable import (.vdz)

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzVariablesImportRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    /// Absolute path of a Vijeo variable CSV file.
    #[serde(default)]
    pub csv: Option<PathBuf>,
    /// Plain-text CSV content (alternative to `csv` and `variables`).
    #[serde(default)]
    pub csv_text: Option<String>,
    /// Structured variable specs (alternative to `csv` and `csv_text`).
    #[serde(default)]
    pub variables: Option<Vec<VariableSpec>>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub replace_existing: bool,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzVariablesImportResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub added: usize,
    pub updated: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    pub folders_created: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- offline CSV variable export (.vdz)

/// Request for `vdz_variable_export_csv`: exports variables directly from a `.vdz`/`.SwxCF` to Vijeo-Designer 6.3 CSV format.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzVariableExportCsvRequest {
    /// Absolute path to the `.vdz` or `.SwxCF` file.
    #[serde(alias = "vdz_path", alias = "file")]
    pub path: PathBuf,
    /// Target name, storage name (`Target1`), or 0-based index (defaults to target 0).
    #[serde(default)]
    pub target: Option<String>,
    /// Restrict to variables inside this folder and its subfolders (case-insensitive).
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
    /// Include system variables (`_CurPanelID`, etc.; defaults to `false`).
    #[serde(default)]
    pub include_system: bool,
    /// Include indirect variables (defaults to `true`).
    #[serde(default = "super::default_true")]
    pub include_indirect: bool,
    /// Vijeo version string emitted on line 1 (defaults to `"6.3.0"`).
    #[serde(default)]
    pub vijeo_version: Option<String>,
    /// Optional absolute `.csv` path on disk to write the exported CSV directly.
    #[serde(default)]
    pub save_to: Option<PathBuf>,
    /// Replace `save_to` if it already exists.
    #[serde(default)]
    pub overwrite: bool,
}

/// Result of `vdz_variable_export_csv`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VdzVariableExportCsvResult {
    /// Complete CRLF-delimited Vijeo-Designer 6.3 CSV text.
    pub csv_text: String,
    /// Number of variable rows emitted.
    pub variable_count: usize,
    /// Target name exported.
    pub target: String,
    /// Language name used in the `{lang} ID` header column.
    pub language: String,
    /// Folders emitted as `Folder,...` rows (parent before child).
    pub folders: Vec<String>,
    /// Variables skipped (e.g. non-scalar structure instances).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    /// Absolute path written when `save_to` was specified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_path: Option<PathBuf>,
}
