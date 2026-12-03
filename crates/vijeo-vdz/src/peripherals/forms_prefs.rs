//! Vijeo-Designer 6.3 target peripherals stored in:
//! - `Component <M>/MainDocumentData` (`MainDocument.dll`): Backlight, TimeZone/DST, Alarm Backlight,
//!   and USB Keyboard / Mouse / Touch input peripherals.
//! - `Component <M>/EmailManager/EmailManager` (`HMIManagers.dll` `CEmailManager`): SMTP servers &
//!   recipient groups.
//! - `PrimaryTarget/Document` (`TaylorWBCOM.dll` `CINDEBaseTarget` + `FUN_635b9b40`): Printer settings.
//! - `Component <M>/FormsAndGroups/FormList` (`FormManagerUI.dll`): Forms & Reports metadata.

use serde::{Deserialize, Serialize};
use vijeo_core::{VijeoError, VijeoResult};

use crate::swx;
use crate::widgets::bin::{Reader, Writer};
use crate::widgets::expr::Expr;

use super::data_files::{
    edit_data_files_properties, list_data_files_from_cfb, DataFilesInventory, DataFilesPropertiesEdits,
};
use super::function_keys::{
    list_function_keys, list_illuminated_switches, FunctionKeysReport, IlluminatedSwitchesReport,
};
use super::{ensure_storage, target_base, target_main_component, target_storage_name, Cfb, END_MARK};

// ============================================================================
// 1. MainDocumentData: Backlight, TimeZone / DST, and Input Peripherals
// ============================================================================

/// Backlight brightness range mode (`MainDocument.dll`, `ver > 20`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BacklightBrightnessMode {
    Standard = 0,
    ExtendedDimming = 1,
}

impl BacklightBrightnessMode {
    pub fn from_raw(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Standard),
            1 => Some(Self::ExtendedDimming),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u8 {
        self as u8
    }
}

/// USB keyboard layout language (`MainDocument.dll`, `ver > 12`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsbKeyboardLanguage {
    English = 0,
    Japanese = 1,
    French = 2,
    German = 3,
    Italian = 4,
    Spanish = 5,
    SimplifiedChinese = 6,
    Portuguese = 7,
    TraditionalChinese = 8,
}

impl UsbKeyboardLanguage {
    pub fn from_raw(v: u16) -> Option<Self> {
        match v {
            0 => Some(Self::English),
            1 => Some(Self::Japanese),
            2 => Some(Self::French),
            3 => Some(Self::German),
            4 => Some(Self::Italian),
            5 => Some(Self::Spanish),
            6 => Some(Self::SimplifiedChinese),
            7 => Some(Self::Portuguese),
            8 => Some(Self::TraditionalChinese),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u16 {
        self as u16
    }
}

/// DST transition schedule type (`MainDocument.dll`, `ver > 17`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DstAdjustmentType {
    Rule = 1,
    Date = 2,
}

impl DstAdjustmentType {
    pub fn from_raw(v: i16) -> Option<Self> {
        match v {
            1 => Some(Self::Rule),
            2 => Some(Self::Date),
            _ => None,
        }
    }

    pub fn to_raw(self) -> i16 {
        self as i16
    }
}

/// DST rule week-of-month selector (`MainDocument.dll`, `ver > 17`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DstWeekRule {
    First = 1,
    Second = 2,
    Third = 3,
    Fourth = 4,
    Last = 5,
}

impl DstWeekRule {
    pub fn from_raw(v: i16) -> Option<Self> {
        match v {
            1 => Some(Self::First),
            2 => Some(Self::Second),
            3 => Some(Self::Third),
            4 => Some(Self::Fourth),
            5 => Some(Self::Last),
            _ => None,
        }
    }

    pub fn to_raw(self) -> i16 {
        self as i16
    }
}

/// Daylight Saving Time rule parameters (`MainDocument.dll`, 13×`i16` + `dst_bias_minutes: i32`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DstRuleConfig {
    pub adjustment_type_raw: i16,
    pub adjustment_type: Option<DstAdjustmentType>,
    pub begin_rule_raw: i16,
    pub begin_rule: Option<DstWeekRule>,
    /// 0 = Sunday .. 6 = Saturday.
    pub begin_day_of_week: i16,
    pub begin_day: i16,
    /// 1 = January .. 12 = December.
    pub begin_month: i16,
    pub begin_hour: i16,
    pub begin_minute: i16,
    pub end_rule_raw: i16,
    pub end_rule: Option<DstWeekRule>,
    /// 0 = Sunday .. 6 = Saturday.
    pub end_day_of_week: i16,
    pub end_day: i16,
    /// 1 = January .. 12 = December.
    pub end_month: i16,
    pub end_hour: i16,
    pub end_minute: i16,
    /// Raw `dst_bias` stored by Vijeo (negated: `-60` means `amount_of_time_min = 60`).
    pub dst_bias_raw: i32,
    /// Positive DST shift in minutes (`-dst_bias_raw`).
    pub amount_of_time_min: i32,
}

impl DstRuleConfig {
    fn from_raw(fields: [i16; 13], dst_bias_raw: i32) -> Self {
        Self {
            adjustment_type_raw: fields[0],
            adjustment_type: DstAdjustmentType::from_raw(fields[0]),
            begin_rule_raw: fields[1],
            begin_rule: DstWeekRule::from_raw(fields[1]),
            begin_day_of_week: fields[2],
            begin_day: fields[3],
            begin_month: fields[4],
            begin_hour: fields[5],
            begin_minute: fields[6],
            end_rule_raw: fields[7],
            end_rule: DstWeekRule::from_raw(fields[7]),
            end_day_of_week: fields[8],
            end_day: fields[9],
            end_month: fields[10],
            end_hour: fields[11],
            end_minute: fields[12],
            dst_bias_raw,
            amount_of_time_min: -dst_bias_raw,
        }
    }

    fn to_raw_fields(&self) -> ([i16; 13], i32) {
        let adj = self.adjustment_type.map(DstAdjustmentType::to_raw).unwrap_or(self.adjustment_type_raw);
        let br = self.begin_rule.map(DstWeekRule::to_raw).unwrap_or(self.begin_rule_raw);
        let er = self.end_rule.map(DstWeekRule::to_raw).unwrap_or(self.end_rule_raw);
        (
            [
                adj,
                br,
                self.begin_day_of_week,
                self.begin_day,
                self.begin_month,
                self.begin_hour,
                self.begin_minute,
                er,
                self.end_day_of_week,
                self.end_day,
                self.end_month,
                self.end_hour,
                self.end_minute,
            ],
            -self.amount_of_time_min,
        )
    }
}

/// Target TimeZone and DST configuration (`MainDocumentData`, `ver > 17` / `ver > 18`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeZoneConfig {
    /// Minutes west of UTC (`UTC-03:00` => `+180`, `UTC+01:00` => `-60`).
    pub bias_minutes: i32,
    pub auto_adjust_clock: bool,
    pub dst: DstRuleConfig,
    /// Display string (e.g. `"(UTC-03:00) City of Buenos Aires"`).
    pub display_text: String,
}

/// Severity-to-backlight-color mapping rule (`MainDocumentData`, `ver > 19`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmBacklightSeverityRule {
    pub severity: u32,
    pub color_index: u32,
    pub flags: u32,
}

/// Alarm backlight override block (`MainDocumentData`, `ver > 19`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmBacklightConfig {
    pub control_enabled: bool,
    pub alarm_group_id: u32,
    pub default_color_index: u32,
    pub color_by_severity_enabled: bool,
    pub severity_rules: Vec<AlarmBacklightSeverityRule>,
}

/// Target Backlight configuration (`MainDocumentData`, `ver > 11` & `ver > 20`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacklightConfig {
    pub saver_enabled: bool,
    /// Backlight standby timeout in minutes (present when `saver_enabled == true`; Vijeo UI values: 1, 2, 5, 10, 15, 30).
    pub timeout_minutes: Option<u32>,
    pub color_control_enabled: bool,
    pub color_expression: Option<String>,
    pub brightness_mode_raw: Option<u8>,
    pub brightness_mode: Option<BacklightBrightnessMode>,
    pub alarm_backlight: Option<AlarmBacklightConfig>,
}

/// Target input peripherals stored in `MainDocumentData` (`ver > 4`, `ver > 12`, `ver > 13`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputPeripheralsConfig {
    pub operation_switch_enabled: bool,
    /// `false` = FixedDecimalPoint (0), `true` = FloatingDecimalPoint (1).
    pub keypad_floating_decimal: bool,
    /// `false` = DirectInput (0), `true` = UseEnterKey (1).
    pub barcode_uses_enter: bool,
    pub usb_keyboard_enabled: bool,
    pub usb_keyboard_language_raw: u16,
    pub usb_keyboard_language: Option<UsbKeyboardLanguage>,
    pub usb_mouse_enabled: bool,
    /// Auto-hide pointer timeout in seconds (`0` = Off; UI presets: 5, 10, 30, 60, 120, 300, 600, 1800).
    pub usb_mouse_auto_hide_sec: u16,
    pub panel_touch_enabled: bool,
}

/// Combined Backlight, TimeZone/DST, and Input Peripherals view from `MainDocumentData`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacklightTimeZoneConfig {
    pub target_index: usize,
    pub target_storage: String,
    pub component_path: String,
    pub version: u32,
    pub backlight: BacklightConfig,
    pub timezone: Option<TimeZoneConfig>,
    pub input_peripherals: InputPeripheralsConfig,
}

/// Partial edits for `MainDocumentData` Backlight, TimeZone/DST, and Input Peripherals.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacklightTimeZoneEdits {
    pub backlight_saver_enabled: Option<bool>,
    pub backlight_timeout_minutes: Option<u32>,
    pub backlight_color_control_enabled: Option<bool>,
    pub backlight_color_expression: Option<String>,
    pub backlight_brightness_mode: Option<BacklightBrightnessMode>,
    pub timezone_bias_minutes: Option<i32>,
    pub timezone_display_text: Option<String>,
    pub auto_adjust_clock: Option<bool>,
    pub dst: Option<DstRuleConfig>,
    pub usb_keyboard_enabled: Option<bool>,
    pub usb_keyboard_language: Option<UsbKeyboardLanguage>,
    pub usb_mouse_enabled: Option<bool>,
    pub usb_mouse_auto_hide_sec: Option<u16>,
    pub panel_touch_enabled: Option<bool>,
}

/// Lossless raw representation of `Component <M>/MainDocumentData` (`MainDocument.dll`, `ver` up to 22).
#[derive(Debug, Clone, PartialEq)]
pub struct MainDocumentDataRaw {
    pub version: u32,
    pub op_switch_enabled: u32,
    pub v2_fields: Option<[u32; 3]>,
    pub v3_head: Option<[u32; 6]>,
    pub v7_extra: Option<u32>,
    pub v3_mid: Option<[u32; 2]>,
    pub v11_extra: Option<u32>,
    pub v4_block: Option<MainDocV4Block>,
    pub v5_fields: Option<[u32; 3]>,
    pub v15_func_keys: Option<MainDocFuncKeySettings>,
    pub v6_extra: Option<u32>,
    pub v8_11_block: Option<(u32, Expr)>,
    pub v9_fields: Option<[u32; 7]>,
    pub v10_byte: Option<u8>,
    pub v12_backlight: Option<MainDocBacklightRaw>,
    pub v13_usb: Option<MainDocUsbRaw>,
    pub v14_panel_touch: Option<u32>,
    pub v18_timezone: Option<MainDocTimeZoneRaw>,
    pub v19_tz_display_text: Option<String>,
    pub v20_alarm_backlight: Option<Option<AlarmBacklightConfig>>,
    pub v21_brightness_mode: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MainDocV4Block {
    pub sub_ver: i16,
    pub list1: Vec<String>,
    pub list2: Vec<[u8; 8]>,
    pub list3: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MainDocFuncKeySettings {
    pub func_control_mode: Option<u16>,
    pub func_touch_buzzer: u32,
    pub func_led_control: i16,
    pub auto_leds: Option<[u16; 6]>,
    pub manual_flags: Option<[u32; 8]>,
    pub manual_exprs: Vec<Option<Expr>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MainDocBacklightRaw {
    pub saver_enabled: u8,
    pub timeout_minutes: Option<u32>,
    pub color_enabled: u32,
    pub color_expr: Option<Expr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MainDocUsbRaw {
    pub usb_keyboard_enabled: u32,
    pub usb_keyboard_language: u16,
    pub usb_mouse_enabled: u32,
    pub usb_mouse_auto_hide_sec: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MainDocTimeZoneRaw {
    pub bias_minutes: i32,
    pub auto_adjust_clock: u32,
    pub dst_fields: [i16; 13],
    pub dst_bias_minutes: i32,
}

fn summarize_expr(e: &Expr) -> String {
    if !e.lists[0].trim().is_empty() {
        e.lists[0].trim().to_owned()
    } else if !e.raw.is_empty() {
        e.raw.clone()
    } else {
        e.compiled.clone()
    }
}

/// Parses `Component <M>/MainDocumentData` (`MainDocument.dll` `FUN_612cb424`).
/// Stops cleanly after the final version-gated byte (`ver > 20`), ignoring any stale bytes left
/// behind because `MainDocument.dll` `Save` does not call `IStream::SetSize`.
pub fn parse_main_document_data(bytes: &[u8]) -> Result<MainDocumentDataRaw, String> {
    let mut r = Reader::new(bytes);
    let version = r.u32()?;
    if version == 0 || version > 64 {
        return Err(format!("MainDocumentData: unsupported version {version}"));
    }
    let op_switch_enabled = r.u32()?;

    let v2_fields = if version >= 2 {
        Some([r.u32()?, r.u32()?, r.u32()?])
    } else {
        None
    };

    let (v3_head, v7_extra, v3_mid, v11_extra) = if version > 2 {
        let head = [r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?];
        let v7 = if version > 6 { Some(r.u32()?) } else { None };
        let mid = [r.u32()?, r.u32()?];
        let v11 = if version > 10 { Some(r.u32()?) } else { None };
        (Some(head), v7, Some(mid), v11)
    } else {
        (None, None, None, None)
    };

    let v4_block = if version > 3 {
        let sub_ver = r.i16()?;
        let c1 = r.i16()?;
        if !(0..=16_384).contains(&c1) {
            return Err(format!("MainDocumentData: invalid v4 list1 count {c1}"));
        }
        let mut list1 = Vec::with_capacity(c1 as usize);
        for _ in 0..c1 {
            list1.push(r.bstr()?);
        }
        let c2 = r.i16()?;
        if !(0..=16_384).contains(&c2) {
            return Err(format!("MainDocumentData: invalid v4 list2 count {c2}"));
        }
        let mut list2 = Vec::with_capacity(c2 as usize);
        for _ in 0..c2 {
            let b = r.bytes(8)?;
            list2.push(b.try_into().unwrap());
        }
        let c3 = r.i16()?;
        if !(0..=16_384).contains(&c3) {
            return Err(format!("MainDocumentData: invalid v4 list3 count {c3}"));
        }
        let mut list3 = Vec::with_capacity(c3 as usize);
        for _ in 0..c3 {
            list3.push(r.bstr()?);
        }
        Some(MainDocV4Block { sub_ver, list1, list2, list3 })
    } else {
        None
    };

    let v5_fields = if version > 4 {
        Some([r.u32()?, r.u32()?, r.u32()?])
    } else {
        None
    };

    let v15_func_keys = if version > 14 {
        let func_control_mode = if version > 16 { Some(r.u16()?) } else { None };
        let func_touch_buzzer = r.u32()?;
        let func_led_control = r.i16()?;
        let (auto_leds, manual_flags, manual_exprs) = if func_led_control == 1 {
            let mut leds = [0u16; 6];
            for slot in &mut leds {
                *slot = r.u16()?;
            }
            (Some(leds), None, Vec::new())
        } else if func_led_control == 2 {
            let flags = if version >= 16 {
                let mut f = [0u32; 8];
                for slot in &mut f {
                    *slot = r.u32()?;
                }
                Some(f)
            } else {
                None
            };
            let active = flags.unwrap_or([1; 8]);
            let mut exprs = Vec::with_capacity(8);
            for fl in active {
                if fl != 0 {
                    exprs.push(Some(Expr::parse(&mut r)?));
                } else {
                    exprs.push(None);
                }
            }
            (None, flags, exprs)
        } else {
            (None, None, Vec::new())
        };
        Some(MainDocFuncKeySettings {
            func_control_mode,
            func_touch_buzzer,
            func_led_control,
            auto_leds,
            manual_flags,
            manual_exprs,
        })
    } else {
        None
    };

    let v6_extra = if version > 5 { Some(r.u32()?) } else { None };

    let v8_11_block = if (8..12).contains(&version) {
        let tag = r.u32()?;
        let expr = Expr::parse(&mut r)?;
        Some((tag, expr))
    } else {
        None
    };

    let v9_fields = if version > 8 {
        Some([r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?])
    } else {
        None
    };

    let v10_byte = if version > 9 { Some(r.u8()?) } else { None };

    let v12_backlight = if version > 11 {
        let saver_enabled = r.u8()?;
        let timeout_minutes = if saver_enabled != 0 { Some(r.u32()?) } else { None };
        let color_enabled = r.u32()?;
        let color_expr = if color_enabled != 0 { Some(Expr::parse(&mut r)?) } else { None };
        Some(MainDocBacklightRaw { saver_enabled, timeout_minutes, color_enabled, color_expr })
    } else {
        None
    };

    let v13_usb = if version > 12 {
        Some(MainDocUsbRaw {
            usb_keyboard_enabled: r.u32()?,
            usb_keyboard_language: r.u16()?,
            usb_mouse_enabled: r.u32()?,
            usb_mouse_auto_hide_sec: r.u16()?,
        })
    } else {
        None
    };

    let v14_panel_touch = if version > 13 { Some(r.u32()?) } else { None };

    let v18_timezone = if version > 17 {
        let bias_minutes = r.i32()?;
        let auto_adjust_clock = r.u32()?;
        let mut dst_fields = [0i16; 13];
        for slot in &mut dst_fields {
            *slot = r.i16()?;
        }
        let dst_bias_minutes = r.i32()?;
        Some(MainDocTimeZoneRaw { bias_minutes, auto_adjust_clock, dst_fields, dst_bias_minutes })
    } else {
        None
    };

    let v19_tz_display_text = if version > 18 { Some(r.bstr()?) } else { None };

    let v20_alarm_backlight = if version > 19 {
        let has_ab = r.u32()?;
        if has_ab != 0 {
            let control_enabled = r.u32()? != 0;
            let alarm_group_id = r.u32()?;
            let default_color_index = r.u32()?;
            let color_by_severity_enabled = r.u32()? != 0;
            let sev_count = r.i16()?;
            if !(0..=1024).contains(&sev_count) {
                return Err(format!("MainDocumentData: invalid alarm backlight sev_count {sev_count}"));
            }
            let mut severity_rules = Vec::with_capacity(sev_count as usize);
            for _ in 0..sev_count {
                severity_rules.push(AlarmBacklightSeverityRule {
                    severity: r.u32()?,
                    color_index: r.u32()?,
                    flags: r.u32()?,
                });
            }
            Some(Some(AlarmBacklightConfig {
                control_enabled,
                alarm_group_id,
                default_color_index,
                color_by_severity_enabled,
                severity_rules,
            }))
        } else {
            Some(None)
        }
    } else {
        None
    };

    let v21_brightness_mode = if version > 20 { Some(r.u8()?) } else { None };

    Ok(MainDocumentDataRaw {
        version,
        op_switch_enabled,
        v2_fields,
        v3_head,
        v7_extra,
        v3_mid,
        v11_extra,
        v4_block,
        v5_fields,
        v15_func_keys,
        v6_extra,
        v8_11_block,
        v9_fields,
        v10_byte,
        v12_backlight,
        v13_usb,
        v14_panel_touch,
        v18_timezone,
        v19_tz_display_text,
        v20_alarm_backlight,
        v21_brightness_mode,
    })
}

/// Serializes `MainDocumentDataRaw` matching `MainDocument.dll` `FUN_612a0bf7`.
pub fn serialize_main_document_data(raw: &MainDocumentDataRaw) -> Vec<u8> {
    let mut w = Writer::new();
    let v = raw.version;
    w.u32(v);
    w.u32(raw.op_switch_enabled);

    if v >= 2 {
        for x in raw.v2_fields.unwrap_or([0; 3]) {
            w.u32(x);
        }
    }
    if v > 2 {
        for x in raw.v3_head.unwrap_or([0; 6]) {
            w.u32(x);
        }
        if v > 6 {
            w.u32(raw.v7_extra.unwrap_or(0));
        }
        for x in raw.v3_mid.unwrap_or([0; 2]) {
            w.u32(x);
        }
        if v > 10 {
            w.u32(raw.v11_extra.unwrap_or(0));
        }
    }
    if v > 3 {
        if let Some(ref b) = raw.v4_block {
            w.i16(b.sub_ver);
            w.i16(b.list1.len() as i16);
            for s in &b.list1 {
                w.bstr(s);
            }
            w.i16(b.list2.len() as i16);
            for item in &b.list2 {
                w.bytes(item);
            }
            w.i16(b.list3.len() as i16);
            for s in &b.list3 {
                w.bstr(s);
            }
        } else {
            w.i16(0);
            w.i16(0);
            w.i16(0);
            w.i16(0);
        }
    }
    if v > 4 {
        for x in raw.v5_fields.unwrap_or([0; 3]) {
            w.u32(x);
        }
    }
    if v > 14 {
        if let Some(ref fk) = raw.v15_func_keys {
            if v > 16 {
                w.u16(fk.func_control_mode.unwrap_or(1));
            }
            w.u32(fk.func_touch_buzzer);
            w.i16(fk.func_led_control);
            if fk.func_led_control == 1 {
                for x in fk.auto_leds.unwrap_or([0; 6]) {
                    w.u16(x);
                }
            } else if fk.func_led_control == 2 {
                if v >= 16 {
                    for x in fk.manual_flags.unwrap_or([0; 8]) {
                        w.u32(x);
                    }
                }
                for e in fk.manual_exprs.iter().flatten() {
                    e.write(&mut w);
                }
            }
        } else {
            if v > 16 {
                w.u16(1);
            }
            w.u32(0);
            w.i16(1);
            for _ in 0..6 {
                w.u16(0);
            }
        }
    }
    if v > 5 {
        w.u32(raw.v6_extra.unwrap_or(0));
    }
    if (8..12).contains(&v) {
        if let Some((tag, ref expr)) = raw.v8_11_block {
            w.u32(tag);
            expr.write(&mut w);
        }
    }
    if v > 8 {
        for x in raw.v9_fields.unwrap_or([0; 7]) {
            w.u32(x);
        }
    }
    if v > 9 {
        w.u8(raw.v10_byte.unwrap_or(0));
    }
    if v > 11 {
        if let Some(ref bl) = raw.v12_backlight {
            w.u8(bl.saver_enabled);
            if bl.saver_enabled != 0 {
                w.u32(bl.timeout_minutes.unwrap_or(10));
            }
            let color_on = bl.color_enabled != 0 && bl.color_expr.is_some();
            w.u32(if color_on { bl.color_enabled } else { 0 });
            if color_on {
                if let Some(ref e) = bl.color_expr {
                    e.write(&mut w);
                }
            }
        } else {
            w.u8(0);
            w.u32(0);
        }
    }
    if v > 12 {
        let u = raw.v13_usb.unwrap_or(MainDocUsbRaw {
            usb_keyboard_enabled: 0,
            usb_keyboard_language: 0,
            usb_mouse_enabled: 0,
            usb_mouse_auto_hide_sec: 0,
        });
        w.u32(u.usb_keyboard_enabled);
        w.u16(u.usb_keyboard_language);
        w.u32(u.usb_mouse_enabled);
        w.u16(u.usb_mouse_auto_hide_sec);
    }
    if v > 13 {
        w.u32(raw.v14_panel_touch.unwrap_or(1));
    }
    if v > 17 {
        let tz = raw.v18_timezone.unwrap_or(MainDocTimeZoneRaw {
            bias_minutes: 0,
            auto_adjust_clock: 0,
            dst_fields: [0; 13],
            dst_bias_minutes: -60,
        });
        w.i32(tz.bias_minutes);
        w.u32(tz.auto_adjust_clock);
        for f in tz.dst_fields {
            w.i16(f);
        }
        w.i32(tz.dst_bias_minutes);
    }
    if v > 18 {
        w.bstr(raw.v19_tz_display_text.as_deref().unwrap_or(""));
    }
    if v > 19 {
        if let Some(Some(ref ab)) = raw.v20_alarm_backlight {
            w.u32(1);
            w.u32(u32::from(ab.control_enabled));
            w.u32(ab.alarm_group_id);
            w.u32(ab.default_color_index);
            w.u32(u32::from(ab.color_by_severity_enabled));
            w.i16(ab.severity_rules.len() as i16);
            for rule in &ab.severity_rules {
                w.u32(rule.severity);
                w.u32(rule.color_index);
                w.u32(rule.flags);
            }
        } else {
            w.u32(0);
        }
    }
    if v > 20 {
        w.u8(raw.v21_brightness_mode.unwrap_or(0));
    }
    w.o
}

fn build_backlight_timezone_config(
    target_index: usize,
    target_storage: String,
    component_path: String,
    raw: &MainDocumentDataRaw,
) -> BacklightTimeZoneConfig {
    let bl_raw = raw.v12_backlight.as_ref();
    let backlight = BacklightConfig {
        saver_enabled: bl_raw.is_some_and(|b| b.saver_enabled != 0),
        timeout_minutes: bl_raw.and_then(|b| b.timeout_minutes),
        color_control_enabled: bl_raw.is_some_and(|b| b.color_enabled != 0),
        color_expression: bl_raw.and_then(|b| b.color_expr.as_ref()).map(summarize_expr),
        brightness_mode_raw: raw.v21_brightness_mode,
        brightness_mode: raw.v21_brightness_mode.and_then(BacklightBrightnessMode::from_raw),
        alarm_backlight: raw.v20_alarm_backlight.clone().flatten(),
    };

    let timezone = raw.v18_timezone.map(|tz| TimeZoneConfig {
        bias_minutes: tz.bias_minutes,
        auto_adjust_clock: tz.auto_adjust_clock != 0,
        dst: DstRuleConfig::from_raw(tz.dst_fields, tz.dst_bias_minutes),
        display_text: raw.v19_tz_display_text.clone().unwrap_or_default(),
    });

    let v5 = raw.v5_fields.unwrap_or([0; 3]);
    let usb = raw.v13_usb.unwrap_or(MainDocUsbRaw {
        usb_keyboard_enabled: 0,
        usb_keyboard_language: 0,
        usb_mouse_enabled: 0,
        usb_mouse_auto_hide_sec: 0,
    });
    let input_peripherals = InputPeripheralsConfig {
        operation_switch_enabled: raw.op_switch_enabled != 0,
        keypad_floating_decimal: v5[1] != 0,
        barcode_uses_enter: v5[2] != 0,
        usb_keyboard_enabled: usb.usb_keyboard_enabled != 0,
        usb_keyboard_language_raw: usb.usb_keyboard_language,
        usb_keyboard_language: UsbKeyboardLanguage::from_raw(usb.usb_keyboard_language),
        usb_mouse_enabled: usb.usb_mouse_enabled != 0,
        usb_mouse_auto_hide_sec: usb.usb_mouse_auto_hide_sec,
        panel_touch_enabled: raw.v14_panel_touch.unwrap_or(1) != 0,
    };

    BacklightTimeZoneConfig {
        target_index,
        target_storage,
        component_path,
        version: raw.version,
        backlight,
        timezone,
        input_peripherals,
    }
}

/// Reads Backlight, TimeZone/DST, and USB/Touch input settings from `Component <M>/MainDocumentData`.
pub fn read_backlight_timezone(cfb: &mut Cfb, target_index: usize) -> VijeoResult<BacklightTimeZoneConfig> {
    let target_storage = target_storage_name(cfb, target_index)?;
    let component_path = target_main_component(cfb, target_index)?;
    let stream_path = format!("{component_path}/MainDocumentData");
    let bytes = swx::stream(cfb, &stream_path)
        .ok_or_else(|| VijeoError::Internal(format!("missing stream {stream_path}")))?;
    let raw = parse_main_document_data(&bytes)
        .map_err(|e| VijeoError::Internal(format!("failed to parse {stream_path}: {e}")))?;
    Ok(build_backlight_timezone_config(target_index, target_storage, component_path, &raw))
}

/// Applies partial edits to `Component <M>/MainDocumentData` (Backlight, TimeZone/DST, and USB/Touch inputs)
/// while preserving every other field in the stream losslessly.
pub fn edit_backlight_timezone(
    cfb: &mut Cfb,
    target_index: usize,
    edits: &BacklightTimeZoneEdits,
) -> VijeoResult<BacklightTimeZoneConfig> {
    let target_storage = target_storage_name(cfb, target_index)?;
    let component_path = target_main_component(cfb, target_index)?;
    let stream_path = format!("{component_path}/MainDocumentData");
    let bytes = swx::stream(cfb, &stream_path)
        .ok_or_else(|| VijeoError::Internal(format!("missing stream {stream_path}")))?;
    let mut raw = parse_main_document_data(&bytes)
        .map_err(|e| VijeoError::Internal(format!("failed to parse {stream_path}: {e}")))?;

    if edits.backlight_saver_enabled.is_some()
        || edits.backlight_timeout_minutes.is_some()
        || edits.backlight_color_control_enabled.is_some()
        || edits.backlight_color_expression.is_some()
    {
        if raw.version <= 11 {
            return Err(VijeoError::invalid("version", format!("MainDocumentData version {} predates backlight block", raw.version)));
        }
        let bl = raw.v12_backlight.get_or_insert(MainDocBacklightRaw {
            saver_enabled: 0,
            timeout_minutes: None,
            color_enabled: 0,
            color_expr: None,
        });
        if let Some(timeout) = edits.backlight_timeout_minutes {
            if timeout == 0 {
                return Err(VijeoError::invalid("backlight_timeout_minutes", "timeout must be >= 1 minute"));
            }
            bl.timeout_minutes = Some(timeout);
            if edits.backlight_saver_enabled.is_none() {
                bl.saver_enabled = 1;
            }
        }
        if let Some(en) = edits.backlight_saver_enabled {
            bl.saver_enabled = u8::from(en);
            if en && bl.timeout_minutes.is_none() {
                bl.timeout_minutes = Some(10);
            }
            if !en {
                bl.timeout_minutes = None;
            }
        }
        if let Some(ref expr_str) = edits.backlight_color_expression {
            let trimmed = expr_str.trim();
            if trimmed.is_empty() {
                bl.color_expr = None;
                bl.color_enabled = 0;
            } else {
                let expr = Expr::parse_cond(trimmed).map_err(|e| {
                    VijeoError::invalid("backlight_color_expression", format!("invalid expression '{trimmed}': {e}"))
                })?;
                bl.color_expr = Some(expr);
                if edits.backlight_color_control_enabled.is_none() {
                    bl.color_enabled = 1;
                }
            }
        }
        if let Some(en) = edits.backlight_color_control_enabled {
            if en && bl.color_expr.is_none() {
                return Err(VijeoError::invalid(
                    "backlight_color_expression",
                    "backlight_color_expression is required when enabling backlight color control",
                ));
            }
            bl.color_enabled = u32::from(en);
            if !en {
                bl.color_expr = None;
            }
        }
    }

    if let Some(mode) = edits.backlight_brightness_mode {
        if raw.version <= 20 {
            return Err(VijeoError::invalid(
                "version",
                format!("MainDocumentData version {} predates brightness mode", raw.version),
            ));
        }
        raw.v21_brightness_mode = Some(mode.to_raw());
    }

    if edits.timezone_bias_minutes.is_some()
        || edits.auto_adjust_clock.is_some()
        || edits.dst.is_some()
    {
        if raw.version <= 17 {
            return Err(VijeoError::invalid(
                "version",
                format!("MainDocumentData version {} predates timezone block", raw.version),
            ));
        }
        let tz = raw.v18_timezone.get_or_insert(MainDocTimeZoneRaw {
            bias_minutes: 0,
            auto_adjust_clock: 0,
            dst_fields: [0; 13],
            dst_bias_minutes: -60,
        });
        if let Some(bias) = edits.timezone_bias_minutes {
            if !(-840..=840).contains(&bias) {
                return Err(VijeoError::invalid(
                    "timezone_bias_minutes",
                    format!("timezone_bias_minutes must be within -840..=840, got {bias}"),
                ));
            }
            tz.bias_minutes = bias;
        }
        if let Some(auto) = edits.auto_adjust_clock {
            tz.auto_adjust_clock = u32::from(auto);
        }
        if let Some(ref dst) = edits.dst {
            let (fields, bias) = dst.to_raw_fields();
            tz.dst_fields = fields;
            tz.dst_bias_minutes = bias;
        }
    }

    if let Some(ref text) = edits.timezone_display_text {
        if raw.version <= 18 {
            return Err(VijeoError::invalid(
                "version",
                format!("MainDocumentData version {} predates timezone display text", raw.version),
            ));
        }
        raw.v19_tz_display_text = Some(text.clone());
    }

    if edits.usb_keyboard_enabled.is_some()
        || edits.usb_keyboard_language.is_some()
        || edits.usb_mouse_enabled.is_some()
        || edits.usb_mouse_auto_hide_sec.is_some()
    {
        if raw.version <= 12 {
            return Err(VijeoError::invalid(
                "version",
                format!("MainDocumentData version {} predates USB input block", raw.version),
            ));
        }
        let usb = raw.v13_usb.get_or_insert(MainDocUsbRaw {
            usb_keyboard_enabled: 0,
            usb_keyboard_language: 0,
            usb_mouse_enabled: 0,
            usb_mouse_auto_hide_sec: 0,
        });
        if let Some(en) = edits.usb_keyboard_enabled {
            usb.usb_keyboard_enabled = u32::from(en);
        }
        if let Some(lang) = edits.usb_keyboard_language {
            usb.usb_keyboard_language = lang.to_raw();
        }
        if let Some(en) = edits.usb_mouse_enabled {
            usb.usb_mouse_enabled = u32::from(en);
        }
        if let Some(sec) = edits.usb_mouse_auto_hide_sec {
            usb.usb_mouse_auto_hide_sec = sec;
        }
    }

    if let Some(en) = edits.panel_touch_enabled {
        if raw.version <= 13 {
            return Err(VijeoError::invalid(
                "version",
                format!("MainDocumentData version {} predates panel touch setting", raw.version),
            ));
        }
        raw.v14_panel_touch = Some(u32::from(en));
    }

    let out = serialize_main_document_data(&raw);
    swx::write_stream(cfb, &stream_path, &out)?;
    Ok(build_backlight_timezone_config(target_index, target_storage, component_path, &raw))
}

// ============================================================================
// 2. EmailManager (`HMIManagers.dll` `CEmailManager`)
// ============================================================================

pub const EMAIL_MANAGER_VERSION: u32 = 1;

/// SMTP server configuration entry (`CEmailManager` in `HMIManagers.dll`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailServerConfig {
    pub server_id: i32,
    pub address: String,
    pub port: i32,
    pub auth_enabled: bool,
    pub username: String,
    pub password: String,
    pub sender_name: String,
    pub reply_address: String,
    pub retry_count: i32,
    pub time_before_retry: i32,
    pub is_selected: bool,
}

impl Default for EmailServerConfig {
    fn default() -> Self {
        Self {
            server_id: 1,
            address: String::new(),
            port: 25,
            auth_enabled: false,
            username: String::new(),
            password: String::new(),
            sender_name: String::new(),
            reply_address: String::new(),
            retry_count: 3,
            time_before_retry: 60,
            is_selected: true,
        }
    }
}

/// Email recipient / distribution group entry (`CEmailManager` in `HMIManagers.dll`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailGroupConfig {
    pub email_id: i32,
    pub server_id: i32,
    pub alias_name: String,
    pub email_address: String,
}

/// Decoded `Component <M>/EmailManager/EmailManager` configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailConfig {
    pub stream_present: bool,
    pub version: u32,
    pub enabled: bool,
    pub next_server_id: u32,
    pub next_group_id: u32,
    pub selected_server_id: i32,
    pub servers: Vec<EmailServerConfig>,
    pub groups: Vec<EmailGroupConfig>,
}

impl Default for EmailConfig {
    fn default() -> Self {
        Self {
            stream_present: false,
            version: EMAIL_MANAGER_VERSION,
            enabled: false,
            next_server_id: 1,
            next_group_id: 1,
            selected_server_id: 0,
            servers: Vec::new(),
            groups: Vec::new(),
        }
    }
}

/// Partial edits for `EmailManager/EmailManager`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailConfigEdits {
    pub enabled: Option<bool>,
    pub selected_server_id: Option<i32>,
    /// Replaces the entire server list when `Some`. Auto-assigns `server_id` for entries with `server_id <= 0`.
    pub servers: Option<Vec<EmailServerConfig>>,
    /// Replaces the entire recipient group list when `Some`. Auto-assigns `email_id` for entries with `email_id <= 0`.
    pub groups: Option<Vec<EmailGroupConfig>>,
}

/// Parses `EmailManager/EmailManager` (`HMIManagers.dll` `CEmailManager::Load` @ `0x630a06c0`).
pub fn parse_email_manager(bytes: &[u8]) -> Result<EmailConfig, String> {
    let mut r = Reader::new(bytes);
    let version = r.u32()?;
    let enabled = r.u8()? != 0;
    let next_server_id = r.u32()?;
    let next_group_id = r.u32()?;
    let server_count = r.u32()? as usize;
    if server_count > 1024 {
        return Err(format!("EmailManager: unreasonable server_count {server_count}"));
    }
    let mut servers = Vec::with_capacity(server_count);
    for _ in 0..server_count {
        servers.push(EmailServerConfig {
            server_id: r.i32()?,
            address: r.bstr()?,
            port: r.i32()?,
            auth_enabled: r.u8()? != 0,
            username: r.bstr()?,
            password: r.bstr()?,
            sender_name: r.bstr()?,
            reply_address: r.bstr()?,
            retry_count: r.i32()?,
            time_before_retry: r.i32()?,
            is_selected: r.u8()? != 0,
        });
    }
    let group_count = r.u32()? as usize;
    if group_count > 4096 {
        return Err(format!("EmailManager: unreasonable group_count {group_count}"));
    }
    let mut groups = Vec::with_capacity(group_count);
    for _ in 0..group_count {
        groups.push(EmailGroupConfig {
            email_id: r.i32()?,
            server_id: r.i32()?,
            alias_name: r.bstr()?,
            email_address: r.bstr()?,
        });
    }
    let selected_server_id = r.i32()?;
    r.expect_u32(END_MARK, "EmailManager")?;
    Ok(EmailConfig {
        stream_present: true,
        version,
        enabled,
        next_server_id,
        next_group_id,
        selected_server_id,
        servers,
        groups,
    })
}

/// Serializes `EmailConfig` matching `HMIManagers.dll` `CEmailManager::Save` @ `0x6309de30`.
pub fn serialize_email_manager(cfg: &EmailConfig) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(cfg.version);
    w.u8(u8::from(cfg.enabled));
    w.u32(cfg.next_server_id);
    w.u32(cfg.next_group_id);
    w.u32(cfg.servers.len() as u32);
    for s in &cfg.servers {
        w.i32(s.server_id);
        w.bstr(&s.address);
        w.i32(s.port);
        w.u8(u8::from(s.auth_enabled));
        w.bstr(&s.username);
        w.bstr(&s.password);
        w.bstr(&s.sender_name);
        w.bstr(&s.reply_address);
        w.i32(s.retry_count);
        w.i32(s.time_before_retry);
        w.u8(u8::from(s.is_selected));
    }
    w.u32(cfg.groups.len() as u32);
    for g in &cfg.groups {
        w.i32(g.email_id);
        w.i32(g.server_id);
        w.bstr(&g.alias_name);
        w.bstr(&g.email_address);
    }
    w.i32(cfg.selected_server_id);
    w.u32(END_MARK);
    w.o
}

/// Reads SMTP and recipient group configuration from `Component <M>/EmailManager/EmailManager`.
/// Returns `EmailConfig::default()` (`stream_present = false`) when the target has no `EmailManager` stream yet.
pub fn read_email_config(cfb: &mut Cfb, target_index: usize) -> VijeoResult<EmailConfig> {
    let component_path = target_main_component(cfb, target_index)?;
    let stream_path = format!("{component_path}/EmailManager/EmailManager");
    let Some(bytes) = swx::stream(cfb, &stream_path) else {
        return Ok(EmailConfig::default());
    };
    parse_email_manager(&bytes)
        .map_err(|e| VijeoError::Internal(format!("failed to parse {stream_path}: {e}")))
}

/// Edits `Component <M>/EmailManager/EmailManager` (creating the storage and stream if absent).
pub fn edit_email_config(
    cfb: &mut Cfb,
    target_index: usize,
    edits: &EmailConfigEdits,
) -> VijeoResult<EmailConfig> {
    let component_path = target_main_component(cfb, target_index)?;
    let storage_path = format!("{component_path}/EmailManager");
    let stream_path = format!("{storage_path}/EmailManager");

    let mut cfg = match swx::stream(cfb, &stream_path) {
        Some(bytes) => parse_email_manager(&bytes)
            .map_err(|e| VijeoError::Internal(format!("failed to parse {stream_path}: {e}")))?,
        None => EmailConfig::default(),
    };

    if let Some(en) = edits.enabled {
        cfg.enabled = en;
    }
    if let Some(mut servers) = edits.servers.clone() {
        let mut next_id = cfg.next_server_id.max(1) as i32;
        for s in &mut servers {
            if s.port <= 0 || s.port > 65535 {
                return Err(VijeoError::invalid("servers.port", format!("invalid SMTP port {}", s.port)));
            }
            if s.server_id <= 0 {
                s.server_id = next_id;
                next_id += 1;
            } else if s.server_id >= next_id {
                next_id = s.server_id + 1;
            }
        }
        cfg.next_server_id = next_id as u32;
        cfg.servers = servers;
        if edits.selected_server_id.is_none() {
            cfg.selected_server_id = cfg
                .servers
                .iter()
                .find(|s| s.is_selected)
                .or_else(|| cfg.servers.first())
                .map(|s| s.server_id)
                .unwrap_or(0);
        }
    }
    if let Some(mut groups) = edits.groups.clone() {
        let mut next_id = cfg.next_group_id.max(1) as i32;
        let fallback_server_id = cfg.selected_server_id;
        for g in &mut groups {
            if g.email_id <= 0 {
                g.email_id = next_id;
                next_id += 1;
            } else if g.email_id >= next_id {
                next_id = g.email_id + 1;
            }
            if g.server_id <= 0 && fallback_server_id > 0 {
                g.server_id = fallback_server_id;
            }
        }
        cfg.next_group_id = next_id as u32;
        cfg.groups = groups;
    }
    if let Some(sel) = edits.selected_server_id {
        cfg.selected_server_id = sel;
        for s in &mut cfg.servers {
            s.is_selected = s.server_id == sel;
        }
    }

    cfg.stream_present = true;
    ensure_storage(cfb, &storage_path)?;
    swx::write_stream(cfb, &stream_path, &serialize_email_manager(&cfg))?;
    Ok(cfg)
}

// ============================================================================
// 3. Printer (`TaylorWBCOM.dll` in `PrimaryTarget/Document`)
// ============================================================================

/// Printer driver type (`TaylorWBCOM.dll`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrinterType {
    EpsonEscp = 0,
    Text = 1,
    Pcl = 4,
    Epson4 = 5,
    Epson6 = 6,
    WinDefault = 7,
    HpPcl3 = 8,
}

impl PrinterType {
    pub fn from_raw(v: u16) -> Option<Self> {
        match v {
            0 => Some(Self::EpsonEscp),
            1 => Some(Self::Text),
            4 => Some(Self::Pcl),
            5 => Some(Self::Epson4),
            6 => Some(Self::Epson6),
            7 => Some(Self::WinDefault),
            8 => Some(Self::HpPcl3),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u16 {
        self as u16
    }
}

/// Serial printer parity (`TaylorWBCOM.dll`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrinterParity {
    None = 0,
    Odd = 1,
    Even = 2,
    Mark = 3,
    Space = 4,
}

impl PrinterParity {
    pub fn from_raw(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::None),
            1 => Some(Self::Odd),
            2 => Some(Self::Even),
            3 => Some(Self::Mark),
            4 => Some(Self::Space),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u32 {
        self as u32
    }
}

/// Serial printer stop bits (`TaylorWBCOM.dll`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrinterStopBits {
    One = 0,
    OnePointFive = 1,
    Two = 2,
}

impl PrinterStopBits {
    pub fn from_raw(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::One),
            1 => Some(Self::OnePointFive),
            2 => Some(Self::Two),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u32 {
        self as u32
    }
}

/// Serial printer flow control (`TaylorWBCOM.dll`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrinterFlowControl {
    DtrDsr = 0,
    XonXoff = 1,
    RtsCts = 2,
    None = 3,
    DtrCts = 4,
}

impl PrinterFlowControl {
    pub fn from_raw(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::DtrDsr),
            1 => Some(Self::XonXoff),
            2 => Some(Self::RtsCts),
            3 => Some(Self::None),
            4 => Some(Self::DtrCts),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u32 {
        self as u32
    }
}

/// Printer paper size (`TaylorWBCOM.dll`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaperSize {
    A4 = 0,
    Letter = 1,
}

impl PaperSize {
    pub fn from_raw(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::A4),
            1 => Some(Self::Letter),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u32 {
        self as u32
    }
}

/// Printer paper orientation (`TaylorWBCOM.dll` `0x63771b30` + `FUN_635b7d10`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaperOrientation {
    Portrait = 0,
    Landscape = 1,
}

impl PaperOrientation {
    pub fn from_raw(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Portrait),
            1 => Some(Self::Landscape),
            _ => None,
        }
    }

    pub fn to_raw(self) -> u32 {
        self as u32
    }
}

/// Decoded Printer configuration from `/Targets/<Target>/PrimaryTarget/Document`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrinterConfig {
    pub enabled: bool,
    pub printer_type_raw: u16,
    pub printer_type: Option<PrinterType>,
    pub port: String,
    pub baud_rate: u32,
    pub data_length: u32,
    pub parity_raw: u32,
    pub parity: Option<PrinterParity>,
    pub stop_bits_raw: u32,
    pub stop_bits: Option<PrinterStopBits>,
    pub flow_control_raw: u32,
    pub flow_control: Option<PrinterFlowControl>,
    pub ip_address: String,
    pub port_number: u32,
    pub timeout: u32,
    pub host_name: String,
    pub user_name: String,
    pub printer_name: String,
    pub printer_uri: String,
    pub orientation_raw: u32,
    pub orientation: Option<PaperOrientation>,
    pub paper_size_raw: u32,
    pub paper_size: Option<PaperSize>,
    pub width: u32,
    pub height: u32,
    pub top_margin: u32,
    pub bottom_margin: u32,
    pub transmit_delay: u32,
}

/// Partial edits for `PrimaryTarget/Document` Printer configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrinterConfigEdits {
    pub enabled: Option<bool>,
    pub printer_type: Option<PrinterType>,
    pub port: Option<String>,
    pub baud_rate: Option<u32>,
    pub data_length: Option<u32>,
    pub parity: Option<PrinterParity>,
    pub stop_bits: Option<PrinterStopBits>,
    pub flow_control: Option<PrinterFlowControl>,
    pub ip_address: Option<String>,
    pub port_number: Option<u32>,
    pub timeout: Option<u32>,
    pub host_name: Option<String>,
    pub user_name: Option<String>,
    pub printer_name: Option<String>,
    pub printer_uri: Option<String>,
    pub orientation: Option<PaperOrientation>,
    pub paper_size: Option<PaperSize>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub top_margin: Option<u32>,
    pub bottom_margin: Option<u32>,
    pub transmit_delay: Option<u32>,
}

struct PrinterBlockSpan {
    version: u32,
    start: usize,
    end: usize,
    enabled_raw: u16,
    mid_bytes: [u8; 8],
    printer_type_raw: u16,
    port: String,
    baud_rate: u32,
    data_length: u32,
    parity_raw: u32,
    stop_bits_raw: u32,
    flow_control_raw: u32,
    reserved_18: u32,
    ip_address: String,
    port_number: u32,
    timeout: u32,
    host_name: String,
    user_name: String,
    printer_name: String,
    printer_uri: String,
    orientation_raw: u32,
    reserved_40: u32,
    reserved_44: u32,
    paper_size_raw: u32,
    width: u32,
    height: u32,
    top_margin: u32,
    bottom_margin: u32,
    transmit_delay: u32,
    /// Raw trailing text-printer control code tables when `printer_type_raw == 1 && version > 0x30`.
    text_tables_raw: Vec<u8>,
}

impl PrinterBlockSpan {
    fn to_public(&self) -> PrinterConfig {
        PrinterConfig {
            enabled: self.enabled_raw != 0,
            printer_type_raw: self.printer_type_raw,
            printer_type: PrinterType::from_raw(self.printer_type_raw),
            port: self.port.clone(),
            baud_rate: self.baud_rate,
            data_length: self.data_length,
            parity_raw: self.parity_raw,
            parity: PrinterParity::from_raw(self.parity_raw),
            stop_bits_raw: self.stop_bits_raw,
            stop_bits: PrinterStopBits::from_raw(self.stop_bits_raw),
            flow_control_raw: self.flow_control_raw,
            flow_control: PrinterFlowControl::from_raw(self.flow_control_raw),
            ip_address: self.ip_address.clone(),
            port_number: self.port_number,
            timeout: self.timeout,
            host_name: self.host_name.clone(),
            user_name: self.user_name.clone(),
            printer_name: self.printer_name.clone(),
            printer_uri: self.printer_uri.clone(),
            orientation_raw: self.orientation_raw,
            orientation: PaperOrientation::from_raw(self.orientation_raw),
            paper_size_raw: self.paper_size_raw,
            paper_size: PaperSize::from_raw(self.paper_size_raw),
            width: self.width,
            height: self.height,
            top_margin: self.top_margin,
            bottom_margin: self.bottom_margin,
            transmit_delay: self.transmit_delay,
        }
    }

    fn serialize(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u16(self.enabled_raw);
        w.bytes(&self.mid_bytes);
        w.u16(self.printer_type_raw);
        w.cstring(&self.port);
        w.u32(self.baud_rate);
        w.u32(self.data_length);
        w.u32(self.parity_raw);
        w.u32(self.stop_bits_raw);
        w.u32(self.flow_control_raw);
        w.u32(self.reserved_18);
        w.cstring(&self.ip_address);
        w.u32(self.port_number);
        w.u32(self.timeout);
        w.cstring(&self.host_name);
        w.cstring(&self.user_name);
        w.cstring(&self.printer_name);
        w.cstring(&self.printer_uri);
        w.u32(self.orientation_raw);
        w.u32(self.reserved_40);
        w.u32(self.reserved_44);
        w.u32(self.paper_size_raw);
        w.u32(self.width);
        w.u32(self.height);
        w.u32(self.top_margin);
        w.u32(self.bottom_margin);
        w.u32(self.transmit_delay);
        if self.printer_type_raw == 1 && self.version > 0x30 {
            if !self.text_tables_raw.is_empty() {
                w.bytes(&self.text_tables_raw);
            } else {
                // Default empty Text printer control tables: n1=0, n2=0, 4 empty CStrings, u32=0
                w.u32(0);
                w.u32(0);
                for _ in 0..4 {
                    w.cstring("");
                }
                w.u32(0);
            }
        }
        w.o
    }
}

fn locate_printer_block(doc: &[u8]) -> Result<PrinterBlockSpan, String> {
    let mut r = Reader::new(doc);
    let version = r.u32()?;
    if !(0x45..=0x56).contains(&version) {
        return Err(format!("PrimaryTarget/Document: unsupported version {version:#x}"));
    }
    let _family = r.cstring()?;
    let _desc = r.cstring()?;
    let _color_mode = r.u16()?;
    let _model = r.cstring()?;
    let _init_panel = r.u32()?;
    let _ = r.bytes(10)?; // 5 × u16
    let _ip = r.cstring()?;
    let _mask = r.cstring()?;
    let _gw = r.cstring()?;
    let _ = r.bytes(14)?; // 3×u16 + 2×u16 (res) + 2×u16 (ds port, dl method)
    let _dl_path = r.cstring()?;
    let _ = r.bytes(22)?; // WebGate + WebServerPort + 3×u16 + WebGateInitialPanelID + 2×u32
    let n_arr = r.u32()? as usize;
    if n_arr > 4096 {
        return Err(format!("PrimaryTarget/Document: unreasonable n_arr {n_arr}"));
    }
    let _ = r.bytes(n_arr * 8)?;
    let _ = r.bytes(12)?; // u16 + u16 + u32 + u32 immediately preceding printer_enabled

    let start = r.p;
    let enabled_raw = r.u16()?;
    let mid_bytes: [u8; 8] = r.bytes(8)?.try_into().unwrap();
    let printer_type_raw = r.u16()?;
    let port = r.cstring()?;
    let baud_rate = r.u32()?;
    let data_length = r.u32()?;
    let parity_raw = r.u32()?;
    let stop_bits_raw = r.u32()?;
    let flow_control_raw = r.u32()?;
    let reserved_18 = r.u32()?;
    let ip_address = r.cstring()?;
    let port_number = r.u32()?;
    let timeout = r.u32()?;
    let host_name = r.cstring()?;
    let user_name = r.cstring()?;
    let printer_name = r.cstring()?;
    let printer_uri = r.cstring()?;
    let orientation_raw = r.u32()?;
    let reserved_40 = r.u32()?;
    let reserved_44 = r.u32()?;
    let paper_size_raw = r.u32()?;
    let width = r.u32()?;
    let height = r.u32()?;
    let top_margin = r.u32()?;
    let bottom_margin = r.u32()?;
    let transmit_delay = r.u32()?;

    let text_tables_raw = if printer_type_raw == 1 && version > 0x30 {
        let t_start = r.p;
        let n1 = r.u32()? as usize;
        if n1 > 4096 {
            return Err(format!("PrimaryTarget/Document: unreasonable text printer n1 {n1}"));
        }
        for _ in 1..n1 {
            let _ = r.cstring()?;
            let _ = r.cstring()?;
        }
        let n2 = r.u32()? as usize;
        if n2 > 4096 {
            return Err(format!("PrimaryTarget/Document: unreasonable text printer n2 {n2}"));
        }
        for _ in 1..n2 {
            let _ = r.cstring()?;
            let _ = r.cstring()?;
            let _ = r.cstring()?;
        }
        for _ in 0..4 {
            let _ = r.cstring()?;
        }
        let _ = r.u32()?;
        doc[t_start..r.p].to_vec()
    } else {
        Vec::new()
    };

    let end = r.p;
    Ok(PrinterBlockSpan {
        version,
        start,
        end,
        enabled_raw,
        mid_bytes,
        printer_type_raw,
        port,
        baud_rate,
        data_length,
        parity_raw,
        stop_bits_raw,
        flow_control_raw,
        reserved_18,
        ip_address,
        port_number,
        timeout,
        host_name,
        user_name,
        printer_name,
        printer_uri,
        orientation_raw,
        reserved_40,
        reserved_44,
        paper_size_raw,
        width,
        height,
        top_margin,
        bottom_margin,
        transmit_delay,
        text_tables_raw,
    })
}

/// Parses the Printer configuration block directly from `PrimaryTarget/Document` bytes.
pub fn parse_printer_config(doc: &[u8]) -> Result<PrinterConfig, String> {
    locate_printer_block(doc).map(|b| b.to_public())
}

/// Patches the Printer configuration block in `PrimaryTarget/Document` bytes losslessly, returning
/// the updated document bytes and decoded [`PrinterConfig`].
pub fn patch_printer_config(
    doc: &[u8],
    edits: &PrinterConfigEdits,
) -> VijeoResult<(Vec<u8>, PrinterConfig)> {
    let mut blk = locate_printer_block(doc)
        .map_err(|e| VijeoError::Internal(format!("failed to parse printer block: {e}")))?;

    if let Some(en) = edits.enabled {
        blk.enabled_raw = if en { 0xFFFF } else { 0x0000 };
    }
    if let Some(pt) = edits.printer_type {
        blk.printer_type_raw = pt.to_raw();
    }
    if let Some(ref port) = edits.port {
        blk.port = port.clone();
    }
    if let Some(baud) = edits.baud_rate {
        blk.baud_rate = baud;
    }
    if let Some(dl) = edits.data_length {
        if dl != 7 && dl != 8 {
            return Err(VijeoError::invalid("data_length", format!("data_length must be 7 or 8, got {dl}")));
        }
        blk.data_length = dl;
    }
    if let Some(p) = edits.parity {
        blk.parity_raw = p.to_raw();
    }
    if let Some(sb) = edits.stop_bits {
        blk.stop_bits_raw = sb.to_raw();
    }
    if let Some(fc) = edits.flow_control {
        blk.flow_control_raw = fc.to_raw();
    }
    if let Some(ref ip) = edits.ip_address {
        blk.ip_address = ip.clone();
    }
    if let Some(pn) = edits.port_number {
        blk.port_number = pn;
    }
    if let Some(to) = edits.timeout {
        blk.timeout = to;
    }
    if let Some(ref hn) = edits.host_name {
        blk.host_name = hn.clone();
    }
    if let Some(ref un) = edits.user_name {
        blk.user_name = un.clone();
    }
    if let Some(ref name) = edits.printer_name {
        blk.printer_name = name.clone();
    }
    if let Some(ref uri) = edits.printer_uri {
        blk.printer_uri = uri.clone();
    }
    if let Some(ori) = edits.orientation {
        blk.orientation_raw = ori.to_raw();
    }
    if let Some(ps) = edits.paper_size {
        blk.paper_size_raw = ps.to_raw();
    }
    if let Some(w) = edits.width {
        blk.width = w;
    }
    if let Some(h) = edits.height {
        blk.height = h;
    }
    if let Some(tm) = edits.top_margin {
        blk.top_margin = tm;
    }
    if let Some(bm) = edits.bottom_margin {
        blk.bottom_margin = bm;
    }
    if let Some(td) = edits.transmit_delay {
        blk.transmit_delay = td;
    }

    let replacement = blk.serialize();
    let mut out = Vec::with_capacity(doc.len() - (blk.end - blk.start) + replacement.len());
    out.extend_from_slice(&doc[..blk.start]);
    out.extend_from_slice(&replacement);
    out.extend_from_slice(&doc[blk.end..]);
    Ok((out, blk.to_public()))
}

/// Reads Printer configuration from `/Targets/<Target>/PrimaryTarget/Document`.
pub fn read_printer_config(cfb: &mut Cfb, target_index: usize) -> VijeoResult<PrinterConfig> {
    let base = target_base(cfb, target_index)?;
    let doc_path = format!("{base}/PrimaryTarget/Document");
    let doc = swx::stream(cfb, &doc_path)
        .ok_or_else(|| VijeoError::Internal(format!("missing stream {doc_path}")))?;
    parse_printer_config(&doc)
        .map_err(|e| VijeoError::Internal(format!("failed to parse {doc_path}: {e}")))
}

/// Applies partial edits to the Printer configuration inside `/Targets/<Target>/PrimaryTarget/Document`.
pub fn edit_printer_config(
    cfb: &mut Cfb,
    target_index: usize,
    edits: &PrinterConfigEdits,
) -> VijeoResult<PrinterConfig> {
    let base = target_base(cfb, target_index)?;
    let doc_path = format!("{base}/PrimaryTarget/Document");
    let doc = swx::stream(cfb, &doc_path)
        .ok_or_else(|| VijeoError::Internal(format!("missing stream {doc_path}")))?;
    let (patched, cfg) = patch_printer_config(&doc, edits)?;
    swx::write_stream(cfb, &doc_path, &patched)?;
    Ok(cfg)
}

// ============================================================================
// 4. Forms & Reports (`FormManagerUI.dll` `FormsAndGroups/FormList`)
// ============================================================================

/// Summary of an individual `FormsAndGroups/Form<N>` stream, when present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormSummary {
    pub stream_name: String,
    pub stream_index: u32,
    pub size_bytes: usize,
    pub version: Option<u32>,
}

/// Decoded `Component <M>/FormsAndGroups/FormList` report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormsReport {
    pub target_index: usize,
    pub target_storage: String,
    pub component_path: String,
    pub stream_present: bool,
    pub version: u32,
    pub flags: u32,
    pub name_server_folder_id: u32,
    pub next_form_id: u32,
    pub form_count: u32,
    pub forms: Vec<FormSummary>,
}

/// Decoded `FormList` header (`FormManagerUI.dll` `FUN_1002244a` Save / `FUN_10023275` Load).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormListHeader {
    pub version: u32,
    pub flags: u32,
    pub name_server_folder_id: u32,
    pub next_form_id: u32,
    pub form_count: u32,
}

/// Parses `FormsAndGroups/FormList` (25 bytes in Vijeo 6.3).
pub fn parse_form_list(bytes: &[u8]) -> Result<FormListHeader, String> {
    let mut r = Reader::new(bytes);
    let version = r.u32()?;
    let flags = r.u32()?;
    let name_server_folder_id = r.u32()?;
    let next_form_id = r.u32()?;
    let form_count = r.u32()?;
    r.expect_u32(END_MARK, "FormList")?;
    Ok(FormListHeader { version, flags, name_server_folder_id, next_form_id, form_count })
}

/// Lists Forms & Reports metadata from `Component <M>/FormsAndGroups/FormList` and any `Form<N>` streams.
pub fn list_forms(cfb: &mut Cfb, target_index: usize) -> VijeoResult<FormsReport> {
    let target_storage = target_storage_name(cfb, target_index)?;
    let component_path = target_main_component(cfb, target_index)?;
    let forms_dir = format!("{component_path}/FormsAndGroups");
    let list_path = format!("{forms_dir}/FormList");

    let Some(bytes) = swx::stream(cfb, &list_path) else {
        return Ok(FormsReport {
            target_index,
            target_storage,
            component_path,
            stream_present: false,
            version: 1,
            flags: 0,
            name_server_folder_id: 0,
            next_form_id: 1,
            form_count: 0,
            forms: Vec::new(),
        });
    };

    let hdr = parse_form_list(&bytes)
        .map_err(|e| VijeoError::Internal(format!("failed to parse {list_path}: {e}")))?;

    let mut form_entries: Vec<(u32, String)> = cfb
        .read_storage(&forms_dir)
        .map(|it| {
            it.filter(|e| e.is_stream())
                .filter_map(|e| {
                    let name = e.name().to_owned();
                    let num: u32 = name.strip_prefix("Form")?.parse().ok()?;
                    Some((num, name))
                })
                .collect()
        })
        .unwrap_or_default();
    form_entries.sort();

    let mut forms = Vec::with_capacity(form_entries.len());
    for (idx, name) in form_entries {
        let fpath = format!("{forms_dir}/{name}");
        let raw = swx::stream(cfb, &fpath).unwrap_or_default();
        let ver = if raw.len() >= 4 {
            Some(u32::from_le_bytes(raw[..4].try_into().unwrap()))
        } else {
            None
        };
        forms.push(FormSummary {
            stream_name: name,
            stream_index: idx,
            size_bytes: raw.len(),
            version: ver,
        });
    }

    Ok(FormsReport {
        target_index,
        target_storage,
        component_path,
        stream_present: true,
        version: hdr.version,
        flags: hdr.flags,
        name_server_folder_id: hdr.name_server_folder_id,
        next_form_id: hdr.next_form_id,
        form_count: hdr.form_count,
        forms,
    })
}

// ============================================================================
// 5. Aggregate Target Peripherals Read & Edit APIs
// ============================================================================

/// Complete peripherals summary for one target inside `.SwxCF`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetPeripheralsReport {
    pub target_index: usize,
    pub target_storage: String,
    pub component_path: String,
    pub data_files: DataFilesInventory,
    pub function_keys: FunctionKeysReport,
    pub illuminated_switches: IlluminatedSwitchesReport,
    pub backlight_timezone: BacklightTimeZoneConfig,
    pub email: EmailConfig,
    pub printer: PrinterConfig,
    pub forms: FormsReport,
}

/// Combined partial edits for target peripherals stored inside `.SwxCF`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetPeripheralsEdits {
    pub backlight_timezone: Option<BacklightTimeZoneEdits>,
    pub email: Option<EmailConfigEdits>,
    pub printer: Option<PrinterConfigEdits>,
    pub data_files_properties: Option<DataFilesPropertiesEdits>,
}

/// Reads all target peripherals (DataFiles, FunctionKeys, IlluminatedSwitches, Backlight/TimeZone,
/// Email, Printer, Forms) from an open `.SwxCF`.
pub fn read_target_peripherals(cfb: &mut Cfb, target_index: usize) -> VijeoResult<TargetPeripheralsReport> {
    let target_storage = target_storage_name(cfb, target_index)?;
    let component_path = target_main_component(cfb, target_index)?;
    let data_files = list_data_files_from_cfb(cfb, target_index)?;
    let function_keys = list_function_keys(cfb, target_index)?;
    let illuminated_switches = list_illuminated_switches(cfb, target_index)?;
    let backlight_timezone = read_backlight_timezone(cfb, target_index)?;
    let email = read_email_config(cfb, target_index)?;
    let printer = read_printer_config(cfb, target_index)?;
    let forms = list_forms(cfb, target_index)?;
    Ok(TargetPeripheralsReport {
        target_index,
        target_storage,
        component_path,
        data_files,
        function_keys,
        illuminated_switches,
        backlight_timezone,
        email,
        printer,
        forms,
    })
}

/// Applies batched edits across Backlight/TimeZone, Email, Printer, and DataFilesProperties on an open `.SwxCF`,
/// returning the updated [`TargetPeripheralsReport`].
pub fn edit_target_peripherals(
    cfb: &mut Cfb,
    target_index: usize,
    edits: &TargetPeripheralsEdits,
) -> VijeoResult<TargetPeripheralsReport> {
    if let Some(ref bt) = edits.backlight_timezone {
        edit_backlight_timezone(cfb, target_index, bt)?;
    }
    if let Some(ref em) = edits.email {
        edit_email_config(cfb, target_index, em)?;
    }
    if let Some(ref pr) = edits.printer {
        edit_printer_config(cfb, target_index, pr)?;
    }
    if let Some(ref df) = edits.data_files_properties {
        edit_data_files_properties(cfb, target_index, df)?;
    }
    read_target_peripherals(cfb, target_index)
}
