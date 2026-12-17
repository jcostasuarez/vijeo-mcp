//! Offline inspection, creation, editing, and deletion of Vijeo-Designer 6.3 alarm groups
//! across `TagDatabase`, `NameServer`, `LangManagerData`, `Alarms/AlarmUnitManager`, and
//! `Alarms/AlarmUnits`.
//!
//! # Verified binary layouts (`INDEAlarmGroup.dll` + real `.vdz`/`.SwxCF` corpus)
//!
//! Verified against `INDEAlarmGroup.dll` (`CAlarmGroup`, `CAlarmUnit`, `CAlarmCFSaveDataList`,
//! `CAlarmPrintDataList`, `CAlarmCommonDataList`, `CAlarmUnitManager`) and real corpus projects
//! (`McpAlarmas.vdz`, `cosas.SwxCF`, `McpDosTargets.vdz`, `analogicalarm.SwxCF`,
//! `McpCarpetas.vdz`, `Compact_Modbus SL_M221_Book.vdz`, `Compact_Hardwired_M221.vdz`,
//! `MaterialWork_Drill_HW_M221.vdz`, `Packaging_TempCtrl_HW_M221.vdz`, and
//! `SAMPLE_LAB1_B.vdz`):
//!
//! - **`/Targets/Target N/Component M/Alarms/AlarmUnitManager`**:
//!   `version: u32 (14) | ns_group_id: u32 | backup_alarm_group: u32 | u32 | unit_count: u32 | ...`
//!   `ns_group_id` is the `NameServer` node `group` that holds alarm group names for the target.
//! - **`/Targets/Target N/Component M/Alarms/AlarmUnits`**:
//!   Concatenation of `unit_count` serialized alarm unit records (Vijeo may leave stale
//!   untruncated bytes in the CFB stream past `unit_count` records after deletions, so we always
//!   parse exactly `unit_count` records and truncate any stale tail when rewriting).
//! - **Standard `AlarmGroup` record** (`CLSID_AlarmGroup`
//!   `{5B69234D-AA8A-4569-9DBA-7FCD7B2AD514}`, version 5, 1135 bytes with defaults):
//!   - `CAlarmGroup` (`FUN_60f7c2b6` / `FUN_60f7bf7d`):
//!     - `16B GUID | group_version: u32 (5) | group_save_flags: u32 (0)`
//!     - `history_enabled: u32 (0 or 0xFFFFFFFF); if != 0 { history_records: u16 (1..=10000) }`
//!     - `log_enabled: u32 (0 or 0xFFFFFFFF); if != 0 { log_records: u16 (1..=10000) }`
//!     - `13 × u32` `LangManagerData` IDs for status labels (`LOLO`, `LO`, `NRML`, `HI`, `HIHI`,
//!       `MIN%`, `MAJ%`, `MIND`, `MAJD`, `ACTIVE`, `ACK`, `RTN`, `UNACK`)
//!     - `touch_version: u32 (1) | touch_count: u32 (0) | touch_count × CFuncKey`
//!   - Inner `CAlarmUnit` (`FUN_60f84bc1` / `FUN_60f82032`):
//!     - `unit_version: u32 (13) | unit_save_flags: u32 (0) | name_id: u32`
//!     - `8 × (counter_enabled: u32; if != 0 { CExpression })`
//!       (`Current`, `Sum`, `ActiveState`, `ACKState`, `UNACKState`, `Active`, `History`, `Log`)
//!     - `unit_flag0: u32` (`CAlarmUnit` `+0x30` bit 0)
//!     - `alarm_behavior: u32` (`0` = `MandatoryACK`, `1` = `OptionalACK`)
//!     - `label_lang_id: u32` (`LangManagerData` ID for `<Label>`, `0xFFFFFFFF` if none)
//!     - `alarm_data_sharing: u32` (`0` = `None`, `1` = `ReadOnly`, `2` = `Read/Write`)
//!     - `CAlarmCFSaveDataList` (`version: u32 (13)` + `CAlarmCommonDataList` +
//!       `saving_enabled: i16 | add_date: i16 | file_no_expr: CExpression |
//!        file_name_date_format: i16 | cf_flags: i16 | save_to: BSTR`)
//!     - `CAlarmPrintDataList` (`version: u32 (13)` + `CAlarmCommonDataList` +
//!       `printing_enabled: i16 | 4 × u32 colors | col_width_count: u32 |
//!        col_width_count × (i16 col_id, i16 width) | font_size: i16`)
//!     - `code_gen_id (order): u32 | alarm_dynamic_enabled: u32 |
//!        alarm_max_dynamic_record_sram: u32 | alarm_update_dynamic_text: u32`
//!       (`0` = `OnActiveState`, `1` = `OnEveryState`)
//!
//! # Notes on `description`, `data_location`, and deletion rules
//! - **`description`**: `CAlarmGroup`/`CAlarmUnit` in Vijeo-Designer 6.3 have no separate
//!   description field; they store a single localized `Label` (`label_lang_id` in
//!   `LangManagerData`), which is exposed and edited via `description`.
//! - **`data_location`**: Physical drive routing (`MainDrive`/`SecondaryDrive`/`OptionalDrive`)
//!   is a target-level setting (`PrimaryTarget/Document` `DataLocations`). Per alarm group,
//!   `CAlarmCFSaveDataList::GetSaveDestination` stores the destination folder string (`SaveTo`
//!   in XML, defaulting to `"AlarmGroup1"`), which is exposed and edited via `data_location`.
//! - **Deleting `AlarmGroup1` / last group**: Verified in `INDEAlarmGroup.dll`
//!   (`CAlarmUnitManager::Delete`, `FUN_60f95fa9`) and in official Schneider Electric corpus
//!   projects (`Packaging_TempCtrl_HW_M221.vdz` has 0 alarm groups; `Compact_Modbus SL_M221_Book.vdz`
//!   and `SAMPLE_LAB1_B.vdz` do not contain `AlarmGroup1`) that Vijeo-Designer 6.3
//!   allows deleting `AlarmGroup1` and even the last remaining alarm group.

use std::collections::{BTreeMap, HashSet};
use std::io::{Cursor, Read, Write};

use cfb::CompoundFile;
use serde::{Deserialize, Serialize};
use vijeo_core::{VijeoError, VijeoResult};

use crate::langdb::LangTable;
use crate::swx;
use crate::widgets::bin::{Reader, Writer};
use crate::widgets::expr::Expr;

use super::props::{encode_props, get, Prop};
use super::{
    class_header, find_all, prop, put_u32, splice, u32_at, utf16, TagDb, CLS_FOLDERS, CLS_GROUPS,
};

type Cfb = CompoundFile<Cursor<Vec<u8>>>;

/// `CLSID_AlarmGroup` (`{5B69234D-AA8A-4569-9DBA-7FCD7B2AD514}`).
const GUID_ALARM_GROUP: [u8; 16] = [
    0x4d, 0x23, 0x69, 0x5b, 0x8a, 0xaa, 0x69, 0x45, 0x9d, 0xba, 0x7f, 0xcd, 0x7b, 0x2a, 0xd5, 0x14,
];

/// `CLSID_AlarmCategory` (`{AE228B7C-5296-4E70-A5FF-9F10F4F36139}`).
const GUID_ALARM_CATEGORY: [u8; 16] = [
    0x7c, 0x8b, 0x22, 0xae, 0x96, 0x52, 0x70, 0x4e, 0xa5, 0xff, 0x9f, 0x10, 0xf4, 0xf3, 0x61, 0x39,
];

/// Minimum and maximum allowed values for `HistoryRecords` and `LogRecords` (`INDEAlarmGroup.dll`
/// `FUN_60f7b63d`: `1..=10000`, matching `public.xsd`).
pub const MIN_ALARM_RECORDS: u16 = 1;
pub const MAX_ALARM_RECORDS: u16 = 10_000;

/// Default 13 alarm status strings allocated in `LangManagerData` per alarm group.
const ALARM_STATUS_LABELS: [&str; 13] = [
    "LOLO", "LO", "NRML", "HI", "HIHI", "MIN%", "MAJ%", "MIND", "MAJD", "ACTIVE", "ACK", "RTN",
    "UNACK",
];

/// Default empty 87-byte `CExpression` block inside `AlarmGroup` (byte-exact with Vijeo 6.3).
const EMPTY_ALARM_EXPR: [u8; 87] = [
    0xf3, 0x03, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0x04, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
    0x20, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00,
    0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00,
];

/// Default column IDs in `CAlarmCommonDataList` (`Date`, `Time`, `Message`, `Status`, `Value`).
const DEFAULT_COLUMNS: [i16; 5] = [0, 1, 4, 2, 3];

/// Default column widths in `CAlarmPrintDataList`.
const DEFAULT_PRINT_COL_WIDTHS: [(i16, i16); 5] = [(3, 100), (2, 100), (4, 100), (1, 100), (0, 100)];

// ============================================================================
// Public enums & data structures
// ============================================================================

/// Alarm acknowledgment behavior (`CAlarmUnit` `+0x38`, XML `AlarmBehavior`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlarmBehavior {
    /// `0` — `MandatoryACK` (alarms must be acknowledged before clearing).
    MandatoryAck,
    /// `1` — `OptionalACK` (default; acknowledgment is optional).
    OptionalAck,
}

impl AlarmBehavior {
    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::MandatoryAck),
            1 => Some(Self::OptionalAck),
            _ => None,
        }
    }

    pub fn code(self) -> u32 {
        match self {
            Self::MandatoryAck => 0,
            Self::OptionalAck => 1,
        }
    }

    pub fn as_vijeo_str(self) -> &'static str {
        match self {
            Self::MandatoryAck => "MandatoryACK",
            Self::OptionalAck => "OptionalACK",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
            "mandatoryack" | "mandatory" => Some(Self::MandatoryAck),
            "optionalack" | "optional" => Some(Self::OptionalAck),
            _ => None,
        }
    }
}

/// Alarm data sharing mode (`CAlarmUnit` `+0x50`, XML `AlarmDataSharing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlarmDataSharing {
    /// `0` — `None` (default).
    None,
    /// `1` — `ReadOnly`.
    ReadOnly,
    /// `2` — `Read/Write`.
    ReadWrite,
}

impl AlarmDataSharing {
    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::None),
            1 => Some(Self::ReadOnly),
            2 => Some(Self::ReadWrite),
            _ => None,
        }
    }

    pub fn code(self) -> u32 {
        match self {
            Self::None => 0,
            Self::ReadOnly => 1,
            Self::ReadWrite => 2,
        }
    }

    pub fn as_vijeo_str(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::ReadOnly => "ReadOnly",
            Self::ReadWrite => "Read/Write",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace(['_', '-', ' ', '/'], "").as_str() {
            "none" | "disabled" => Some(Self::None),
            "readonly" | "ro" => Some(Self::ReadOnly),
            "readwrite" | "rw" => Some(Self::ReadWrite),
            _ => None,
        }
    }
}

/// Dynamic alarm text update timing (`CAlarmUnit` `+0x64`, XML `AlarmUpdateDynamicText`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlarmUpdateDynamicText {
    /// `0` — `OnActiveState`.
    OnActiveState,
    /// `1` — `OnEveryState` (default).
    OnEveryState,
}

impl AlarmUpdateDynamicText {
    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::OnActiveState),
            1 => Some(Self::OnEveryState),
            _ => None,
        }
    }

    pub fn code(self) -> u32 {
        match self {
            Self::OnActiveState => 0,
            Self::OnEveryState => 1,
        }
    }

    pub fn as_vijeo_str(self) -> &'static str {
        match self {
            Self::OnActiveState => "OnActiveState",
            Self::OnEveryState => "OnEveryState",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
            "onactivestate" | "active" => Some(Self::OnActiveState),
            "oneverystate" | "every" => Some(Self::OnEveryState),
            _ => None,
        }
    }
}

/// Result of creating an alarm group offline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmGroupAdded {
    /// Group ID assigned in `TagDatabase` block `4010` section `0x4D` (used by variable property `0x4D`).
    pub tagdb_id: u32,
    /// Entry ID assigned in `NameServer` (referenced by `AlarmUnits` and `TagDatabase` `0x4D`).
    pub name_id: u32,
    /// Display label ID allocated in `LangManagerData`.
    pub label_lang_id: u32,
    /// Final alarm group name.
    pub name: String,
}

/// Complete decoded metadata for an `AlarmGroup` in a Vijeo-Designer 6.3 target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmGroupInfo {
    /// Group ID in `TagDatabase` block `4010` section `0x4D` (used by variable property `0x4D`).
    pub tagdb_id: Option<u32>,
    /// Entry ID in `NameServer` (`CAlarmUnit` `+0x40`).
    pub name_id: u32,
    /// Alarm group name (from `NameServer` / `TagDatabase`).
    pub name: String,
    /// Display label text from `LangManagerData` (`LabelID`).
    pub description: String,
    /// `LangManagerData` string ID for the display label (`None` if `0xFFFFFFFF`).
    pub label_lang_id: Option<u32>,
    /// Maximum history buffer records (`1..=10000`), or `None` when History is disabled.
    pub history_records: Option<u16>,
    /// Maximum log buffer records (`1..=10000`), or `None` when Log is disabled.
    pub log_records: Option<u16>,
    /// Alarm acknowledgment behavior (`OptionalACK` or `MandatoryACK`).
    pub alarm_behavior: AlarmBehavior,
    /// Whether saving alarms to file (`CAlarmCFSaveDataList` `SavingEnabled`) is enabled.
    pub save_to_file: bool,
    /// Save-to-file destination folder/location (`CAlarmCFSaveDataList` `SaveTo`, e.g. `"AlarmGroup1"`).
    pub data_location: String,
    /// Whether to save into a subfolder (`CAlarmCFSaveDataList` `SaveToSubfolder`).
    pub save_to_subfolder: bool,
    /// Whether to auto-increment file numbers (`CAlarmCFSaveDataList` `AutoIncrement`).
    pub auto_increment: bool,
    /// Whether batch printing (`CAlarmPrintDataList` `PrintingEnabled`) is enabled.
    pub batch_printing: bool,
    /// Alarm data sharing mode (`None`, `ReadOnly`, or `Read/Write`).
    pub alarm_data_sharing: AlarmDataSharing,
    /// Whether dynamic alarm messages are enabled (`AlarmDynamicEnabled`).
    pub alarm_dynamic_enabled: bool,
    /// Max dynamic record SRAM size (`AlarmMaxDynamicRecordSRAM`).
    pub alarm_max_dynamic_record_sram: u32,
    /// When dynamic alarm text updates (`OnActiveState` or `OnEveryState`).
    pub alarm_update_dynamic_text: AlarmUpdateDynamicText,
    /// Display / code generation order (`CodeGenID`).
    pub order: u32,
    /// Number of non-system variables (and structure elements) referencing this alarm group.
    pub variable_count: usize,
}

/// Partial edits to apply to an existing alarm group. `None` leaves a field unchanged.
///
/// For `history_records` and `log_records`:
/// - `None` = leave unchanged
/// - `Some(Some(n))` = enable with `n` records (`1..=10000`)
/// - `Some(None)` = disable buffer
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmGroupChanges {
    #[serde(default)]
    pub new_name: Option<String>,
    /// Updates the group's localized `Label` text in `LangManagerData`.
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub history_records: Option<Option<u16>>,
    #[serde(default)]
    pub log_records: Option<Option<u16>>,
    #[serde(default)]
    pub alarm_behavior: Option<AlarmBehavior>,
    #[serde(default)]
    pub save_to_file: Option<bool>,
    /// Updates `CAlarmCFSaveDataList` `SaveTo` destination folder/location string.
    #[serde(default)]
    pub data_location: Option<String>,
    #[serde(default)]
    pub save_to_subfolder: Option<bool>,
    #[serde(default)]
    pub auto_increment: Option<bool>,
    #[serde(default)]
    pub alarm_data_sharing: Option<AlarmDataSharing>,
    #[serde(default)]
    pub alarm_dynamic_enabled: Option<bool>,
    #[serde(default)]
    pub alarm_update_dynamic_text: Option<AlarmUpdateDynamicText>,
}

/// Result of deleting an alarm group offline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmGroupDeleted {
    /// Name of the deleted alarm group.
    pub name: String,
    /// Removed `TagDatabase` block `4010` section `0x4D` ID, if present.
    pub tagdb_id: Option<u32>,
    /// Removed `NameServer` entry ID.
    pub name_id: u32,
    /// Variables whose `prop::ALARM_GROUP` reference was unbound (non-empty only when `force == true`).
    pub unbound_variables: Vec<String>,
}

// ============================================================================
// Binary representation of AlarmGroup (lossless byte-for-byte round-trip)
// ============================================================================

/// BSTR preserving whether an empty string was originally encoded as null (`u32(0)`)
/// or empty NUL-terminated (`u32(2) + 0x0000`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct RawBstr {
    text: String,
    was_null: bool,
}

impl RawBstr {
    fn from_str(s: &str) -> Self {
        Self {
            text: s.to_owned(),
            was_null: false,
        }
    }

    fn parse(r: &mut Reader) -> Result<Self, String> {
        let start = r.p;
        let byte_len = r.u32()? as usize;
        if byte_len == 0 {
            return Ok(Self {
                text: String::new(),
                was_null: true,
            });
        }
        r.p = start;
        let text = r.bstr()?;
        Ok(Self {
            text,
            was_null: false,
        })
    }

    fn write(&self, w: &mut Writer) {
        if self.was_null && self.text.is_empty() {
            w.u32(0);
        } else {
            w.bstr(&self.text);
        }
    }
}

/// Shared binary body of `CAlarmCommonDataList` (`SaveMember` / `LoadMember`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct AlarmCommonData {
    version: u32,
    /// `ControlVariable`, `StatusVariable`, `ErrorVariable`, `LanguageControlByVariable`.
    exprs: [Vec<u8>; 4],
    /// 9 `SaveBool` (`0` or `-1`) flags from `this+0x1c` bits 0..8.
    flags: [i16; 9],
    title_format: RawBstr,
    columns: Vec<i16>,
    date_format: i16,
    time_format: i16,
    language_to_use: i16,
    output_file_language: u32,
}

impl AlarmCommonData {
    fn default_v13() -> Self {
        Self {
            version: 13,
            exprs: [
                EMPTY_ALARM_EXPR.to_vec(),
                EMPTY_ALARM_EXPR.to_vec(),
                EMPTY_ALARM_EXPR.to_vec(),
                EMPTY_ALARM_EXPR.to_vec(),
            ],
            flags: [0; 9],
            title_format: RawBstr::from_str(""),
            columns: DEFAULT_COLUMNS.to_vec(),
            date_format: 6,
            time_format: 0,
            language_to_use: 0,
            output_file_language: u32::MAX,
        }
    }

    fn parse(r: &mut Reader) -> Result<Self, String> {
        let version = r.u32()?;
        if !(6..=13).contains(&version) {
            return Err(format!(
                "unsupported CAlarmCommonDataList version {version} (expected 6..=13)"
            ));
        }
        let mut exprs: [Vec<u8>; 4] = Default::default();
        for slot in &mut exprs {
            *slot = parse_raw_expr(r)?;
        }
        let mut flags = [0i16; 9];
        for fl in &mut flags {
            *fl = r.i16()?;
        }
        let title_format = RawBstr::parse(r)?;
        let col_count = r.i16()?;
        if !(0..=64).contains(&col_count) {
            return Err(format!("invalid CAlarmCommonDataList column count {col_count}"));
        }
        let mut columns = Vec::with_capacity(col_count as usize);
        for _ in 0..col_count {
            columns.push(r.i16()?);
        }
        let date_format = r.i16()?;
        let time_format = r.i16()?;
        let language_to_use = r.i16()?;
        let output_file_language = r.u32()?;
        Ok(Self {
            version,
            exprs,
            flags,
            title_format,
            columns,
            date_format,
            time_format,
            language_to_use,
            output_file_language,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.version);
        for expr in &self.exprs {
            w.bytes(expr);
        }
        for &fl in &self.flags {
            w.i16(fl);
        }
        self.title_format.write(w);
        w.i16(self.columns.len() as i16);
        for &col in &self.columns {
            w.i16(col);
        }
        w.i16(self.date_format);
        w.i16(self.time_format);
        w.i16(self.language_to_use);
        w.u32(self.output_file_language);
    }
}

/// Binary body of `CAlarmCFSaveDataList` (`SaveMember` / `LoadMember`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct AlarmCfSaveData {
    common: AlarmCommonData,
    /// `0` = disabled, `-1` (`0xFFFF`) = enabled.
    saving_enabled: i16,
    /// `0` = disabled, `-1` = enabled.
    add_date: i16,
    file_no_expr: Vec<u8>,
    file_name_date_format: i16,
    /// Bit-encoded `auto_increment` (bit 1) + `save_to_subfolder` (bit 3);
    /// Vijeo writes `-1` (`0xFFFF`) when `auto_increment && !save_to_subfolder`.
    cf_flags_raw: i16,
    save_to: RawBstr,
}

impl AlarmCfSaveData {
    fn default_v13(save_to: &str) -> Self {
        Self {
            common: AlarmCommonData::default_v13(),
            saving_enabled: 0,
            add_date: 0,
            file_no_expr: EMPTY_ALARM_EXPR.to_vec(),
            file_name_date_format: -1,
            cf_flags_raw: -1, // auto_increment = true, save_to_subfolder = false
            save_to: RawBstr::from_str(save_to),
        }
    }

    fn parse(r: &mut Reader) -> Result<Self, String> {
        let common = AlarmCommonData::parse(r)?;
        let saving_enabled = r.i16()?;
        let add_date = r.i16()?;
        let file_no_expr = parse_raw_expr(r)?;
        let file_name_date_format = r.i16()?;
        let cf_flags_raw = r.i16()?;
        let save_to = RawBstr::parse(r)?;
        Ok(Self {
            common,
            saving_enabled,
            add_date,
            file_no_expr,
            file_name_date_format,
            cf_flags_raw,
            save_to,
        })
    }

    fn write(&self, w: &mut Writer) {
        self.common.write(w);
        w.i16(self.saving_enabled);
        w.i16(self.add_date);
        w.bytes(&self.file_no_expr);
        w.i16(self.file_name_date_format);
        w.i16(self.cf_flags_raw);
        self.save_to.write(w);
    }

    fn is_saving_enabled(&self) -> bool {
        self.saving_enabled == -1
    }

    fn set_saving_enabled(&mut self, enabled: bool) {
        self.saving_enabled = if enabled { -1 } else { 0 };
    }

    fn is_auto_increment(&self) -> bool {
        (self.cf_flags_raw & 2) != 0
    }

    fn is_save_to_subfolder(&self) -> bool {
        self.cf_flags_raw != -1 && (self.cf_flags_raw & 8) != 0
    }

    fn set_cf_flags(&mut self, auto_increment: bool, save_to_subfolder: bool) {
        self.cf_flags_raw = if auto_increment && !save_to_subfolder {
            -1
        } else {
            let mut v = 0i16;
            if auto_increment {
                v |= 2;
            }
            if save_to_subfolder {
                v |= 8;
            }
            v
        };
    }
}

/// Binary body of `CAlarmPrintDataList` (`SaveMember` / `LoadMember`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct AlarmPrintData {
    common: AlarmCommonData,
    printing_enabled: i16,
    active_color: u32,
    ack_color: u32,
    rtn_color: u32,
    unack_color: u32,
    col_widths: Vec<(i16, i16)>,
    font_size: i16,
}

impl AlarmPrintData {
    fn default_v13() -> Self {
        Self {
            common: AlarmCommonData::default_v13(),
            printing_enabled: 0,
            active_color: 0,
            ack_color: 0,
            rtn_color: 0,
            unack_color: 0,
            col_widths: DEFAULT_PRINT_COL_WIDTHS.to_vec(),
            font_size: 10,
        }
    }

    fn parse(r: &mut Reader) -> Result<Self, String> {
        let common = AlarmCommonData::parse(r)?;
        let printing_enabled = r.i16()?;
        let active_color = r.u32()?;
        let ack_color = r.u32()?;
        let rtn_color = r.u32()?;
        let unack_color = r.u32()?;
        let width_count = r.u32()?;
        if width_count > 64 {
            return Err(format!("invalid CAlarmPrintDataList column width count {width_count}"));
        }
        let mut col_widths = Vec::with_capacity(width_count as usize);
        for _ in 0..width_count {
            let col_id = r.i16()?;
            let width = r.i16()?;
            col_widths.push((col_id, width));
        }
        let font_size = r.i16()?;
        Ok(Self {
            common,
            printing_enabled,
            active_color,
            ack_color,
            rtn_color,
            unack_color,
            col_widths,
            font_size,
        })
    }

    fn write(&self, w: &mut Writer) {
        self.common.write(w);
        w.i16(self.printing_enabled);
        w.u32(self.active_color);
        w.u32(self.ack_color);
        w.u32(self.rtn_color);
        w.u32(self.unack_color);
        w.u32(self.col_widths.len() as u32);
        for &(col_id, width) in &self.col_widths {
            w.i16(col_id);
            w.i16(width);
        }
        w.i16(self.font_size);
    }
}

/// Complete binary record of a serialized `CAlarmGroup` (version 5) inside `Alarms/AlarmUnits`.
///
/// Parses and serializes every field byte-for-byte across all Vijeo-Designer 6.3 corpus projects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlarmGroupRecord {
    group_version: u32,
    group_save_flags: u32,
    /// `0` = disabled, non-zero (typically `u32::MAX`) = enabled.
    history_flag: u32,
    /// Present when `history_flag != 0`.
    history_records: Option<u16>,
    /// `0` = disabled, non-zero (typically `u32::MAX`) = enabled.
    log_flag: u32,
    /// Present when `log_flag != 0`.
    log_records: Option<u16>,
    /// 13 `LangManagerData` IDs (`LOLO`, `LO`, `NRML`, `HI`, `HIHI`, `MIN%`, `MAJ%`, `MIND`,
    /// `MAJD`, `ACTIVE`, `ACK`, `RTN`, `UNACK`).
    status_lang_ids: [u32; 13],
    touch_version: u32,
    unit_version: u32,
    unit_save_flags: u32,
    /// `NameServer` entry ID of this alarm group.
    pub name_id: u32,
    /// 8 optional alarm counter `(enabled_flag, raw CExpression)` slots.
    counters: [(u32, Option<Vec<u8>>); 8],
    /// `CAlarmUnit` `+0x30` bit 0 (`0` or `u32::MAX`).
    unit_flag0: u32,
    /// `0` = `MandatoryACK`, `1` = `OptionalACK`.
    alarm_behavior_raw: u32,
    /// `LangManagerData` ID for the group's display `Label` (`u32::MAX` if unset).
    pub label_lang_id: u32,
    /// `0` = `None`, `1` = `ReadOnly`, `2` = `Read/Write`.
    alarm_data_sharing_raw: u32,
    cf_save: AlarmCfSaveData,
    batch_print: AlarmPrintData,
    /// `CodeGenID` / display order index.
    pub order: u32,
    alarm_dynamic_enabled: u32,
    alarm_max_dynamic_record_sram: u32,
    /// `0` = `OnActiveState`, `1` = `OnEveryState`.
    alarm_update_dynamic_text_raw: u32,
}

impl AlarmGroupRecord {
    /// Creates a default Vijeo-Designer 6.3 `AlarmGroupRecord` (1135 bytes when serialized).
    pub fn default_new(
        name_id: u32,
        label_lang_id: u32,
        status_lang_ids: [u32; 13],
        order: u32,
    ) -> Self {
        Self {
            group_version: 5,
            group_save_flags: 0,
            history_flag: u32::MAX,
            history_records: Some(100),
            log_flag: u32::MAX,
            log_records: Some(100),
            status_lang_ids,
            touch_version: 1,
            unit_version: 13,
            unit_save_flags: 0,
            name_id,
            counters: Default::default(),
            unit_flag0: 0,
            alarm_behavior_raw: AlarmBehavior::OptionalAck.code(),
            label_lang_id,
            alarm_data_sharing_raw: AlarmDataSharing::None.code(),
            cf_save: AlarmCfSaveData::default_v13("AlarmGroup1"),
            batch_print: AlarmPrintData::default_v13(),
            order,
            alarm_dynamic_enabled: 0,
            alarm_max_dynamic_record_sram: 0,
            alarm_update_dynamic_text_raw: AlarmUpdateDynamicText::OnEveryState.code(),
        }
    }

    /// Parses a single standalone `AlarmGroup` binary record (must consume all `bytes`).
    pub fn parse(bytes: &[u8]) -> VijeoResult<Self> {
        let mut r = Reader::new(bytes);
        let rec = Self::parse_from_reader(&mut r).map_err(VijeoError::Internal)?;
        if r.left() != 0 {
            return Err(VijeoError::Internal(format!(
                "AlarmGroup record had {} trailing unparsed byte(s)",
                r.left()
            )));
        }
        Ok(rec)
    }

    fn parse_from_reader(r: &mut Reader) -> Result<Self, String> {
        let start = r.p;
        let guid = r.bytes(16)?;
        if guid != GUID_ALARM_GROUP {
            return Err(format!("unexpected GUID in AlarmUnits at {start:#x}"));
        }
        let group_version = r.u32()?;
        if group_version != 5 {
            return Err(format!(
                "unsupported AlarmGroup version {group_version} at {start:#x} (expected 5)"
            ));
        }
        let group_save_flags = r.u32()?;
        if (group_save_flags & 1) != 0 {
            return Err(format!(
                "inline clipboard AlarmGroup save_flags={group_save_flags:#x} not supported at {start:#x}"
            ));
        }
        let history_flag = r.u32()?;
        let history_records = if history_flag != 0 {
            Some(r.u16()?)
        } else {
            None
        };
        let log_flag = r.u32()?;
        let log_records = if log_flag != 0 { Some(r.u16()?) } else { None };
        let mut status_lang_ids = [0u32; 13];
        for slot in &mut status_lang_ids {
            *slot = r.u32()?;
        }
        let touch_version = r.u32()?;
        let touch_count = r.u32()?;
        if touch_count != 0 {
            return Err(format!(
                "AlarmGroup touch actions (count={touch_count}) at {start:#x} are not yet supported"
            ));
        }
        let unit_version = r.u32()?;
        if unit_version != 13 {
            return Err(format!(
                "unsupported CAlarmUnit version {unit_version} at {start:#x} (expected 13)"
            ));
        }
        let unit_save_flags = r.u32()?;
        if (unit_save_flags & 1) != 0 {
            return Err(format!(
                "inline clipboard CAlarmUnit save_flags={unit_save_flags:#x} not supported at {start:#x}"
            ));
        }
        let name_id = r.u32()?;
        let mut counters: [(u32, Option<Vec<u8>>); 8] = Default::default();
        for slot in &mut counters {
            let enabled = r.u32()?;
            let expr = if enabled != 0 {
                Some(parse_raw_expr(r)?)
            } else {
                None
            };
            *slot = (enabled, expr);
        }
        let unit_flag0 = r.u32()?;
        let alarm_behavior_raw = r.u32()?;
        let label_lang_id = r.u32()?;
        let alarm_data_sharing_raw = r.u32()?;
        let cf_save = AlarmCfSaveData::parse(r)?;
        let batch_print = AlarmPrintData::parse(r)?;
        let order = r.u32()?;
        let alarm_dynamic_enabled = r.u32()?;
        let alarm_max_dynamic_record_sram = r.u32()?;
        let alarm_update_dynamic_text_raw = r.u32()?;

        Ok(Self {
            group_version,
            group_save_flags,
            history_flag,
            history_records,
            log_flag,
            log_records,
            status_lang_ids,
            touch_version,
            unit_version,
            unit_save_flags,
            name_id,
            counters,
            unit_flag0,
            alarm_behavior_raw,
            label_lang_id,
            alarm_data_sharing_raw,
            cf_save,
            batch_print,
            order,
            alarm_dynamic_enabled,
            alarm_max_dynamic_record_sram,
            alarm_update_dynamic_text_raw,
        })
    }

    /// Serializes this `AlarmGroupRecord` back to exact Vijeo-Designer 6.3 bytes.
    pub fn serialize(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.bytes(&GUID_ALARM_GROUP);
        w.u32(self.group_version);
        w.u32(self.group_save_flags);
        w.u32(self.history_flag);
        if self.history_flag != 0 {
            w.u16(self.history_records.unwrap_or(100));
        }
        w.u32(self.log_flag);
        if self.log_flag != 0 {
            w.u16(self.log_records.unwrap_or(100));
        }
        for id in self.status_lang_ids {
            w.u32(id);
        }
        w.u32(self.touch_version);
        w.u32(0); // touch_count
        w.u32(self.unit_version);
        w.u32(self.unit_save_flags);
        w.u32(self.name_id);
        for (flag, expr) in &self.counters {
            w.u32(*flag);
            if *flag != 0 {
                if let Some(raw) = expr {
                    w.bytes(raw);
                }
            }
        }
        w.u32(self.unit_flag0);
        w.u32(self.alarm_behavior_raw);
        w.u32(self.label_lang_id);
        w.u32(self.alarm_data_sharing_raw);
        self.cf_save.write(&mut w);
        self.batch_print.write(&mut w);
        w.u32(self.order);
        w.u32(self.alarm_dynamic_enabled);
        w.u32(self.alarm_max_dynamic_record_sram);
        w.u32(self.alarm_update_dynamic_text_raw);
        w.o
    }

    pub fn history_records(&self) -> Option<u16> {
        if self.history_flag != 0 {
            self.history_records
        } else {
            None
        }
    }

    pub fn set_history_records(&mut self, value: Option<u16>) {
        match value {
            Some(n) => {
                self.history_flag = u32::MAX;
                self.history_records = Some(n);
            }
            None => {
                self.history_flag = 0;
                self.history_records = None;
            }
        }
    }

    pub fn log_records(&self) -> Option<u16> {
        if self.log_flag != 0 {
            self.log_records
        } else {
            None
        }
    }

    pub fn set_log_records(&mut self, value: Option<u16>) {
        match value {
            Some(n) => {
                self.log_flag = u32::MAX;
                self.log_records = Some(n);
            }
            None => {
                self.log_flag = 0;
                self.log_records = None;
            }
        }
    }

    pub fn alarm_behavior(&self) -> AlarmBehavior {
        AlarmBehavior::from_code(self.alarm_behavior_raw).unwrap_or(AlarmBehavior::OptionalAck)
    }

    pub fn alarm_data_sharing(&self) -> AlarmDataSharing {
        AlarmDataSharing::from_code(self.alarm_data_sharing_raw).unwrap_or(AlarmDataSharing::None)
    }

    pub fn alarm_update_dynamic_text(&self) -> AlarmUpdateDynamicText {
        AlarmUpdateDynamicText::from_code(self.alarm_update_dynamic_text_raw)
            .unwrap_or(AlarmUpdateDynamicText::OnEveryState)
    }

    pub fn save_to_file(&self) -> bool {
        self.cf_save.is_saving_enabled()
    }

    pub fn data_location(&self) -> &str {
        &self.cf_save.save_to.text
    }

    pub fn save_to_subfolder(&self) -> bool {
        self.cf_save.is_save_to_subfolder()
    }

    pub fn auto_increment(&self) -> bool {
        self.cf_save.is_auto_increment()
    }

    pub fn batch_printing(&self) -> bool {
        self.batch_print.printing_enabled == -1
    }

    pub fn label_lang_id_opt(&self) -> Option<u32> {
        (self.label_lang_id != u32::MAX).then_some(self.label_lang_id)
    }

    pub fn status_lang_ids(&self) -> [u32; 13] {
        self.status_lang_ids
    }

    fn to_info(
        &self,
        tagdb_id: Option<u32>,
        name: String,
        lang: Option<&LangTable>,
        variable_count: usize,
    ) -> AlarmGroupInfo {
        let label_lang_id = self.label_lang_id_opt();
        let description = label_lang_id
            .and_then(|id| lang.and_then(|l| l.text(id)))
            .unwrap_or("")
            .to_owned();
        AlarmGroupInfo {
            tagdb_id,
            name_id: self.name_id,
            name,
            description,
            label_lang_id,
            history_records: self.history_records(),
            log_records: self.log_records(),
            alarm_behavior: self.alarm_behavior(),
            save_to_file: self.save_to_file(),
            data_location: self.data_location().to_owned(),
            save_to_subfolder: self.save_to_subfolder(),
            auto_increment: self.auto_increment(),
            batch_printing: self.batch_printing(),
            alarm_data_sharing: self.alarm_data_sharing(),
            alarm_dynamic_enabled: self.alarm_dynamic_enabled != 0,
            alarm_max_dynamic_record_sram: self.alarm_max_dynamic_record_sram,
            alarm_update_dynamic_text: self.alarm_update_dynamic_text(),
            order: self.order,
            variable_count,
        }
    }
}

fn parse_raw_expr(r: &mut Reader) -> Result<Vec<u8>, String> {
    let start = r.p;
    Expr::parse(r)?;
    Ok(r.b[start..r.p].to_vec())
}

// ============================================================================
// AlarmUnitManager & AlarmUnits container parsing
// ============================================================================

#[derive(Debug, Clone)]
struct ParsedAlarmUnitManager {
    ns_group_id: u32,
    unit_count: u32,
    raw: Vec<u8>,
}

impl ParsedAlarmUnitManager {
    fn parse(raw: Vec<u8>) -> VijeoResult<Self> {
        if raw.len() < 0x14 {
            return Err(VijeoError::Internal(format!(
                "AlarmUnitManager too short ({} bytes)",
                raw.len()
            )));
        }
        let ver = u32_at(&raw, 0x00).unwrap_or(0);
        if ver != 14 {
            return Err(VijeoError::Internal(format!(
                "unsupported AlarmUnitManager version {ver} (expected 14)"
            )));
        }
        let ns_group_id = u32_at(&raw, 0x04).unwrap_or(0);
        let unit_count = u32_at(&raw, 0x10).unwrap_or(0);
        Ok(Self {
            ns_group_id,
            unit_count,
            raw,
        })
    }

    fn with_unit_count(&self, new_count: u32) -> Vec<u8> {
        let mut out = self.raw.clone();
        out[0x10..0x14].copy_from_slice(&new_count.to_le_bytes());
        out
    }
}

#[derive(Debug, Clone)]
enum ParsedAlarmUnit {
    Group {
        #[cfg_attr(not(test), allow(dead_code))]
        start: usize,
        #[cfg_attr(not(test), allow(dead_code))]
        end: usize,
        record: Box<AlarmGroupRecord>,
    },
    Other {
        #[cfg_attr(not(test), allow(dead_code))]
        start: usize,
        #[cfg_attr(not(test), allow(dead_code))]
        end: usize,
        raw: Vec<u8>,
    },
}

impl ParsedAlarmUnit {
    #[cfg(test)]
    fn span(&self) -> (usize, usize) {
        match self {
            Self::Group { start, end, .. } | Self::Other { start, end, .. } => (*start, *end),
        }
    }

    fn serialize(&self) -> Vec<u8> {
        match self {
            Self::Group { record, .. } => record.serialize(),
            Self::Other { raw, .. } => raw.clone(),
        }
    }

    fn as_group(&self) -> Option<&AlarmGroupRecord> {
        match self {
            Self::Group { record, .. } => Some(record),
            Self::Other { .. } => None,
        }
    }

    fn as_group_mut(&mut self) -> Option<&mut AlarmGroupRecord> {
        match self {
            Self::Group { record, .. } => Some(record),
            Self::Other { .. } => None,
        }
    }
}

fn parse_alarm_units(data: &[u8], expected_count: u32) -> VijeoResult<(Vec<ParsedAlarmUnit>, usize)> {
    let mut r = Reader::new(data);
    let mut units = Vec::with_capacity(expected_count as usize);
    for idx in 0..expected_count as usize {
        if r.left() < 16 {
            return Err(VijeoError::Internal(format!(
                "AlarmUnits truncated at unit {idx}/{expected_count} (offset {:#x})",
                r.p
            )));
        }
        let guid = &data[r.p..r.p + 16];
        if guid == GUID_ALARM_GROUP {
            let start = r.p;
            let record = AlarmGroupRecord::parse_from_reader(&mut r)
                .map_err(|e| VijeoError::Internal(format!("AlarmUnits[{idx}]: {e}")))?;
            units.push(ParsedAlarmUnit::Group {
                start,
                end: r.p,
                record: Box::new(record),
            });
        } else if guid == GUID_ALARM_CATEGORY {
            let start = r.p;
            // Locate the next GUID_ALARM_GROUP or GUID_ALARM_CATEGORY if more units follow.
            let next_off = if idx + 1 < expected_count as usize {
                let tail = &data[start + 16..];
                let next_grp = tail.windows(16).position(|w| w == GUID_ALARM_GROUP);
                let next_cat = tail.windows(16).position(|w| w == GUID_ALARM_CATEGORY);
                match (next_grp, next_cat) {
                    (Some(a), Some(b)) => start + 16 + a.min(b),
                    (Some(a), None) | (None, Some(a)) => start + 16 + a,
                    (None, None) => {
                        return Err(VijeoError::Internal(format!(
                            "AlarmUnits[{idx}]: start of next unit not found after AlarmCategory at {start:#x}"
                        )));
                    }
                }
            } else {
                data.len()
            };
            r.p = next_off;
            units.push(ParsedAlarmUnit::Other {
                start,
                end: next_off,
                raw: data[start..next_off].to_vec(),
            });
        } else {
            return Err(VijeoError::Internal(format!(
                "AlarmUnits[{idx}]: unknown GUID at offset {:#x}",
                r.p
            )));
        }
    }
    Ok((units, r.p))
}

fn serialize_alarm_units(units: &[ParsedAlarmUnit]) -> Vec<u8> {
    let mut out = Vec::new();
    for u in units {
        out.extend_from_slice(&u.serialize());
    }
    out
}

fn build_default_alarm_group(
    name_id: u32,
    label_lang_id: u32,
    status_lang_ids: [u32; 13],
    order: u32,
) -> Vec<u8> {
    AlarmGroupRecord::default_new(name_id, label_lang_id, status_lang_ids, order).serialize()
}

// ============================================================================
// CFB / .vdz / TagDatabase helpers
// ============================================================================

fn find_target_stream_opt(cfb: &Cfb, target_index: usize, suffix: &str) -> VijeoResult<Option<String>> {
    let storage = swx::target_storages(cfb)
        .into_iter()
        .nth(target_index)
        .ok_or_else(|| VijeoError::Internal(format!("target index {target_index} out of range")))?;
    let base = format!("/Targets/{storage}");
    let entries = cfb
        .walk_storage(&base)
        .map_err(|e| VijeoError::Internal(format!("walk {base}: {e}")))?;
    Ok(entries
        .filter(|e| e.is_stream())
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .find(|p| p.ends_with(suffix)))
}

fn find_target_stream(cfb: &Cfb, target_index: usize, suffix: &str) -> VijeoResult<String> {
    let storage = swx::target_storages(cfb)
        .into_iter()
        .nth(target_index)
        .ok_or_else(|| VijeoError::Internal(format!("target index {target_index} out of range")))?;
    let base = format!("/Targets/{storage}");
    find_target_stream_opt(cfb, target_index, suffix)?
        .ok_or_else(|| VijeoError::Internal(format!("stream {suffix} not found in {base}")))
}

fn open_cfb_from_vdz_bytes(vdz_bytes: &[u8]) -> VijeoResult<Cfb> {
    let mut zip = zip::ZipArchive::new(Cursor::new(vdz_bytes))
        .map_err(|e| VijeoError::Internal(format!("invalid .vdz ZIP archive: {e}")))?;
    let swx_name = zip
        .file_names()
        .find(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf"))
        .map(str::to_owned)
        .ok_or_else(|| VijeoError::Internal("the .vdz archive does not contain a .SwxCF file".into()))?;
    let mut buf = Vec::new();
    zip.by_name(&swx_name)
        .and_then(|mut f| {
            f.read_to_end(&mut buf)?;
            Ok(())
        })
        .map_err(|e| VijeoError::Internal(format!("failed to read {swx_name} from .vdz: {e}")))?;
    CompoundFile::open(Cursor::new(buf))
        .map_err(|e| VijeoError::Internal(format!("{swx_name} is not a valid OLE compound file: {e}")))
}

fn repack_vdz_bytes(orig_vdz_bytes: &[u8], new_swx: &[u8]) -> VijeoResult<Vec<u8>> {
    let mut za = zip::ZipArchive::new(Cursor::new(orig_vdz_bytes))
        .map_err(|e| VijeoError::Internal(format!("invalid .vdz ZIP archive: {e}")))?;
    let is_swx = |n: &str| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf");
    let mut out_buf = Cursor::new(Vec::with_capacity(orig_vdz_bytes.len()));
    {
        let mut zw = zip::ZipWriter::new(&mut out_buf);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(1));
        let mut replaced = false;
        for i in 0..za.len() {
            let f = za
                .by_index_raw(i)
                .map_err(|e| VijeoError::Internal(format!("failed to read .vdz entry {i}: {e}")))?;
            let ename = f.name().to_owned();
            if is_swx(&ename) && !replaced {
                drop(f);
                zw.start_file(ename, opts)
                    .map_err(|e| VijeoError::Internal(format!("failed to write .SwxCF entry: {e}")))?;
                zw.write_all(new_swx)
                    .map_err(|e| VijeoError::Internal(format!("failed to write .SwxCF bytes: {e}")))?;
                replaced = true;
            } else {
                zw.raw_copy_file(f)
                    .map_err(|e| VijeoError::Internal(format!("failed to copy .vdz entry {ename}: {e}")))?;
            }
        }
        if !replaced {
            return Err(VijeoError::Internal("the .vdz archive does not contain a .SwxCF file".into()));
        }
        zw.finish()
            .map_err(|e| VijeoError::Internal(format!("failed to finalize .vdz archive: {e}")))?;
    }
    Ok(out_buf.into_inner())
}

/// Reads the `(tagdb_id, name_id, name)` entries from block `4010` section `0x4D` of the active target.
fn tagdb_alarm_group_entries(db: &TagDb) -> Vec<(u32, u32, String)> {
    let mut out = Vec::new();
    let k = db.active;
    let (Some(&g0), Some(&g1)) = (
        find_all(&db.b, &class_header(CLS_GROUPS)).get(k),
        find_all(&db.b, &class_header(CLS_FOLDERS)).get(k),
    ) else {
        return out;
    };
    if g1 <= g0 + 16 {
        return out;
    }
    let Some(n_sections) = u32_at(&db.b, g0 + 12) else {
        return out;
    };
    let mut p = g0 + 16;
    for _ in 0..n_sections {
        let (Some(kind), Some(count)) = (u32_at(&db.b, p), u32_at(&db.b, p + 4)) else {
            break;
        };
        p += 8;
        for _ in 0..count {
            let (Some(id), Some(name_id), Some(chars)) = (
                u32_at(&db.b, p),
                u32_at(&db.b, p + 4),
                u32_at(&db.b, p + 8).map(|c| c as usize),
            ) else {
                return out;
            };
            let entry_end = p + 12 + 2 * chars;
            if entry_end > g1 {
                return out;
            }
            if kind == prop::ALARM_GROUP && id != 0 && chars > 0 {
                if let Some(name) = utf16(&db.b[p + 12..entry_end]) {
                    if !name.is_empty() && name != "None" {
                        out.push((id, name_id, name));
                    }
                }
            }
            p = entry_end;
        }
    }
    out
}

/// Counts non-system variables (including structure elements) referencing each `tagdb_id`.
fn count_variables_by_alarm_group(db: &TagDb) -> BTreeMap<u32, usize> {
    let mut counts: BTreeMap<u32, usize> = BTreeMap::new();
    for v in &db.vars {
        if v.system {
            continue;
        }
        if let Some(gid) = get(&v.props, prop::ALARM_GROUP).and_then(Prop::int) {
            *counts.entry(gid).or_default() += 1;
        }
        for e in db.elements(v) {
            if let Some(gid) = get(&e.props, prop::ALARM_GROUP).and_then(Prop::int) {
                *counts.entry(gid).or_default() += 1;
            }
        }
    }
    counts
}

/// Lists all non-system variable and structure-element names referencing `tagdb_id`.
fn variables_referencing_alarm_group(db: &TagDb, tagdb_id: u32) -> Vec<String> {
    let mut refs = Vec::new();
    for v in &db.vars {
        if v.system {
            continue;
        }
        if get(&v.props, prop::ALARM_GROUP).and_then(Prop::int) == Some(tagdb_id) {
            refs.push(v.name.clone());
        }
        let code = get(&v.props, prop::TYPE).and_then(Prop::int);
        let ty = code.and_then(|c| db.types.iter().find(|t| t.key == c));
        for e in db.elements(v) {
            if get(&e.props, prop::ALARM_GROUP).and_then(Prop::int) == Some(tagdb_id) {
                let member = ty
                    .and_then(|t| t.members.iter().find(|m| m.0 == e.index))
                    .map(|m| m.1.clone())
                    .unwrap_or_else(|| e.index.to_string());
                refs.push(format!("{}.{member}", v.name));
            }
        }
    }
    refs.sort();
    refs
}

/// Unbinds `prop::ALARM_GROUP` on every non-system variable and structure element matching `tagdb_id`.
fn unbind_alarm_group_from_variables(db: &mut TagDb, tagdb_id: u32) -> Result<Vec<String>, String> {
    let mut unbound = Vec::new();

    // 1. Collect top-level variable IDs to unbind.
    let top_targets: Vec<(u32, String)> = db
        .vars
        .iter()
        .filter(|v| !v.system)
        .filter(|v| get(&v.props, prop::ALARM_GROUP).and_then(Prop::int) == Some(tagdb_id))
        .map(|v| (v.id, v.name.clone()))
        .collect();

    for (vid, vname) in top_targets {
        let mut props = db
            .vars
            .iter()
            .find(|v| v.id == vid)
            .ok_or_else(|| format!("variable #{vid} disappeared during unbind"))?
            .props
            .clone();
        props.retain(|p| p.id != prop::ALARM_GROUP);
        db.replace_var_props(vid, props)?;
        unbound.push(vname);
    }

    // 2. Collect structure element splices (applied back-to-front so offsets stay valid).
    let mut elem_splices: Vec<(usize, usize, Vec<u8>, String)> = Vec::new();
    for v in &db.vars {
        if v.system {
            continue;
        }
        let code = get(&v.props, prop::TYPE).and_then(Prop::int);
        let ty = code.and_then(|c| db.types.iter().find(|t| t.key == c));
        for e in db.elements(v) {
            if get(&e.props, prop::ALARM_GROUP).and_then(Prop::int) == Some(tagdb_id) {
                let member = ty
                    .and_then(|t| t.members.iter().find(|m| m.0 == e.index))
                    .map(|m| m.1.clone())
                    .unwrap_or_else(|| e.index.to_string());
                let mut new_props = e.props.clone();
                new_props.retain(|p| p.id != prop::ALARM_GROUP);
                let enc = encode_props(&new_props);
                elem_splices.push((e.at + 12, e.props_end, enc, format!("{}.{member}", v.name)));
            }
        }
    }
    elem_splices.sort_by_key(|(start, _, _, _)| *start);
    for (start, end, enc, ename) in elem_splices.into_iter().rev() {
        let delta = enc.len() as isize - (end - start) as isize;
        splice(&mut db.b, start, end, &enc);
        db.shift_b(end, delta);
        unbound.push(ename);
    }

    if !unbound.is_empty() {
        db.reindex()?;
        unbound.sort();
    }
    Ok(unbound)
}

/// Removes an alarm group entry from `TagDatabase` block `4010` section `0x4D` (never removing
/// sentinel `id == 0`) and removes its `NameServer` entry if present.
fn remove_alarm_group_from_db(
    db: &mut TagDb,
    tagdb_id: Option<u32>,
    name_id: u32,
) -> Result<(), String> {
    if let Some(target_id) = tagdb_id {
        let k = db.active;
        let g0 = *find_all(&db.b, &class_header(CLS_GROUPS))
            .get(k)
            .ok_or("block 4010 not found")?;
        let g1 = *find_all(&db.b, &class_header(CLS_FOLDERS))
            .get(k)
            .ok_or("block 4011 not found")?;
        if g1 <= g0 + 16 {
            return Err("invalid 4010/4011 block".into());
        }
        let n_sections = u32_at(&db.b, g0 + 12).ok_or("truncated 4010 header")?;
        let mut p = g0 + 16;
        let mut count_at: Option<(usize, u32)> = None;
        let mut found: Option<(usize, usize)> = None;
        for _ in 0..n_sections {
            let kind = u32_at(&db.b, p).ok_or("truncated 4010 section")?;
            let count = u32_at(&db.b, p + 4).ok_or("truncated 4010 section")?;
            if kind == prop::ALARM_GROUP {
                count_at = Some((p + 4, count));
            }
            p += 8;
            for _ in 0..count {
                let entry_start = p;
                let id = u32_at(&db.b, p).ok_or("truncated 4010 entry")?;
                let chars = u32_at(&db.b, p + 8).ok_or("truncated 4010 entry")? as usize;
                let entry_end = p + 12 + 2 * chars;
                if entry_end > g1 {
                    return Err("4010 entry out of bounds".into());
                }
                if kind == prop::ALARM_GROUP && id != 0 && id == target_id {
                    found = Some((entry_start, entry_end));
                }
                p = entry_end;
            }
        }
        if let (Some((cnt_pos, old_cnt)), Some((start, end))) = (count_at, found) {
            let delta = -((end - start) as isize);
            splice(&mut db.b, start, end, &[]);
            put_u32(&mut db.b, cnt_pos, old_cnt.saturating_sub(1));
            db.shift_b(end, delta);
            if let Some(m) = db.groups.get_mut("alarm") {
                m.remove(&target_id);
            }
        }
    }

    if name_id != 0 && name_id != u32::MAX && db.names.node_with_entry(name_id).is_some() {
        db.ns_remove_entry(name_id)?;
    }

    db.reindex()?;
    Ok(())
}

fn validate_record_limit(field: &str, value: u16) -> VijeoResult<()> {
    if !(MIN_ALARM_RECORDS..=MAX_ALARM_RECORDS).contains(&value) {
        return Err(VijeoError::invalid(
            field,
            format!("{field} must be between {MIN_ALARM_RECORDS} and {MAX_ALARM_RECORDS}, got {value}"),
        ));
    }
    Ok(())
}

fn validate_alarm_group_name(name: &str) -> VijeoResult<()> {
    if name.is_empty() || name.eq_ignore_ascii_case("None") || name.chars().any(char::is_control) {
        return Err(VijeoError::invalid(
            "new_name",
            format!("invalid alarm group name: \"{name}\""),
        ));
    }
    Ok(())
}

/// Resolves an `AlarmGroupRecord`'s canonical `(tagdb_id, name)` from `TagDatabase` and `NameServer`.
fn resolve_group_identity(
    rec: &AlarmGroupRecord,
    db: &TagDb,
    entries_4010: &[(u32, u32, String)],
) -> (Option<u32>, String) {
    let ns_name = db.names.name(rec.name_id).map(str::to_owned);
    if let Some((tid, _, tname)) = entries_4010.iter().find(|(_, nid, _)| *nid == rec.name_id) {
        return (Some(*tid), ns_name.unwrap_or_else(|| tname.clone()));
    }
    if let Some(ref nm) = ns_name {
        if let Some((tid, _, _)) = entries_4010
            .iter()
            .find(|(_, _, tname)| tname.eq_ignore_ascii_case(nm))
        {
            return (Some(*tid), nm.clone());
        }
        return (None, nm.clone());
    }
    (None, format!("#{}", rec.name_id))
}

// ============================================================================
// Public API — Add (existing)
// ============================================================================

/// Adds a new alarm group offline to `target_index`, mutating an already-open `TagDb` and
/// `LangTable` as well as writing `Alarms/AlarmUnitManager` and `Alarms/AlarmUnits` in `cfb`.
///
/// The caller is responsible for flushing `db.b` (`/Services/TagDatabase`), `db.ns`
/// (`/Services/NameServer`), and `lang.b` (`LangManagerData`) back to `cfb` (or use
/// [`add_alarm_group`] which handles all five streams automatically).
pub fn add_alarm_group_on_db(
    cfb: &mut Cfb,
    db: &mut TagDb,
    lang: &mut LangTable,
    target_index: usize,
    name: &str,
) -> VijeoResult<AlarmGroupAdded> {
    let name = name.trim();
    if db.active != target_index {
        db.select(target_index)?;
    }

    let mgr_path = find_target_stream(cfb, target_index, "/Alarms/AlarmUnitManager")?;
    let units_path = find_target_stream(cfb, target_index, "/Alarms/AlarmUnits")?;

    let mgr_bytes = swx::stream(cfb, &mgr_path)
        .ok_or_else(|| VijeoError::Internal(format!("could not read {mgr_path}")))?;
    let units_bytes = swx::stream(cfb, &units_path)
        .ok_or_else(|| VijeoError::Internal(format!("could not read {units_path}")))?;

    let mgr = ParsedAlarmUnitManager::parse(mgr_bytes)?;
    let (units, active_end) = parse_alarm_units(&units_bytes, mgr.unit_count)?;

    // Register in NameServer and TagDatabase 4010 section 0x4D (validates name & uniqueness).
    let (tagdb_id, name_id) = db
        .add_alarm_group_entry(mgr.ns_group_id, name)
        .map_err(VijeoError::Internal)?;

    // Allocate display label + 13 status labels in LangManagerData.
    let label_lang_id = lang.add(name).map_err(VijeoError::Internal)?;
    let mut status_lang_ids = [0u32; 13];
    for (slot, label) in status_lang_ids.iter_mut().zip(ALARM_STATUS_LABELS.iter()) {
        *slot = lang.add(label).map_err(VijeoError::Internal)?;
    }

    // Choose next sequential order index.
    let next_order = units
        .iter()
        .filter_map(|u| u.as_group().map(|g| g.order))
        .max()
        .map(|m| m.saturating_add(1))
        .unwrap_or(0);

    let new_unit = build_default_alarm_group(name_id, label_lang_id, status_lang_ids, next_order);
    let mut new_units = Vec::with_capacity(active_end + new_unit.len());
    new_units.extend_from_slice(&units_bytes[..active_end]);
    new_units.extend_from_slice(&new_unit);

    let new_mgr = mgr.with_unit_count(mgr.unit_count + 1);
    swx::write_stream(cfb, &mgr_path, &new_mgr)?;
    swx::write_stream(cfb, &units_path, &new_units)?;

    Ok(AlarmGroupAdded {
        tagdb_id,
        name_id,
        label_lang_id,
        name: name.to_owned(),
    })
}

/// Adds a new alarm group offline to `target_index` in `cfb`, updating all five required streams:
/// `/Services/NameServer`, `/Services/TagDatabase`, `LangManager/LangManagerData`,
/// `Alarms/AlarmUnitManager`, and `Alarms/AlarmUnits`.
pub fn add_alarm_group(cfb: &mut Cfb, target_index: usize, name: &str) -> VijeoResult<AlarmGroupAdded> {
    let tagdb_bytes = swx::stream(cfb, "/Services/TagDatabase")
        .ok_or_else(|| VijeoError::Internal("missing /Services/TagDatabase".into()))?;
    let ns_bytes = swx::stream(cfb, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("missing /Services/NameServer".into()))?;
    let lang_path = find_target_stream(cfb, target_index, "/LangManager/LangManagerData")?;
    let lang_bytes = swx::stream(cfb, &lang_path)
        .ok_or_else(|| VijeoError::Internal(format!("could not read {lang_path}")))?;

    let mut db = TagDb::parse(tagdb_bytes, ns_bytes)?;
    let mut lang = LangTable::parse(lang_bytes).map_err(VijeoError::Internal)?;

    let added = add_alarm_group_on_db(cfb, &mut db, &mut lang, target_index, name)?;

    swx::write_stream(cfb, "/Services/TagDatabase", &db.b)?;
    swx::write_stream(cfb, "/Services/NameServer", &db.ns)?;
    swx::write_stream(cfb, &lang_path, &lang.b)?;

    Ok(added)
}

// ============================================================================
// Public API — List / Inspect
// ============================================================================

// Category links are scoped by target even when two targets use identical group names.
fn category_members(db: &TagDb, raw: &[u8], target: &str) -> Option<(String, Vec<String>)> {
    if !raw.starts_with(&GUID_ALARM_CATEGORY) {
        return None;
    }
    let targets = u32_at(raw, 25).filter(|n| *n <= 64)?;
    let mut p = 29;
    let mut groups = Vec::new();
    for _ in 0..targets {
        let (name, end) = swx::lp_at(raw, p)?;
        let count = u32_at(raw, end).filter(|n| *n <= 256)?;
        p = end + 4;
        for _ in 0..count {
            let id = u32_at(raw, p)?;
            let (label, end) = swx::lp_at(raw, p + 4)?;
            if name.eq_ignore_ascii_case(target) {
                let group = db.names.name(id).unwrap_or(&label);
                groups.push(group.to_ascii_lowercase());
            }
            p = end;
        }
    }
    let category = db.names.name(u32_at(raw, p + 8)?)?;
    Some((category.to_ascii_lowercase(), groups))
}

/// Reuse the selected target and its streams during offline validation.
pub(crate) struct AlarmRetention {
    pub id: u32,
    pub mode: AlarmBehavior,
    pub history: Option<u16>,
    pub log: Option<u16>,
    pub save: bool,
}

/// Version 14 stores BackupAlarmGroup independently of the per-group CSV settings.
pub(crate) fn alarm_backup(manager: &[u8]) -> Option<bool> {
    if manager.len() < 20 || u32_at(manager, 0)? != 14 {
        return None;
    }
    match u32_at(manager, 8)? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

pub fn read_alarm_backup(cfb: &mut Cfb, target_index: usize) -> VijeoResult<Option<bool>> {
    let Some(path) = find_target_stream_opt(cfb, target_index, "/Alarms/AlarmUnitManager")? else {
        return Ok(None);
    };
    Ok(swx::stream(cfb, &path).as_deref().and_then(alarm_backup))
}

pub(crate) fn alarm_behaviors(
    db: &TagDb,
    manager: &[u8],
    units: &[u8],
    target: &str,
    categories: &mut BTreeMap<String, Vec<String>>,
) -> VijeoResult<Vec<AlarmRetention>> {
    let count = ParsedAlarmUnitManager::parse(manager.to_vec())?.unit_count;
    if count as usize > units.len() / 16 {
        return Err(VijeoError::Internal("AlarmUnits shorter than declared record count".into()));
    }
    let (records, _) = parse_alarm_units(units, count)?;
    let entries = tagdb_alarm_group_entries(db);
    for unit in &records {
        if let ParsedAlarmUnit::Other { raw, .. } = unit {
            if let Some((name, members)) = category_members(db, raw, target) {
                categories.insert(name, members);
            }
        }
    }
    Ok(records.iter().filter_map(|unit| {
        let record = unit.as_group()?;
        let (id, _) = resolve_group_identity(record, db, &entries);
        Some(AlarmRetention {
            id: id?,
            mode: record.alarm_behavior(),
            history: record.history_records(),
            log: record.log_records(),
            save: record.save_to_file(),
        })
    }).collect())
}

/// Reads all standard `AlarmGroup` definitions for `target_index` from an already-open `.SwxCF` CFB.
pub fn read_alarm_groups(cfb: &mut Cfb, target_index: usize) -> VijeoResult<Vec<AlarmGroupInfo>> {
    let Some(mgr_path) = find_target_stream_opt(cfb, target_index, "/Alarms/AlarmUnitManager")? else {
        return Ok(Vec::new());
    };
    let Some(mgr_bytes) = swx::stream(cfb, &mgr_path) else {
        return Ok(Vec::new());
    };
    let mgr = ParsedAlarmUnitManager::parse(mgr_bytes)?;
    if mgr.unit_count == 0 {
        return Ok(Vec::new());
    }

    let units_path = find_target_stream(cfb, target_index, "/Alarms/AlarmUnits")?;
    let units_bytes = swx::stream(cfb, &units_path)
        .ok_or_else(|| VijeoError::Internal(format!("could not read {units_path}")))?;
    let (units, _) = parse_alarm_units(&units_bytes, mgr.unit_count)?;

    let tagdb_bytes = swx::stream(cfb, "/Services/TagDatabase")
        .ok_or_else(|| VijeoError::Internal("missing /Services/TagDatabase".into()))?;
    let ns_bytes = swx::stream(cfb, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("missing /Services/NameServer".into()))?;
    let mut db = TagDb::parse(tagdb_bytes, ns_bytes)?;
    if db.active != target_index {
        db.select(target_index)?;
    }

    let lang = find_target_stream_opt(cfb, target_index, "/LangManager/LangManagerData")?
        .and_then(|p| swx::stream(cfb, &p))
        .and_then(|b| LangTable::parse(b).ok());

    let entries_4010 = tagdb_alarm_group_entries(&db);
    let var_counts = count_variables_by_alarm_group(&db);

    let mut out = Vec::new();
    for unit in &units {
        let Some(rec) = unit.as_group() else {
            continue;
        };
        let (tagdb_id, name) = resolve_group_identity(rec, &db, &entries_4010);
        let variable_count = tagdb_id
            .and_then(|id| var_counts.get(&id).copied())
            .unwrap_or(0);
        out.push(rec.to_info(tagdb_id, name, lang.as_ref(), variable_count));
    }
    Ok(out)
}

/// Lists all standard `AlarmGroup` definitions in target `target_index` of a `.vdz` archive.
pub fn list_alarm_groups_for_target(
    vdz_bytes: &[u8],
    target_index: usize,
) -> VijeoResult<Vec<AlarmGroupInfo>> {
    let mut cfb = open_cfb_from_vdz_bytes(vdz_bytes)?;
    read_alarm_groups(&mut cfb, target_index)
}

/// Lists all standard `AlarmGroup` definitions in the primary target (target `0`) of a `.vdz` archive.
pub fn list_alarm_groups(vdz_bytes: &[u8]) -> VijeoResult<Vec<AlarmGroupInfo>> {
    list_alarm_groups_for_target(vdz_bytes, 0)
}

// ============================================================================
// Public API — Edit
// ============================================================================

/// Edits an existing alarm group on `target_index` in an already-open `.SwxCF` CFB.
///
/// Updates `Alarms/AlarmUnits` and, when `new_name` or `description` are provided, also updates
/// `/Services/TagDatabase`, `/Services/NameServer`, and `LangManager/LangManagerData`.
/// Variable `prop::ALARM_GROUP` references store the numeric `tagdb_id`, which is preserved
/// across renames so all bound variables stay linked to the renamed group.
pub fn edit_alarm_group_cfb(
    cfb: &mut Cfb,
    target_index: usize,
    name: &str,
    changes: &AlarmGroupChanges,
) -> VijeoResult<AlarmGroupInfo> {
    let lookup_name = name.trim();
    if lookup_name.is_empty() {
        return Err(VijeoError::invalid("name", "alarm group name cannot be empty"));
    }

    // Validate numeric limits and rename target upfront before mutating any stream.
    if let Some(Some(n)) = changes.history_records {
        validate_record_limit("history_records", n)?;
    }
    if let Some(Some(n)) = changes.log_records {
        validate_record_limit("log_records", n)?;
    }
    let trimmed_new_name = match changes.new_name.as_deref() {
        Some(n) => {
            let t = n.trim();
            validate_alarm_group_name(t)?;
            Some(t)
        }
        None => None,
    };

    let mgr_path = find_target_stream(cfb, target_index, "/Alarms/AlarmUnitManager")?;
    let units_path = find_target_stream(cfb, target_index, "/Alarms/AlarmUnits")?;
    let lang_path = find_target_stream(cfb, target_index, "/LangManager/LangManagerData")?;

    let mgr_bytes = swx::stream(cfb, &mgr_path)
        .ok_or_else(|| VijeoError::Internal(format!("could not read {mgr_path}")))?;
    let units_bytes = swx::stream(cfb, &units_path)
        .ok_or_else(|| VijeoError::Internal(format!("could not read {units_path}")))?;
    let tagdb_bytes = swx::stream(cfb, "/Services/TagDatabase")
        .ok_or_else(|| VijeoError::Internal("missing /Services/TagDatabase".into()))?;
    let ns_bytes = swx::stream(cfb, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("missing /Services/NameServer".into()))?;
    let lang_bytes = swx::stream(cfb, &lang_path)
        .ok_or_else(|| VijeoError::Internal(format!("could not read {lang_path}")))?;

    let mgr = ParsedAlarmUnitManager::parse(mgr_bytes)?;
    let (mut units, _) = parse_alarm_units(&units_bytes, mgr.unit_count)?;
    let mut db = TagDb::parse(tagdb_bytes, ns_bytes)?;
    if db.active != target_index {
        db.select(target_index)?;
    }
    let mut lang = LangTable::parse(lang_bytes).map_err(VijeoError::Internal)?;

    let entries_4010 = tagdb_alarm_group_entries(&db);
    let mut available_names = Vec::new();
    let mut match_idx: Option<(usize, Option<u32>, String)> = None;
    for (idx, unit) in units.iter().enumerate() {
        let Some(rec) = unit.as_group() else {
            continue;
        };
        let (tid, gname) = resolve_group_identity(rec, &db, &entries_4010);
        if gname.eq_ignore_ascii_case(lookup_name) {
            match_idx = Some((idx, tid, gname.clone()));
        }
        available_names.push(gname);
    }

    let Some((unit_idx, tagdb_id, current_name)) = match_idx else {
        let hint = vijeo_core::format_suggestions(
            lookup_name,
            available_names.iter().map(String::as_str),
        );
        return Err(VijeoError::invalid(
            "name",
            format!(
                "alarm group \"{lookup_name}\" not found (available: {}){hint}",
                available_names.join(", ")
            ),
        ));
    };

    let mut db_dirty = false;
    let mut lang_dirty = false;
    let mut final_name = current_name.clone();

    // 1. Handle rename in TagDatabase block 4010 + NameServer (tagdb_id stays identical, so
    //    variable prop::ALARM_GROUP references automatically point to the new name).
    if let Some(new_name) = trimmed_new_name {
        if new_name != current_name {
            let rec_name_id = units[unit_idx].as_group().unwrap().name_id;
            // Check NameServer collision in the alarms node against any other entry.
            if let Some(ns_node) = db.names.node_of_group(mgr.ns_group_id) {
                let collides = db.names.nodes[ns_node]
                    .entries
                    .iter()
                    .any(|(eid, ename, _, _)| *eid != rec_name_id && ename.eq_ignore_ascii_case(new_name));
                if collides {
                    return Err(VijeoError::invalid(
                        "new_name",
                        format!("alarm group \"{new_name}\" already exists"),
                    ));
                }
            }
            if tagdb_id.is_some() {
                db.rename_alarm_group(&current_name, new_name)
                    .map_err(VijeoError::Internal)?;
            } else if db.names.node_with_entry(rec_name_id).is_some() {
                db.ns_set_entry(rec_name_id, new_name)
                    .map_err(VijeoError::Internal)?;
                db.reindex().map_err(VijeoError::Internal)?;
            }
            db_dirty = true;
            final_name = new_name.to_owned();
        }
    }

    // 2. Apply AlarmGroupRecord + LangManagerData edits.
    let rec = units[unit_idx].as_group_mut().unwrap();

    if let Some(ref desc) = changes.description {
        if let Some(lid) = rec.label_lang_id_opt() {
            if lang.text(lid).is_some() {
                lang.set(lid, desc).map_err(VijeoError::Internal)?;
            } else {
                let new_lid = lang.add(desc).map_err(VijeoError::Internal)?;
                rec.label_lang_id = new_lid;
            }
        } else {
            let new_lid = lang.add(desc).map_err(VijeoError::Internal)?;
            rec.label_lang_id = new_lid;
        }
        lang_dirty = true;
    }

    if let Some(hr) = changes.history_records {
        rec.set_history_records(hr);
    }
    if let Some(lr) = changes.log_records {
        rec.set_log_records(lr);
    }
    if let Some(behavior) = changes.alarm_behavior {
        rec.alarm_behavior_raw = behavior.code();
    }
    if let Some(stf) = changes.save_to_file {
        rec.cf_save.set_saving_enabled(stf);
    }
    if let Some(ref loc) = changes.data_location {
        rec.cf_save.save_to = RawBstr::from_str(loc);
    }
    if changes.auto_increment.is_some() || changes.save_to_subfolder.is_some() {
        let auto_inc = changes.auto_increment.unwrap_or_else(|| rec.auto_increment());
        let subfolder = changes
            .save_to_subfolder
            .unwrap_or_else(|| rec.save_to_subfolder());
        rec.cf_save.set_cf_flags(auto_inc, subfolder);
    }
    if let Some(sharing) = changes.alarm_data_sharing {
        rec.alarm_data_sharing_raw = sharing.code();
    }
    if let Some(dyn_en) = changes.alarm_dynamic_enabled {
        rec.alarm_dynamic_enabled = u32::from(dyn_en);
    }
    if let Some(upd) = changes.alarm_update_dynamic_text {
        rec.alarm_update_dynamic_text_raw = upd.code();
    }

    let var_counts = count_variables_by_alarm_group(&db);
    let variable_count = tagdb_id
        .and_then(|id| var_counts.get(&id).copied())
        .unwrap_or(0);
    let updated_info = rec.to_info(tagdb_id, final_name, Some(&lang), variable_count);

    // 3. Persist updated streams.
    let new_units = serialize_alarm_units(&units);
    swx::write_stream(cfb, &units_path, &new_units)?;
    if db_dirty {
        swx::write_stream(cfb, "/Services/TagDatabase", &db.b)?;
        swx::write_stream(cfb, "/Services/NameServer", &db.ns)?;
    }
    if lang_dirty {
        swx::write_stream(cfb, &lang_path, &lang.b)?;
    }

    Ok(updated_info)
}

/// Edits an existing alarm group in target `target_index` of a `.vdz` archive, returning
/// `(updated_vdz_bytes, updated_alarm_group_info)`.
pub fn edit_alarm_group_for_target(
    vdz_bytes: &[u8],
    target_index: usize,
    name: &str,
    changes: &AlarmGroupChanges,
) -> VijeoResult<(Vec<u8>, AlarmGroupInfo)> {
    let mut cfb = open_cfb_from_vdz_bytes(vdz_bytes)?;
    let info = edit_alarm_group_cfb(&mut cfb, target_index, name, changes)?;
    let new_swx = swx::into_bytes(cfb)?;
    let out_vdz = repack_vdz_bytes(vdz_bytes, &new_swx)?;
    Ok((out_vdz, info))
}

/// Edits an existing alarm group in the primary target (target `0`) of a `.vdz` archive,
/// returning `(updated_vdz_bytes, updated_alarm_group_info)`.
pub fn edit_alarm_group(
    vdz_bytes: &[u8],
    name: &str,
    changes: &AlarmGroupChanges,
) -> VijeoResult<(Vec<u8>, AlarmGroupInfo)> {
    edit_alarm_group_for_target(vdz_bytes, 0, name, changes)
}

// ============================================================================
// Public API — Delete
// ============================================================================

/// Deletes an alarm group from `target_index` in an already-open `.SwxCF` CFB.
///
/// - Checks whether any non-system variables (or structure elements) reference the alarm group.
/// - If referenced and `!force`, returns an error listing the referencing variables without
///   mutating any stream.
/// - If `force` is `true`, unbinds `prop::ALARM_GROUP` on all referencing variables (setting
///   their alarm group to `None`, matching Vijeo-Designer 6.3 behavior), removes the group from
///   `TagDatabase` block `4010` section `0x4D`, `NameServer`, `LangManagerData` (label and status
///   strings not referenced by any remaining alarm group), `Alarms/AlarmUnits`, and decrements
///   `unit_count` in `Alarms/AlarmUnitManager`.
/// - Deleting `AlarmGroup1` or the last remaining alarm group is permitted, matching
///   `INDEAlarmGroup.dll` (`CAlarmUnitManager::Delete`) and official Vijeo 6.3 corpus projects.
pub fn delete_alarm_group_cfb(
    cfb: &mut Cfb,
    target_index: usize,
    name: &str,
    force: bool,
) -> VijeoResult<AlarmGroupDeleted> {
    let lookup_name = name.trim();
    if lookup_name.is_empty() {
        return Err(VijeoError::invalid("name", "alarm group name cannot be empty"));
    }

    let mgr_path = find_target_stream(cfb, target_index, "/Alarms/AlarmUnitManager")?;
    let units_path = find_target_stream(cfb, target_index, "/Alarms/AlarmUnits")?;
    let lang_path = find_target_stream(cfb, target_index, "/LangManager/LangManagerData")?;

    let mgr_bytes = swx::stream(cfb, &mgr_path)
        .ok_or_else(|| VijeoError::Internal(format!("could not read {mgr_path}")))?;
    let units_bytes = swx::stream(cfb, &units_path)
        .ok_or_else(|| VijeoError::Internal(format!("could not read {units_path}")))?;
    let tagdb_bytes = swx::stream(cfb, "/Services/TagDatabase")
        .ok_or_else(|| VijeoError::Internal("missing /Services/TagDatabase".into()))?;
    let ns_bytes = swx::stream(cfb, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("missing /Services/NameServer".into()))?;
    let lang_bytes = swx::stream(cfb, &lang_path)
        .ok_or_else(|| VijeoError::Internal(format!("could not read {lang_path}")))?;

    let mgr = ParsedAlarmUnitManager::parse(mgr_bytes)?;
    let (mut units, _) = parse_alarm_units(&units_bytes, mgr.unit_count)?;
    let mut db = TagDb::parse(tagdb_bytes, ns_bytes)?;
    if db.active != target_index {
        db.select(target_index)?;
    }
    let mut lang = LangTable::parse(lang_bytes).map_err(VijeoError::Internal)?;

    let entries_4010 = tagdb_alarm_group_entries(&db);
    let mut available_names = Vec::new();
    let mut match_idx: Option<(usize, Option<u32>, String)> = None;
    for (idx, unit) in units.iter().enumerate() {
        let Some(rec) = unit.as_group() else {
            continue;
        };
        let (tid, gname) = resolve_group_identity(rec, &db, &entries_4010);
        if gname.eq_ignore_ascii_case(lookup_name) {
            match_idx = Some((idx, tid, gname.clone()));
        }
        available_names.push(gname);
    }

    let Some((unit_idx, tagdb_id, canonical_name)) = match_idx else {
        let hint = vijeo_core::format_suggestions(
            lookup_name,
            available_names.iter().map(String::as_str),
        );
        return Err(VijeoError::invalid(
            "name",
            format!(
                "alarm group \"{lookup_name}\" not found (available: {}){hint}",
                available_names.join(", ")
            ),
        ));
    };

    // Check referencing variables before mutating anything.
    let referencing_vars = tagdb_id
        .map(|tid| variables_referencing_alarm_group(&db, tid))
        .unwrap_or_default();
    if !referencing_vars.is_empty() && !force {
        return Err(VijeoError::invalid(
            "name",
            format!(
                "alarm group \"{canonical_name}\" is referenced by {} variable(s): {} (pass force=true to unbind their alarm group and delete)",
                referencing_vars.len(),
                referencing_vars.join(", ")
            ),
        ));
    }

    // 1. Unbind variable alarm group references when force == true.
    let unbound_variables = if let Some(tid) = tagdb_id {
        if !referencing_vars.is_empty() {
            unbind_alarm_group_from_variables(&mut db, tid).map_err(VijeoError::Internal)?
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    // 2. Remove the unit from AlarmUnits and collect LangIDs to clean up.
    let removed_unit = units.remove(unit_idx);
    let removed_rec = removed_unit.as_group().unwrap();
    let name_id = removed_rec.name_id;

    let mut lang_ids_to_remove = Vec::with_capacity(14);
    if let Some(lid) = removed_rec.label_lang_id_opt() {
        lang_ids_to_remove.push(lid);
    }
    for sid in removed_rec.status_lang_ids() {
        if sid != u32::MAX {
            lang_ids_to_remove.push(sid);
        }
    }

    // Never remove a LangID still referenced by another remaining alarm group or variable alarm message.
    let mut protected_lang_ids: HashSet<u32> = HashSet::new();
    for u in &units {
        if let Some(g) = u.as_group() {
            if let Some(lid) = g.label_lang_id_opt() {
                protected_lang_ids.insert(lid);
            }
            for sid in g.status_lang_ids() {
                if sid != u32::MAX {
                    protected_lang_ids.insert(sid);
                }
            }
        }
    }
    for v in &db.vars {
        if let Some(mid) = get(&v.props, prop::ALARM_MESSAGE).and_then(Prop::int) {
            if mid != u32::MAX {
                protected_lang_ids.insert(mid);
            }
        }
    }

    let mut lang_dirty = false;
    let mut removed_lang_set: HashSet<u32> = HashSet::new();
    for lid in lang_ids_to_remove {
        if !protected_lang_ids.contains(&lid)
            && removed_lang_set.insert(lid)
            && lang.text(lid).is_some()
        {
            lang.remove(lid).map_err(VijeoError::Internal)?;
            lang_dirty = true;
        }
    }

    // 3. Remove from TagDatabase block 4010 section 0x4D and NameServer.
    remove_alarm_group_from_db(&mut db, tagdb_id, name_id).map_err(VijeoError::Internal)?;

    // 4. Persist all modified streams (truncating any stale AlarmUnits tail).
    let new_units = serialize_alarm_units(&units);
    let new_mgr = mgr.with_unit_count(mgr.unit_count.saturating_sub(1));
    swx::write_stream(cfb, &mgr_path, &new_mgr)?;
    swx::write_stream(cfb, &units_path, &new_units)?;
    swx::write_stream(cfb, "/Services/TagDatabase", &db.b)?;
    swx::write_stream(cfb, "/Services/NameServer", &db.ns)?;
    if lang_dirty {
        swx::write_stream(cfb, &lang_path, &lang.b)?;
    }

    Ok(AlarmGroupDeleted {
        name: canonical_name,
        tagdb_id,
        name_id,
        unbound_variables,
    })
}

/// Deletes an alarm group from target `target_index` of a `.vdz` archive, returning
/// `(updated_vdz_bytes, deleted_summary)`.
pub fn delete_alarm_group_for_target(
    vdz_bytes: &[u8],
    target_index: usize,
    name: &str,
    force: bool,
) -> VijeoResult<(Vec<u8>, AlarmGroupDeleted)> {
    let mut cfb = open_cfb_from_vdz_bytes(vdz_bytes)?;
    let deleted = delete_alarm_group_cfb(&mut cfb, target_index, name, force)?;
    let new_swx = swx::into_bytes(cfb)?;
    let out_vdz = repack_vdz_bytes(vdz_bytes, &new_swx)?;
    Ok((out_vdz, deleted))
}

/// Deletes an alarm group from the primary target (target `0`) of a `.vdz` archive, returning
/// `(updated_vdz_bytes, deleted_summary)`.
pub fn delete_alarm_group(
    vdz_bytes: &[u8],
    name: &str,
    force: bool,
) -> VijeoResult<(Vec<u8>, AlarmGroupDeleted)> {
    delete_alarm_group_for_target(vdz_bytes, 0, name, force)
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use crate::tagdb::{AlarmSettings, Settings};

    fn corpus(rel: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus")
            .join(rel)
    }

    fn meb_example(file: &str) -> PathBuf {
        PathBuf::from(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples")
            .join(file)
    }

    #[test]
    fn default_alarm_group_matches_mcp_alarmas_byte_for_byte() {
        let path = corpus("McpAlarmas.vdz");
        if !path.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&path).expect("open McpAlarmas.vdz");
        let orig =
            swx::stream(&mut cfb, "/Targets/Target 1/Component 1/Alarms/AlarmUnits").unwrap();
        let built = build_default_alarm_group(
            50,
            2,
            [3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
            0,
        );
        assert_eq!(
            built, orig,
            "build_default_alarm_group must match McpAlarmas.vdz byte-for-byte"
        );
    }

    #[test]
    fn parse_and_serialize_alarm_units_byte_exact_across_all_corpus_projects() {
        let cases: Vec<(PathBuf, bool, usize, u32, bool)> = vec![
            (corpus("McpAlarmas.vdz"), true, 0, 1, true),
            (corpus("cosas/cosas.SwxCF"), false, 0, 1, true),
            (corpus("McpDosTargets.vdz"), true, 0, 1, true),
            (corpus("McpDosTargets.vdz"), true, 1, 1, true),
            (corpus("analogicalarm/analogicalarm.SwxCF"), false, 0, 1, true),
            (corpus("McpCarpetas.vdz"), true, 0, 11, true),
            (meb_example("Compact_Modbus SL_M221_Book.vdz"), true, 0, 11, true),
            // Compact_Hardwired_M221.vdz and MaterialWork_Drill_HW_M221.vdz (derived from the same
            // Schneider template) each carry a verified 30-byte stale CFB tail left when Vijeo
            // rewrote AlarmUnits without SetSize after shrinking a counter expression by 30 bytes.
            (meb_example("Compact_Hardwired_M221.vdz"), true, 0, 1, false),
            (meb_example("MaterialWork_Drill_HW_M221.vdz"), true, 0, 1, false),
            (meb_example("Packaging_TempCtrl_HW_M221.vdz"), true, 0, 0, true),
            (
                PathBuf::from(r"tests/fixtures/SAMPLE_LAB1_B.vdz"),
                true,
                0,
                2,
                false,
            ),
        ];

        for (path, is_vdz, target_idx, expected_cnt, expect_exact_len) in cases {
            if !path.is_file() {
                continue;
            }
            let label = path.display().to_string();
            let mut cfb = if is_vdz {
                swx::open_vdz(&path).expect(&label)
            } else {
                swx::open_swx(&path).expect(&label)
            };
            let mgr_path =
                find_target_stream(&cfb, target_idx, "/Alarms/AlarmUnitManager").unwrap();
            let units_path = find_target_stream(&cfb, target_idx, "/Alarms/AlarmUnits").unwrap();
            let mgr =
                ParsedAlarmUnitManager::parse(swx::stream(&mut cfb, &mgr_path).unwrap()).unwrap();
            assert_eq!(mgr.unit_count, expected_cnt, "{label} target {target_idx}");
            let raw_units = swx::stream(&mut cfb, &units_path).unwrap_or_default();
            let (units, active_end) = parse_alarm_units(&raw_units, mgr.unit_count).unwrap();
            assert_eq!(units.len(), expected_cnt as usize, "{label} target {target_idx}");
            if expect_exact_len && expected_cnt > 0 {
                assert_eq!(
                    active_end,
                    raw_units.len(),
                    "{label} target {target_idx} active_end == stream len (tail: {:02x?})",
                    &raw_units[active_end..]
                );
            }
            // Verify contiguous spans AND byte-for-byte serialization round-trip!
            let mut pos = 0;
            for u in &units {
                let (s, e) = u.span();
                assert_eq!(s, pos, "{label} contiguous start");
                assert_eq!(
                    u.serialize(),
                    &raw_units[s..e],
                    "{label} unit at {s:#x}..{e:#x} must round-trip byte-for-byte"
                );
                pos = e;
            }
            assert_eq!(pos, active_end);
            assert_eq!(serialize_alarm_units(&units), &raw_units[..active_end]);
        }
    }

    #[test]
    fn list_alarm_groups_decodes_real_corpus_metadata() {
        // 1. McpAlarmas.vdz: single default AlarmGroup1
        let mcp = corpus("McpAlarmas.vdz");
        if mcp.is_file() {
            let bytes = std::fs::read(&mcp).unwrap();
            let groups = list_alarm_groups(&bytes).expect("list McpAlarmas");
            assert_eq!(groups.len(), 1);
            let g = &groups[0];
            assert_eq!(g.name, "AlarmGroup1");
            assert_eq!(g.description, "AlarmGroup1");
            assert_eq!(g.tagdb_id, Some(1));
            assert_eq!(g.name_id, 50);
            assert_eq!(g.label_lang_id, Some(2));
            assert_eq!(g.history_records, Some(100));
            assert_eq!(g.log_records, Some(100));
            assert_eq!(g.alarm_behavior, AlarmBehavior::OptionalAck);
            assert!(!g.save_to_file);
            assert_eq!(g.data_location, "AlarmGroup1");
            assert!(!g.save_to_subfolder);
            assert!(g.auto_increment);
            assert!(!g.batch_printing);
            assert_eq!(g.alarm_data_sharing, AlarmDataSharing::None);
            assert!(!g.alarm_dynamic_enabled);
            assert_eq!(g.alarm_update_dynamic_text, AlarmUpdateDynamicText::OnEveryState);
            assert_eq!(g.order, 0);
            assert_eq!(g.variable_count, 0);
        }

        // 2. Compact_Modbus SL_M221_Book.vdz: 10 groups, Motor1/Motor2 have History & Log disabled!
        let modbus = meb_example("Compact_Modbus SL_M221_Book.vdz");
        if modbus.is_file() {
            let bytes = std::fs::read(&modbus).unwrap();
            let groups = list_alarm_groups(&bytes).expect("list Compact_Modbus");
            assert_eq!(groups.len(), 10);
            let m1 = groups.iter().find(|g| g.name == "Motor1").expect("Motor1");
            assert_eq!(m1.description, "Motor 1");
            assert_eq!(m1.history_records, None);
            assert_eq!(m1.log_records, None);
            assert_eq!(m1.alarm_behavior, AlarmBehavior::OptionalAck);
            assert_eq!(m1.alarm_data_sharing, AlarmDataSharing::None);
            assert!(m1.variable_count > 0, "Motor1 should have bound alarm variables");

            let m3 = groups.iter().find(|g| g.name == "Motor3").expect("Motor3");
            assert_eq!(m3.history_records, Some(100));
            assert_eq!(m3.log_records, Some(100));
        }

        // 3. Packaging_TempCtrl_HW_M221.vdz: 0 alarm groups (proves Vijeo allows deleting AlarmGroup1)
        let pkg = meb_example("Packaging_TempCtrl_HW_M221.vdz");
        if pkg.is_file() {
            let bytes = std::fs::read(&pkg).unwrap();
            let groups = list_alarm_groups(&bytes).expect("list Packaging_TempCtrl");
            assert!(groups.is_empty());
        }
    }

    #[test]
    fn edit_alarm_group_roundtrip_updates_all_fields_and_preserves_variable_links() {
        let path = corpus("McpAlarmas.vdz");
        if !path.is_file() {
            return;
        }
        // First add a variable bound to AlarmGroup1 so we verify rename preserves variable linkage.
        let mut cfb = swx::open_vdz(&path).expect("open McpAlarmas.vdz");
        let mut db = TagDb::parse(
            swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .unwrap();
        let lang_path = find_target_stream(&cfb, 0, "/LangManager/LangManagerData").unwrap();
        let mut lang = LangTable::parse(swx::stream(&mut cfb, &lang_path).unwrap()).unwrap();
        db.set_alarm(
            "AlHigh",
            &AlarmSettings {
                group: Some("AlarmGroup1".into()),
                ..Default::default()
            },
            &mut lang,
        )
        .unwrap();
        swx::write_stream(&mut cfb, "/Services/TagDatabase", &db.b).unwrap();
        swx::write_stream(&mut cfb, "/Services/NameServer", &db.ns).unwrap();
        swx::write_stream(&mut cfb, &lang_path, &lang.b).unwrap();

        let orig_vdz = std::fs::read(&path).unwrap();
        let vdz_with_var = repack_vdz_bytes(&orig_vdz, &swx::into_bytes(cfb).unwrap()).unwrap();

        // Invalid history_records (0 or 10001) must be rejected cleanly.
        let bad_changes = AlarmGroupChanges {
            history_records: Some(Some(0)),
            ..Default::default()
        };
        assert!(edit_alarm_group(&vdz_with_var, "AlarmGroup1", &bad_changes).is_err());
        let bad_changes_hi = AlarmGroupChanges {
            log_records: Some(Some(10_001)),
            ..Default::default()
        };
        assert!(edit_alarm_group(&vdz_with_var, "AlarmGroup1", &bad_changes_hi).is_err());

        // Edit every supported field!
        let changes = AlarmGroupChanges {
            new_name: Some("PlantAlarms".into()),
            description: Some("Plant Process Alarms".into()),
            history_records: Some(Some(250)),
            log_records: Some(None),
            alarm_behavior: Some(AlarmBehavior::MandatoryAck),
            save_to_file: Some(true),
            data_location: Some("PlantAlarmsLog".into()),
            save_to_subfolder: Some(true),
            auto_increment: Some(false),
            alarm_data_sharing: Some(AlarmDataSharing::ReadWrite),
            alarm_dynamic_enabled: Some(true),
            alarm_update_dynamic_text: Some(AlarmUpdateDynamicText::OnActiveState),
        };
        let (edited_vdz, info) =
            edit_alarm_group(&vdz_with_var, "AlarmGroup1", &changes).expect("edit_alarm_group");

        assert_eq!(info.name, "PlantAlarms");
        assert_eq!(info.description, "Plant Process Alarms");
        assert_eq!(info.history_records, Some(250));
        assert_eq!(info.log_records, None);
        assert_eq!(info.alarm_behavior, AlarmBehavior::MandatoryAck);
        assert!(info.save_to_file);
        assert_eq!(info.data_location, "PlantAlarmsLog");
        assert!(info.save_to_subfolder);
        assert!(!info.auto_increment);
        assert_eq!(info.alarm_data_sharing, AlarmDataSharing::ReadWrite);
        assert!(info.alarm_dynamic_enabled);
        assert_eq!(
            info.alarm_update_dynamic_text,
            AlarmUpdateDynamicText::OnActiveState
        );
        assert_eq!(info.variable_count, 1);

        // Re-read from bytes and verify persistence + variable reference resolution!
        let groups_after = list_alarm_groups(&edited_vdz).expect("list after edit");
        assert_eq!(groups_after, vec![info]);

        let mut cfb2 = open_cfb_from_vdz_bytes(&edited_vdz).unwrap();
        let db2 = TagDb::parse(
            swx::stream(&mut cfb2, "/Services/TagDatabase").unwrap(),
            swx::stream(&mut cfb2, "/Services/NameServer").unwrap(),
        )
        .unwrap();
        let al = db2.alarm_info_by_name("AlHigh").expect("AlHigh alarm");
        assert_eq!(al.group, "PlantAlarms");
    }

    #[test]
    fn delete_alarm_group_guards_references_and_force_unbinds_cleanly() {
        let path = meb_example("Compact_Modbus SL_M221_Book.vdz");
        if !path.is_file() {
            return;
        }
        let vdz_bytes = std::fs::read(&path).unwrap();
        let before = list_alarm_groups(&vdz_bytes).unwrap();
        assert_eq!(before.len(), 10);

        let m1 = before.iter().find(|g| g.name == "Motor1").unwrap();
        assert!(m1.variable_count > 0);

        // Without force, deleting a referenced alarm group MUST fail and name referencing variables.
        let err = delete_alarm_group(&vdz_bytes, "Motor1", false)
            .expect_err("deleting referenced group without force must fail")
            .to_string();
        assert!(
            err.contains("referenced by") && err.contains("force=true"),
            "unexpected error: {err}"
        );

        // With force=true, it cleanly unbinds all referencing variables and removes the group.
        let (after_vdz, deleted) =
            delete_alarm_group(&vdz_bytes, "Motor1", true).expect("force delete Motor1");
        assert_eq!(deleted.name, "Motor1");
        assert_eq!(deleted.unbound_variables.len(), m1.variable_count);

        let after = list_alarm_groups(&after_vdz).expect("list after delete");
        assert_eq!(after.len(), 9);
        assert!(!after.iter().any(|g| g.name.eq_ignore_ascii_case("Motor1")));

        // Verify TagDatabase, NameServer, and unbound variables are 100% consistent.
        let mut cfb = open_cfb_from_vdz_bytes(&after_vdz).unwrap();
        let db = TagDb::parse(
            swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .expect("reparse TagDb after delete");
        assert!(!db.alarm_groups().iter().any(|(_, n)| n == "Motor1"));
        assert!(db.names.name(deleted.name_id).is_none());
        for vname in &deleted.unbound_variables {
            if let Some(info) = db.alarm_info_by_name(vname) {
                assert_eq!(info.group, "None", "{vname} should be unbound to None");
            }
        }
    }

    #[test]
    fn delete_last_alarm_group_leaves_valid_zero_group_project() {
        let path = corpus("McpAlarmas.vdz");
        if !path.is_file() {
            return;
        }
        let vdz_bytes = std::fs::read(&path).unwrap();
        let (after_vdz, deleted) =
            delete_alarm_group(&vdz_bytes, "AlarmGroup1", false).expect("delete AlarmGroup1");
        assert_eq!(deleted.name, "AlarmGroup1");
        assert!(deleted.unbound_variables.is_empty());

        let after = list_alarm_groups(&after_vdz).expect("list after deleting last group");
        assert!(after.is_empty());

        // Verify TagDb still parses cleanly with 0 alarm groups and can even add a new group again!
        let mut cfb = open_cfb_from_vdz_bytes(&after_vdz).unwrap();
        let db = TagDb::parse(
            swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .expect("reparse TagDb with 0 alarm groups");
        assert!(db.alarm_groups().is_empty());

        let added = add_alarm_group(&mut cfb, 0, "FreshGroup").expect("re-add after delete all");
        assert_eq!(added.name, "FreshGroup");
        let groups = read_alarm_groups(&mut cfb, 0).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "FreshGroup");
    }

    #[test]
    fn add_alarm_group_roundtrip_on_mcp_alarmas() {
        let path = corpus("McpAlarmas.vdz");
        if !path.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&path).expect("open McpAlarmas.vdz");
        let added = add_alarm_group(&mut cfb, 0, "Alarmas_LAB5").expect("add_alarm_group");
        assert_eq!(added.name, "Alarmas_LAB5");
        assert!(added.tagdb_id > 1);
        assert!(added.name_id > 50);

        // Duplicate name must fail cleanly.
        assert!(add_alarm_group(&mut cfb, 0, "alarmas_lab5").is_err());

        // Reload TagDb, LangTable, AlarmUnitManager, AlarmUnits and verify everything!
        let mut db = TagDb::parse(
            swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .expect("reparse TagDb");
        let groups = db.alarm_groups();
        assert!(groups
            .iter()
            .any(|(id, n)| *id == added.tagdb_id && n == "Alarmas_LAB5"));
        assert_eq!(db.names.name(added.name_id), Some("Alarmas_LAB5"));

        // Verify a new BOOL alarm variable can be assigned to the new group.
        db.add_variable("TestAlarmVar", "BOOL", &Settings::default())
            .unwrap();
        let lang_path = find_target_stream(&cfb, 0, "/LangManager/LangManagerData").unwrap();
        let mut lang = LangTable::parse(swx::stream(&mut cfb, &lang_path).unwrap()).unwrap();
        assert_eq!(lang.text(added.label_lang_id), Some("Alarmas_LAB5"));
        db.set_alarm(
            "TestAlarmVar",
            &AlarmSettings {
                enabled: Some(true),
                message: Some("Falla LAB5".into()),
                trigger: Some("when high".into()),
                severity: Some(2),
                group: Some("Alarmas_LAB5".into()),
            },
            &mut lang,
        )
        .expect("assign alarm to newly added group");

        // Verify AlarmUnitManager and AlarmUnits parse cleanly with 2 units and 0 leftover bytes.
        let mgr = ParsedAlarmUnitManager::parse(
            swx::stream(
                &mut cfb,
                "/Targets/Target 1/Component 1/Alarms/AlarmUnitManager",
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(mgr.unit_count, 2);
        let units =
            swx::stream(&mut cfb, "/Targets/Target 1/Component 1/Alarms/AlarmUnits").unwrap();
        let (parsed, active_end) = parse_alarm_units(&units, mgr.unit_count).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(active_end, units.len());
        let g1 = parsed[1].as_group().expect("unit 1 is AlarmGroup");
        assert_eq!(g1.name_id, added.name_id);
        assert_eq!(g1.label_lang_id_opt(), Some(added.label_lang_id));
        assert_eq!(g1.order, 1);
    }

    #[test]
    fn add_alarm_group_roundtrip_on_real_sample_site_lab1() {
        let path = PathBuf::from(r"tests/fixtures/SAMPLE_LAB1_B.vdz");
        if !path.is_file() {
            return;
        }
        let mut cfb = swx::open_vdz(&path).expect("open SAMPLE_LAB1_B.vdz");

        // Verify original SAMPLE_LAB1 has 2 active alarm groups (Alarmas_LAB1, Alarmas_LAB3)
        // ending at 0x8e6 (before stale untruncated stream tail).
        let mgr0 = ParsedAlarmUnitManager::parse(
            swx::stream(
                &mut cfb,
                "/Targets/Target 1/Component 1/Alarms/AlarmUnitManager",
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(mgr0.unit_count, 2);
        assert_eq!(mgr0.ns_group_id, 39);
        let units0 =
            swx::stream(&mut cfb, "/Targets/Target 1/Component 1/Alarms/AlarmUnits").unwrap();
        let (parsed0, active_end0) = parse_alarm_units(&units0, mgr0.unit_count).unwrap();
        assert_eq!(parsed0.len(), 2);
        assert_eq!(active_end0, 0x8e6);

        // Add Alarmas_LAB5 and verify clean truncation of stale tail + valid 3-unit stream.
        let added = add_alarm_group(&mut cfb, 0, "Alarmas_LAB5").expect("add Alarmas_LAB5");
        assert_eq!(added.name, "Alarmas_LAB5");

        let mgr1 = ParsedAlarmUnitManager::parse(
            swx::stream(
                &mut cfb,
                "/Targets/Target 1/Component 1/Alarms/AlarmUnitManager",
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(mgr1.unit_count, 3);
        let units1 =
            swx::stream(&mut cfb, "/Targets/Target 1/Component 1/Alarms/AlarmUnits").unwrap();
        let (parsed1, active_end1) = parse_alarm_units(&units1, mgr1.unit_count).unwrap();
        assert_eq!(parsed1.len(), 3);
        assert_eq!(active_end1, units1.len());
        assert_eq!(units1.len(), 0x8e6 + 1135);
        let g2 = parsed1[2].as_group().expect("unit 2 is AlarmGroup");
        assert_eq!(g2.name_id, added.name_id);
        assert_eq!(g2.order, 4); // max(3, 1) + 1 = 4

        let db = TagDb::parse(
            swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .expect("reparse TagDb on SAMPLE_LAB1");
        let names: Vec<String> = db.alarm_groups().into_iter().map(|(_, n)| n).collect();
        assert!(names.contains(&"Alarmas_LAB1".to_string()));
        assert!(names.contains(&"Alarmas_LAB3".to_string()));
        assert!(names.contains(&"Alarmas_LAB5".to_string()));
    }

    #[test]
    fn enum_round_trips_and_parsers() {
        for v in [AlarmBehavior::MandatoryAck, AlarmBehavior::OptionalAck] {
            assert_eq!(AlarmBehavior::from_code(v.code()), Some(v));
            assert_eq!(AlarmBehavior::parse_str(v.as_vijeo_str()), Some(v));
        }
        assert_eq!(AlarmBehavior::parse_str("mandatory_ack"), Some(AlarmBehavior::MandatoryAck));
        assert_eq!(AlarmBehavior::parse_str("optional"), Some(AlarmBehavior::OptionalAck));

        for v in [
            AlarmDataSharing::None,
            AlarmDataSharing::ReadOnly,
            AlarmDataSharing::ReadWrite,
        ] {
            assert_eq!(AlarmDataSharing::from_code(v.code()), Some(v));
            assert_eq!(AlarmDataSharing::parse_str(v.as_vijeo_str()), Some(v));
        }
        assert_eq!(AlarmDataSharing::parse_str("read_write"), Some(AlarmDataSharing::ReadWrite));
        assert_eq!(AlarmDataSharing::parse_str("read only"), Some(AlarmDataSharing::ReadOnly));

        for v in [
            AlarmUpdateDynamicText::OnActiveState,
            AlarmUpdateDynamicText::OnEveryState,
        ] {
            assert_eq!(AlarmUpdateDynamicText::from_code(v.code()), Some(v));
            assert_eq!(AlarmUpdateDynamicText::parse_str(v.as_vijeo_str()), Some(v));
        }
    }

    #[test]
    fn multi_target_and_collision_and_stale_tail_roundtrips() {
        // 1. Multi-target (McpDosTargets.vdz): editing/deleting on target 1 leaves target 0 untouched.
        let two = corpus("McpDosTargets.vdz");
        if two.is_file() {
            let vdz = std::fs::read(&two).unwrap();
            let t0_before = list_alarm_groups_for_target(&vdz, 0).unwrap();
            let t1_before = list_alarm_groups_for_target(&vdz, 1).unwrap();
            assert_eq!(t0_before.len(), 1);
            assert_eq!(t1_before.len(), 1);

            let (vdz2, edited_t1) = edit_alarm_group_for_target(
                &vdz,
                1,
                &t1_before[0].name,
                &AlarmGroupChanges {
                    new_name: Some("Target2Alarms".into()),
                    history_records: Some(Some(500)),
                    alarm_behavior: Some(AlarmBehavior::MandatoryAck),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(edited_t1.name, "Target2Alarms");
            assert_eq!(edited_t1.history_records, Some(500));
            assert_eq!(edited_t1.alarm_behavior, AlarmBehavior::MandatoryAck);

            let t0_after = list_alarm_groups_for_target(&vdz2, 0).unwrap();
            assert_eq!(t0_after, t0_before, "target 0 must remain untouched");
            let t1_after = list_alarm_groups_for_target(&vdz2, 1).unwrap();
            assert_eq!(t1_after, vec![edited_t1]);
        }

        // 2. Rename collision on Compact_Modbus SL_M221_Book.vdz must fail without mutating.
        let modbus = meb_example("Compact_Modbus SL_M221_Book.vdz");
        if modbus.is_file() {
            let vdz = std::fs::read(&modbus).unwrap();
            let err = edit_alarm_group(
                &vdz,
                "Motor1",
                &AlarmGroupChanges {
                    new_name: Some("Motor2".into()),
                    ..Default::default()
                },
            )
            .expect_err("renaming to an existing group name must fail");
            assert!(err.to_string().contains("already exists"), "{err}");
        }

        // 3. Real SAMPLE_LAB1 (has stale tail in AlarmUnits): list, edit, and delete cleanly.
        let sample_site = PathBuf::from(r"tests/fixtures/SAMPLE_LAB1_B.vdz");
        if sample_site.is_file() {
            let vdz = std::fs::read(&sample_site).unwrap();
            let groups = list_alarm_groups(&vdz).expect("list SAMPLE_LAB1");
            assert_eq!(groups.len(), 2);
            let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
            assert!(names.contains(&"Alarmas_LAB1"));
            assert!(names.contains(&"Alarmas_LAB3"));

            let (vdz_ed, ed) = edit_alarm_group(
                &vdz,
                "Alarmas_LAB3",
                &AlarmGroupChanges {
                    description: Some("LAB3 Updated".into()),
                    save_to_file: Some(true),
                    data_location: Some("LAB3_CSV".into()),
                    alarm_data_sharing: Some(AlarmDataSharing::ReadOnly),
                    ..Default::default()
                },
            )
            .expect("edit SAMPLE_LAB1 Alarmas_LAB3");
            assert_eq!(ed.description, "LAB3 Updated");
            assert!(ed.save_to_file);
            assert_eq!(ed.data_location, "LAB3_CSV");
            assert_eq!(ed.alarm_data_sharing, AlarmDataSharing::ReadOnly);

            let (vdz_del, del) =
                delete_alarm_group(&vdz_ed, "Alarmas_LAB3", true).expect("force delete Alarmas_LAB3");
            assert_eq!(del.name, "Alarmas_LAB3");
            let remaining = list_alarm_groups(&vdz_del).expect("list after delete on SAMPLE_LAB1");
            assert_eq!(remaining.len(), 1);
            assert_eq!(remaining[0].name, "Alarmas_LAB1");
        }
    }
}
