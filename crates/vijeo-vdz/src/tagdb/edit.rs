//! Editing of variables, folders, alarms, and alarm groups on `TagDb`.

use serde::{Deserialize, Serialize};

use super::props::{encode_props, get, initial, set, set_text, Prop};
use super::{
    class_header, find_all, folder_path, has_alarm_props, is_numeric_type, is_signed_int_type,
    prop, prop_numeric_f64, put_u32, splice, u32_at, utf16, utf16_bytes, Folder, NumericAlarmType,
    TagDb, Var, CLS_FOLDER, CLS_FOLDERS, CLS_GROUPS, CLS_VAR, MARK,
};

/// Variable settings when creating or updating a variable. `None` = leave unchanged; empty string = clear.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// `Internal` / `External`.
    pub source: Option<String>,
    pub scan_group: Option<String>,
    pub address: Option<String>,
    pub description: Option<String>,
    pub initial_value: Option<String>,
    pub logging_group: Option<String>,
    pub string_bytes: Option<u32>,
}

/// BOOL variable alarm settings when creating or updating. `None` = leave unchanged (on creation: enabled, When High,
/// severity 1, no group).
#[derive(Debug, Clone, Default)]
pub struct AlarmSettings {
    pub enabled: Option<bool>,
    pub message: Option<String>,
    /// `when high` / `when low`.
    pub trigger: Option<String>,
    pub severity: Option<u32>,
    /// Alarm group; empty or `None` = no group.
    pub group: Option<String>,
}

/// Numeric variable (`INT`, `UINT`, `DINT`, `UDINT`, `Integer`, `REAL`) alarm settings when creating or updating.
/// `None` on a field = leave unchanged. For limits/deviations (`lolo`/`lo`/`hi`/`hihi`/`minor`/`major`):
/// `Some(Some(v))` enables the limit with value `v`; `Some(None)` disables that limit; `None` leaves it unchanged.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NumericAlarmSettings {
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Alarm message (`Some("")` = clear message).
    #[serde(default)]
    pub message: Option<String>,
    /// `"Limit Alarms"` (`"limit"`), `"Deviation (Percent)"` (`"deviation_percent"`), or `"Deviation (Fixed)"` (`"deviation_fixed"`).
    #[serde(default)]
    pub alarm_type: Option<String>,
    #[serde(default)]
    pub deadband: Option<f64>,
    #[serde(default)]
    pub lolo: Option<Option<f64>>,
    #[serde(default)]
    pub lo: Option<Option<f64>>,
    #[serde(default)]
    pub hi: Option<Option<f64>>,
    #[serde(default)]
    pub hihi: Option<Option<f64>>,
    #[serde(default)]
    pub target: Option<f64>,
    #[serde(default)]
    pub minor: Option<Option<f64>>,
    #[serde(default)]
    pub major: Option<Option<f64>>,
    /// Severity 1..=999 (defaults to 1 when omitted).
    #[serde(default)]
    pub severity: Option<u32>,
    /// Alarm group; empty or `"None"` = no group.
    #[serde(default)]
    pub group: Option<String>,
}

/// Alarm property IDs on a variable (BOOL and numeric).
const ALARM_PROPS: [u32; 21] = [
    prop::ALARM,
    prop::ALARM_MESSAGE,
    prop::ALARM_TRIGGER,
    prop::ALARM_SEVERITY,
    prop::ALARM_TYPE,
    prop::ALARM_DEADBAND,
    prop::ALARM_LOLO_ENABLED,
    prop::ALARM_LOLO,
    prop::ALARM_LO_ENABLED,
    prop::ALARM_LO,
    prop::ALARM_HI_ENABLED,
    prop::ALARM_HI,
    prop::ALARM_HIHI_ENABLED,
    prop::ALARM_HIHI,
    prop::ALARM_TARGET,
    prop::ALARM_MINOR_ENABLED,
    prop::ALARM_MINOR,
    prop::ALARM_MAJOR_ENABLED,
    prop::ALARM_MAJOR,
    prop::ALARM_FLAG,
    prop::ALARM_GROUP,
];

/// Creatable data types and their binary codes.
pub const CREATABLE_TYPES: [(&str, u32); 8] = [("BOOL", 0), ("INT", 8), ("UINT", 9), ("DINT", 10), ("UDINT", 11), ("Integer", 7), ("REAL", 2), ("STRING", 3)];

/// Input range (`0x14` enabled, `0x15` min f64, `0x16` max f64) on a numeric variable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputRangeSpec {
    pub enabled: bool,
    pub min: f64,
    pub max: f64,
}

/// Data scaling (`0x36` enabled, `0x37`..`0x3A` f64) on an external numeric variable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataScalingSpec {
    pub enabled: bool,
    pub raw_min: f64,
    pub raw_max: f64,
    pub scaled_min: f64,
    pub scaled_max: f64,
}

/// Additional scalar settings verified in 6.3 (`Sharing`, `Retentive`, `InputRange`, `DataScaling`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtraSettings {
    /// `"None"` or `"Read Only"` (`prop::SHARING` 0x06, type 8 = 2; `"Read Write"` not verified in corpus).
    #[serde(default)]
    pub sharing: Option<String>,
    /// Retentive (`prop::RETENTIVE` 0x09, type 2 = 1; Internal variables only).
    #[serde(default)]
    pub retentive: Option<bool>,
    /// Input range (numeric variables only).
    #[serde(default)]
    pub input_range: Option<InputRangeSpec>,
    /// Data scaling (External numeric variables only).
    #[serde(default)]
    pub data_scaling: Option<DataScalingSpec>,
}

/// Summary returned by [`TagDb::retype_variable`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetypeReport {
    /// Preserved variable OID in `TagDatabase` (keeps panel/script `{T,2:1.<id>,Name}` links intact).
    pub var_id: u32,
    pub name: String,
    pub old_type: String,
    pub new_type: String,
    /// Preserved device address on External variables (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Incompatible settings cleared during retype (e.g., alarms, input range, data scaling).
    #[serde(default)]
    pub cleared: Vec<String>,
    /// Non-fatal adjustments or warnings (e.g., clamped initial value/limits, bit suffix stripped, verify PLC address).
    #[serde(default)]
    pub warnings: Vec<String>,
}

pub(crate) fn int_bounds_f64(ty: &str) -> Option<(f64, f64)> {
    Some(match ty {
        "INT" => (i16::MIN as f64, i16::MAX as f64),
        "UINT" => (0.0, u16::MAX as f64),
        "DINT" | "Integer" => (i32::MIN as f64, i32::MAX as f64),
        "UDINT" => (0.0, u32::MAX as f64),
        _ => return None,
    })
}

fn format_compact_f64(v: f64) -> String {
    if v == 0.0 {
        "0".into()
    } else if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        v.to_string()
    }
}

fn type_bit_class(ty: &str) -> u8 {
    match ty {
        "BOOL" => 1,
        "INT" | "UINT" => 16,
        "DINT" | "UDINT" | "Integer" | "REAL" => 32,
        "STRING" => 0,
        _ => 0,
    }
}

/// Outcome of [`retype_scalar_props`].
pub(super) struct RetypePropsOutcome {
    pub cleared: Vec<String>,
    pub warnings: Vec<String>,
    pub removed_alarm_msg_id: Option<u32>,
}

/// Converts a scalar property list in place from `old_ty` to `new_ty` (code `new_code`), preserving
/// identity/folder/description/sharing/retentive/scan_group/logging_group/address while updating all
/// type-dependent binary fields (`TYPE`, `0x2E..0x35`, `BYTES`, `INITIAL`, `INPUT_RANGE`, `DATA_SCALING`,
/// and BOOL/numeric alarms).
pub(super) fn retype_scalar_props(
    props: &mut Vec<Prop>,
    old_ty: &str,
    new_ty: &str,
    new_code: u32,
    string_bytes: Option<u32>,
    external: bool,
    include_type_prop: bool,
) -> Result<RetypePropsOutcome, String> {
    let mut cleared = Vec::new();
    let mut warnings = Vec::new();
    let mut removed_alarm_msg_id: Option<u32> = None;

    if new_ty == "UDINT" && !external {
        return Err("UDINT is only supported as an External variable (in Vijeo 6.3 an Internal UDINT fails with Error 1110)".into());
    }
    let resolved_bytes = if new_ty == "STRING" {
        let b = string_bytes
            .or_else(|| get(props, prop::BYTES).and_then(Prop::int))
            .unwrap_or(20);
        if !(1..=1024).contains(&b) {
            return Err("string_bytes: must be between 1 and 1024".into());
        }
        Some(b)
    } else if string_bytes.is_some() {
        return Err("string_bytes applies only to STRING variables".into());
    } else {
        None
    };

    // 1. prop::TYPE (0x01) — omitted for BOOL in 4005 records and omitted on UDT member children.
    if include_type_prop {
        if new_code == 0 {
            props.retain(|p| p.id != prop::TYPE);
        } else {
            set(props, Prop::u32_value(prop::TYPE, 1, new_code));
        }
    }

    // 2. Integer format properties (0x2E DataFormat, 0x2F Signed, 0x30 DataLength, 0x34/0x35 bitfield).
    props.retain(|p| !matches!(p.id, 0x2E | 0x2F | 0x30 | 0x34 | 0x35));
    if include_type_prop {
        match new_ty {
            "INT" => {
                set(props, Prop::u32_value(0x2F, 14, 0)); // 2sComplement, 16Bits default
            }
            "UINT" => {
                // Unsigned + 16Bits match the 4004 template defaults.
            }
            "DINT" | "Integer" => {
                set(props, Prop::u32_value(0x2F, 14, 0)); // 2sComplement
                set(props, Prop::u32_value(0x30, 15, 1)); // 32Bits
            }
            "UDINT" => {
                set(props, Prop::u32_value(0x30, 15, 1)); // Unsigned default + 32Bits
            }
            _ => {}
        }
    }

    // 3. prop::BYTES (0x29) — STRING only.
    if let Some(b) = resolved_bytes {
        set(props, Prop::u32_value(prop::BYTES, 3, b));
    } else {
        props.retain(|p| p.id != prop::BYTES);
    }

    // 4. Device address (0x2B) — preserve where valid; strip explicit :X<bit> when leaving BOOL.
    if external && !old_ty.eq_ignore_ascii_case(new_ty) {
        if let Some(addr) = get(props, prop::ADDRESS).and_then(Prop::text) {
            if old_ty == "BOOL" && new_ty != "BOOL" {
                if let Some((base, suffix)) = addr.rsplit_once(':') {
                    let s = suffix.trim();
                    if (s.starts_with('X') || s.starts_with('x'))
                        && s.len() > 1
                        && s[1..].chars().all(|c| c.is_ascii_digit())
                    {
                        set_text(props, prop::ADDRESS, base);
                        warnings.push(format!(
                            "stripped bit suffix ':{s}' from device address ('{addr}' -> '{base}')"
                        ));
                    } else {
                        warnings.push(format!("verify device address '{addr}' is compatible with {new_ty}"));
                    }
                } else {
                    warnings.push(format!("verify device address '{addr}' is compatible with {new_ty}"));
                }
            } else if old_ty != "BOOL" && new_ty == "BOOL" {
                if !addr.contains(':') {
                    warnings.push(format!(
                        "verify device address '{addr}' is compatible with BOOL (may need a bit suffix such as ':X0')"
                    ));
                }
            } else if type_bit_class(old_ty) != type_bit_class(new_ty) {
                warnings.push(format!(
                    "verify device address '{addr}' register/word width for {new_ty}"
                ));
            }
        }
    }

    // 5. Initial value (0x08).
    let old_signed = is_signed_int_type(old_ty);
    let old_init_num: Option<f64> = if is_numeric_type(old_ty) {
        prop_numeric_f64(props, prop::INITIAL, old_signed)
    } else if old_ty == "BOOL" {
        get(props, prop::INITIAL).and_then(Prop::int).map(|n| if n != 0 { 1.0 } else { 0.0 })
    } else {
        None
    };
    let old_init_text: Option<String> = if old_ty == "STRING" {
        get(props, prop::INITIAL).and_then(Prop::text)
    } else {
        None
    };
    props.retain(|p| p.id != prop::INITIAL);

    if !external {
        match new_ty {
            "BOOL" => {
                let bval = if let Some(n) = old_init_num {
                    if n != 0.0 && n != 1.0 {
                        warnings.push(format!("initial_value {} converted to BOOL On", format_compact_f64(n)));
                    }
                    n != 0.0
                } else if let Some(ref s) = old_init_text {
                    match s.trim().to_ascii_lowercase().as_str() {
                        "1" | "true" | "on" | "enabled" => true,
                        "" | "0" | "false" | "off" | "disabled" => false,
                        other => {
                            warnings.push(format!("initial_value '{other}' is not a valid BOOL; reset to Off"));
                            false
                        }
                    }
                } else {
                    false
                };
                if bval {
                    set(props, Prop::u32_value(prop::INITIAL, 3, 1));
                }
            }
            "STRING" => {
                let max_len = resolved_bytes.unwrap_or(20) as usize;
                let text = if let Some(s) = old_init_text {
                    s
                } else if let Some(n) = old_init_num {
                    if n == 0.0 {
                        String::new()
                    } else if old_ty == "BOOL" {
                        "1".into()
                    } else {
                        format_compact_f64(n)
                    }
                } else {
                    String::new()
                };
                if !text.is_empty() {
                    let truncated: String = text.chars().take(max_len).collect();
                    if truncated.len() < text.len() {
                        warnings.push(format!("initial_value truncated to {max_len} characters for STRING"));
                    }
                    set(props, Prop::text_value(prop::INITIAL, &truncated));
                }
            }
            "REAL" => {
                let v = if let Some(n) = old_init_num {
                    if n.is_finite() { n } else { 0.0 }
                } else if let Some(ref s) = old_init_text {
                    let t = s.trim();
                    if t.is_empty() {
                        0.0
                    } else if let Ok(parsed) = t.parse::<f64>() {
                        if parsed.is_finite() { parsed } else { 0.0 }
                    } else {
                        warnings.push(format!("initial_value '{t}' is not numeric; reset to 0"));
                        0.0
                    }
                } else {
                    0.0
                };
                set(props, Prop::double_value(prop::INITIAL, v));
            }
            _ => {
                // Integer types: INT, UINT, DINT, UDINT, Integer.
                let (lo, hi) = int_bounds_f64(new_ty).unwrap_or((i32::MIN as f64, i32::MAX as f64));
                let raw = if let Some(n) = old_init_num {
                    if n.is_finite() { n } else { 0.0 }
                } else if let Some(ref s) = old_init_text {
                    let t = s.trim();
                    if t.is_empty() {
                        0.0
                    } else if let Ok(parsed) = t.parse::<f64>() {
                        if parsed.is_finite() { parsed } else { 0.0 }
                    } else {
                        warnings.push(format!("initial_value '{t}' is not numeric; reset to 0"));
                        0.0
                    }
                } else {
                    0.0
                };
                let clamped = raw.round().clamp(lo, hi);
                if clamped != raw {
                    warnings.push(format!(
                        "initial_value {} adjusted to {} for {new_ty}",
                        format_compact_f64(raw),
                        format_compact_f64(clamped)
                    ));
                }
                set(props, Prop::u32_value(prop::INITIAL, 3, (clamped as i64) as u32));
            }
        }
    }

    // 6. Input range (0x14, 0x15, 0x16).
    let ir_enabled = get(props, prop::INPUT_RANGE).and_then(Prop::int).is_some_and(|v| v != 0);
    if !is_numeric_type(new_ty) {
        if ir_enabled {
            cleared.push("input_range".into());
        }
        props.retain(|p| ![prop::INPUT_RANGE, prop::MIN, prop::MAX].contains(&p.id));
    } else if ir_enabled {
        let mut mn = prop_numeric_f64(props, prop::MIN, old_signed).unwrap_or(0.0);
        let mut mx = prop_numeric_f64(props, prop::MAX, old_signed).unwrap_or(0.0);
        if let Some((lo, hi)) = int_bounds_f64(new_ty) {
            let nmn = mn.round().clamp(lo, hi);
            let nmx = mx.round().clamp(lo, hi);
            if nmn != mn || nmx != mx {
                warnings.push(format!(
                    "input_range {}..{} adjusted to {}..{} for {new_ty}",
                    format_compact_f64(mn),
                    format_compact_f64(mx),
                    format_compact_f64(nmn),
                    format_compact_f64(nmx)
                ));
                mn = nmn;
                mx = nmx;
            }
        }
        if mn > mx {
            mn = mx;
        }
        super::limits::set_range(props, new_ty, mn, mx)?;
    } else {
        // Remove stale REAL ty=5 zeros when input range is disabled.
        props.retain(|p| ![prop::INPUT_RANGE, prop::MIN, prop::MAX].contains(&p.id));
    }

    // 7. Data scaling (0x36..0x3A).
    let ds_enabled = get(props, prop::DATA_SCALING).and_then(Prop::int).is_some_and(|v| v != 0);
    if !is_numeric_type(new_ty) || !external {
        if ds_enabled {
            cleared.push("data_scaling".into());
        }
        props.retain(|p| ![prop::DATA_SCALING, prop::RAW_MIN, prop::RAW_MAX, prop::SCALED_MIN, prop::SCALED_MAX].contains(&p.id));
    } else if ds_enabled {
        let rmin = prop_numeric_f64(props, prop::RAW_MIN, old_signed).unwrap_or(0.0);
        let rmax = prop_numeric_f64(props, prop::RAW_MAX, old_signed).unwrap_or(100.0);
        let smin = prop_numeric_f64(props, prop::SCALED_MIN, old_signed).unwrap_or(0.0);
        let smax = prop_numeric_f64(props, prop::SCALED_MAX, old_signed).unwrap_or(100.0);
        super::limits::set_scaling(props, new_ty, [rmin, rmax, smin, smax])?;
    } else {
        props.retain(|p| ![prop::DATA_SCALING, prop::RAW_MIN, prop::RAW_MAX, prop::SCALED_MIN, prop::SCALED_MAX].contains(&p.id));
    }

    // 8. Alarms (BOOL vs numeric vs STRING).
    let had_alarm = has_alarm_props(props);
    if new_ty == "STRING" || (old_ty == "BOOL") != (new_ty == "BOOL") {
        if had_alarm {
            removed_alarm_msg_id = get(props, prop::ALARM_MESSAGE)
                .and_then(Prop::int)
                .filter(|&id| id != u32::MAX);
            if new_ty == "STRING" {
                cleared.push("alarm (STRING does not support alarms)".into());
            } else {
                cleared.push(format!("alarm (incompatible between {old_ty} and {new_ty})"));
            }
        }
        props.retain(|p| !ALARM_PROPS.contains(&p.id));
    } else if is_numeric_type(old_ty) && is_numeric_type(new_ty) {
        if !had_alarm {
            // Strip any stale REAL ty=5 default alarm zeros.
            props.retain(|p| !ALARM_PROPS.contains(&p.id));
        } else {
            let is_real = new_ty == "REAL";
            let enc_num = |id: u32, val: f64| -> Prop {
                if is_real {
                    Prop::double_value(id, val)
                } else {
                    Prop::u32_value(id, 3, (val as i64) as u32)
                }
            };
            let clamp_for_new = |field: &str, val: f64, non_neg: bool, warns: &mut Vec<String>| -> f64 {
                let mut out = if val.is_finite() { val } else { 0.0 };
                if non_neg && out < 0.0 {
                    out = 0.0;
                }
                if let Some((lo, hi)) = int_bounds_f64(new_ty) {
                    let lo = if non_neg { lo.max(0.0) } else { lo };
                    out = out.round().clamp(lo, hi);
                }
                if out != val {
                    warns.push(format!(
                        "alarm.{field} {} adjusted to {} for {new_ty}",
                        format_compact_f64(val),
                        format_compact_f64(out)
                    ));
                }
                out
            };

            let flag_on = |ps: &[Prop], id: u32| get(ps, id).and_then(Prop::int).is_some_and(|v| v != 0);
            let old_deadband = prop_numeric_f64(props, prop::ALARM_DEADBAND, old_signed);
            let old_target = prop_numeric_f64(props, prop::ALARM_TARGET, old_signed);

            let mut limits: [(&str, u32, u32, Option<f64>); 4] = [
                ("lolo", prop::ALARM_LOLO_ENABLED, prop::ALARM_LOLO, None),
                ("lo", prop::ALARM_LO_ENABLED, prop::ALARM_LO, None),
                ("hi", prop::ALARM_HI_ENABLED, prop::ALARM_HI, None),
                ("hihi", prop::ALARM_HIHI_ENABLED, prop::ALARM_HIHI, None),
            ];
            for (label, f_id, v_id, slot) in &mut limits {
                if flag_on(props, *f_id) {
                    let v = prop_numeric_f64(props, *v_id, old_signed).unwrap_or(0.0);
                    *slot = Some(clamp_for_new(label, v, false, &mut warnings));
                }
            }
            // Enforce strict ordering lolo < lo < hi < hihi after clamping; disable colliding limits cleanly.
            let mut prev_lim: Option<(&str, f64)> = None;
            for (label, _, _, slot) in &mut limits {
                if let Some(cur) = *slot {
                    if let Some((plabel, pval)) = prev_lim {
                        if cur <= pval {
                            warnings.push(format!(
                                "alarm.{label} ({}) disabled after retype to {new_ty} (collided with {plabel}={})",
                                format_compact_f64(cur),
                                format_compact_f64(pval)
                            ));
                            *slot = None;
                            continue;
                        }
                    }
                    prev_lim = Some((label, cur));
                }
            }

            let mut minor = flag_on(props, prop::ALARM_MINOR_ENABLED).then(|| {
                let v = prop_numeric_f64(props, prop::ALARM_MINOR, old_signed).unwrap_or(0.0);
                clamp_for_new("minor", v, true, &mut warnings)
            });
            let major = flag_on(props, prop::ALARM_MAJOR_ENABLED).then(|| {
                let v = prop_numeric_f64(props, prop::ALARM_MAJOR, old_signed).unwrap_or(0.0);
                clamp_for_new("major", v, true, &mut warnings)
            });
            if let (Some(mn), Some(mj)) = (minor, major) {
                if mn > mj {
                    warnings.push(format!(
                        "alarm.minor ({}) clamped to major ({}) for {new_ty}",
                        format_compact_f64(mn),
                        format_compact_f64(mj)
                    ));
                    minor = Some(mj);
                }
            }

            // Re-encode deadband & target.
            if let Some(db) = old_deadband {
                let ndb = clamp_for_new("deadband", db, true, &mut warnings);
                if is_real || ndb != 0.0 {
                    set(props, enc_num(prop::ALARM_DEADBAND, ndb));
                } else {
                    props.retain(|p| p.id != prop::ALARM_DEADBAND);
                }
            }
            if let Some(tgt) = old_target {
                let ntgt = clamp_for_new("target", tgt, false, &mut warnings);
                if is_real || ntgt != 0.0 {
                    set(props, enc_num(prop::ALARM_TARGET, ntgt));
                } else {
                    props.retain(|p| p.id != prop::ALARM_TARGET);
                }
            }
            // Re-encode limits & deviations.
            for (_, f_id, v_id, slot) in limits {
                match slot {
                    Some(val) => {
                        set(props, Prop::byte_value(f_id, 1));
                        set(props, enc_num(v_id, val));
                    }
                    None => {
                        props.retain(|p| p.id != f_id);
                        if is_real {
                            set(props, Prop::double_value(v_id, 0.0));
                        } else {
                            props.retain(|p| p.id != v_id);
                        }
                    }
                }
            }
            for (f_id, v_id, slot) in [
                (prop::ALARM_MINOR_ENABLED, prop::ALARM_MINOR, minor),
                (prop::ALARM_MAJOR_ENABLED, prop::ALARM_MAJOR, major),
            ] {
                match slot {
                    Some(val) => {
                        set(props, Prop::byte_value(f_id, 1));
                        set(props, enc_num(v_id, val));
                    }
                    None => {
                        props.retain(|p| p.id != f_id);
                        if is_real {
                            set(props, Prop::double_value(v_id, 0.0));
                        } else {
                            props.retain(|p| p.id != v_id);
                        }
                    }
                }
            }
        }
    }

    Ok(RetypePropsOutcome { cleared, warnings, removed_alarm_msg_id })
}

/// Properties that define what a variable is or how it is configured: when borrowing another variable of the same
/// type as a template, only the remaining properties (format, default limits…) are copied.
const SETTING_PROPS: [u32; 41] = [
    prop::TYPE,
    prop::NAME,
    prop::DESCRIPTION,
    prop::SHARING,
    prop::INITIAL,
    prop::RETENTIVE,
    prop::ALARM,
    prop::ALARM_MESSAGE,
    prop::INPUT_RANGE,
    prop::MIN,
    prop::MAX,
    prop::ALARM_TYPE,
    prop::ALARM_DEADBAND,
    prop::ALARM_LOLO_ENABLED,
    prop::ALARM_LOLO,
    prop::ALARM_LO_ENABLED,
    prop::ALARM_LO,
    prop::ALARM_HI_ENABLED,
    prop::ALARM_HI,
    prop::ALARM_HIHI_ENABLED,
    prop::ALARM_HIHI,
    prop::ALARM_TARGET,
    prop::ALARM_MINOR_ENABLED,
    prop::ALARM_MINOR,
    prop::ALARM_MAJOR_ENABLED,
    prop::ALARM_MAJOR,
    prop::ALARM_FLAG,
    prop::ALARM_TRIGGER,
    prop::ALARM_SEVERITY,
    prop::BYTES,
    prop::ADDRESS,
    prop::DATA_SCALING,
    prop::RAW_MIN,
    prop::RAW_MAX,
    prop::SCALED_MIN,
    prop::SCALED_MAX,
    prop::ALARM_GROUP,
    prop::LOGGING_GROUP,
    prop::SCAN_GROUP,
    prop::PARENT,
    prop::EXTERNAL,
];

fn group_label(kind: &str) -> &'static str {
    match kind {
        "scan" => "scan",
        "logging" => "logging",
        _ => "alarm",
    }
}

impl TagDb {
    /// Replaces the properties of a top-level variable and updates its in-memory offsets.
    pub(super) fn replace_var_props(&mut self, var_id: u32, props: Vec<Prop>) -> Result<(), String> {
        let idx = self.vars.iter().position(|v| v.id == var_id).ok_or("variable not found")?;
        let (at, props_end) = (self.vars[idx].at, self.vars[idx].props_end);
        let enc = encode_props(&props);
        let old_len = props_end - (at + 12);
        let delta = enc.len() as isize - old_len as isize;
        splice(&mut self.b, at + 12, props_end, &enc);
        self.shift_b(props_end, delta);
        self.vars[idx].props = props;
        Ok(())
    }

    /// Recomputes folder paths and full variable names after renaming or moving a folder.
    fn refresh_paths(&mut self) {
        let paths: Vec<String> = self.folders.iter().map(|f| folder_path(&self.folders, f.id)).collect();
        for (f, p) in self.folders.iter_mut().zip(paths) {
            f.path = p;
        }
        for v in &mut self.vars {
            let short = get(&v.props, prop::NAME)
                .and_then(Prop::int)
                .and_then(|id| self.names.name(id))
                .map(str::to_owned)
                .unwrap_or_else(|| format!("#{}", v.id));
            let parent = get(&v.props, prop::PARENT).and_then(Prop::int).unwrap_or(0);
            v.name = match self.folders.iter().find(|f| f.id == parent) {
                Some(f) => format!("{}.{short}", f.path),
                None => short,
            };
        }
        self.rebuild_lookup_maps();
    }

    fn var_hint(&self, name: &str) -> String {
        vijeo_core::format_suggestions(name, self.vars.iter().filter(|v| !v.system).map(|v| v.name.as_str()))
    }

    fn folder_hint(&self, path: &str) -> String {
        vijeo_core::format_suggestions(path, self.folders.iter().map(|f| f.path.as_str()))
    }

    pub(super) fn group_id(&self, kind: &str, name: &str) -> Result<u32, String> {
        let all = self.groups.get(kind).cloned().unwrap_or_default();
        let mut matches = all.iter().filter(|(id, n)| {
            n.eq_ignore_ascii_case(name.trim())
                || (kind == "scan" && self.scan_name_ids.get(id)
                    .and_then(|ns_id| self.names.name(*ns_id))
                    .is_some_and(|internal| internal.eq_ignore_ascii_case(name.trim())))
        });
        let first = matches.next();
        if matches.next().is_some() {
            return Err(format!("ambiguous {kind} group '{name}'"));
        }
        first.map(|(id, _)| *id).ok_or_else(|| {
            let hint = vijeo_core::format_suggestions(name, all.values().map(String::as_str));
            format!("no {} group «{name}» (available: {}){hint}", group_label(kind), all.values().cloned().collect::<Vec<_>>().join(", "))
        })
    }

    /// Creates folder `path` (`A.B`) and any missing parent folders. Returns `false` if it already existed.
    pub fn add_folder(&mut self, path: &str) -> Result<bool, String> {
        let path = path.trim();
        if self.find_folder(path).is_some() {
            return Ok(false);
        }
        vijeo_core::validate::vijeo_var_name(path).map_err(|e| e.to_string())?;
        let (parent_path, short) = match path.rsplit_once('.') {
            Some((p, s)) => (Some(p), s),
            None => (None, path),
        };
        let parent = match parent_path {
            Some(p) => {
                self.add_folder(p)?;
                self.find_folder(p).map(|f| f.id).unwrap_or(0)
            }
            None => 0,
        };
        let node = self.container_of(parent)?;
        if self.taken(node, short) {
            return Err(format!("a variable «{path}» already exists"));
        }
        let last = u32_at(&self.b, self.folder_header).unwrap_or_default();
        let id = self.folders.iter().map(|f| f.id).max().unwrap_or(0).max(last).checked_add(1).ok_or("folder ID space exhausted")?;
        let container = self.new_name_id()?;
        let name_id = self.new_name_id()?;
        let mut rec = id.to_le_bytes().to_vec();
        rec.extend(class_header(CLS_FOLDER));
        for v in [id, parent, container, name_id, 0, 1] {
            rec.extend(v.to_le_bytes());
        }
        rec.extend(MARK);
        let (at, header) = (self.folders_end, self.folder_header);
        splice(&mut self.b, at, at, &rec);
        put_u32(&mut self.b, header, id);
        let n = u32_at(&self.b, header + 4).unwrap_or_default() + 1;
        put_u32(&mut self.b, header + 4, n);
        self.shift_b(at, rec.len() as isize);
        let f_idx = self.folders.len();
        let full_path = match parent_path {
            Some(p) => format!("{p}.{short}"),
            None => short.to_owned(),
        };
        self.folder_by_path.insert(full_path.to_ascii_lowercase(), f_idx);
        self.folders.push(Folder { id, at, parent, container, name_id, name: short.to_owned(), path: full_path });
        self.ns_add_entry(node, name_id, short)?;
        self.ns_add_container(container)?;
        self.reindex()?;
        Ok(true)
    }

    /// Deletes an empty folder.
    pub fn delete_folder(&mut self, path: &str) -> Result<(), String> {
        let f = self.find_folder(path.trim()).cloned().ok_or_else(|| format!("no folder «{path}»{}", self.folder_hint(path)))?;
        let inside: Vec<String> = self
            .vars
            .iter()
            .filter(|v| get(&v.props, prop::PARENT).and_then(Prop::int) == Some(f.id))
            .map(|v| v.name.clone())
            .chain(self.folders.iter().filter(|s| s.parent == f.id).map(|s| s.path.clone()))
            .collect();
        if !inside.is_empty() {
            return Err(format!("folder «{}» is not empty: {}", f.path, inside.join(", ")));
        }
        splice(&mut self.b, f.at, f.at + 40, &[]);
        let header = self.folder_header;
        let n = u32_at(&self.b, header + 4).unwrap_or_default() - 1;
        put_u32(&mut self.b, header + 4, n);
        self.folders.retain(|x| x.id != f.id);
        self.shift_b(f.at + 1, -40);
        self.rebuild_lookup_maps();
        self.ns_remove_entry(f.name_id)?;
        self.ns_remove_container(f.container)?;
        self.reindex()
    }

    /// Base properties for a new variable: non-configurable properties (format, default limits…) copied from another
    /// variable of the same type, preferring the same source; if the project has none of that type, uses Vijeo's
    /// required defaults.
    pub(super) fn template(&self, code: u32, external: bool) -> Vec<Prop> {
        let ty = |v: &Var| get(&v.props, prop::TYPE).and_then(Prop::int).unwrap_or(0);
        let same: Vec<&Var> = self.vars.iter().filter(|v| !v.system && ty(v) == code && get(&v.props, prop::INDIRECT).is_none()).collect();
        let pick = same.iter().find(|v| get(&v.props, prop::SCAN_GROUP).is_some() == external).or(same.first());
        match pick {
            Some(v) => v.props.iter().filter(|p| !SETTING_PROPS.contains(&p.id) && p.id != prop::INDIRECT && p.id != prop::INDIRECT_ADDRESS).cloned().collect(),
            // UDINT and Integer require `0x30 = 1` (without it, UDINT fails with "[Variable] [X] [ScanGroup] invalid selection").
            None if matches!(code, 7 | 11) => vec![Prop::u32_value(0x30, 0xf, 1)],
            None => Vec::new(),
        }
    }

    /// Creates a simple variable (`Folder.Name`; missing parent folders are created automatically).
    pub fn add_variable(&mut self, name: &str, data_type: &str, s: &Settings) -> Result<(), String> {
        let name = name.trim();
        let (ty_name, code) = CREATABLE_TYPES
            .iter()
            .find(|(t, _)| t.eq_ignore_ascii_case(data_type.trim()))
            .copied()
            .ok_or_else(|| format!("unsupported type «{data_type}» (available: {})", CREATABLE_TYPES.map(|t| t.0).join(", ")))?;
        let external = s.source.as_deref().is_some_and(|x| x.eq_ignore_ascii_case("External"));
        if ty_name == "UDINT" && !external {
            return Err("UDINT is only supported as an External variable (in Vijeo 6.3 an Internal UDINT fails with Error 1110)".into());
        }
        vijeo_core::validate::vijeo_var_name(name).map_err(|e| e.to_string())?;
        if self.find_var(name).is_some() || self.find_folder(name).is_some() {
            return Err(format!("«{name}» already exists"));
        }
        let (folder_path, short) = match name.rsplit_once('.') {
            Some((p, s)) => (Some(p), s),
            None => (None, name),
        };
        let folder = match folder_path {
            Some(p) => {
                self.add_folder(p)?;
                self.find_folder(p).map(|f| f.id).unwrap_or(0)
            }
            None => 0,
        };
        let node = self.container_of(folder)?;
        if self.taken(node, short) {
            return Err(format!("«{name}» already exists"));
        }
        let mut props = self.template(code, external);
        let name_id = self.new_name_id()?;
        props.push(Prop::u32_value(prop::NAME, 0x10, name_id));
        if code != 0 {
            props.push(Prop::u32_value(prop::TYPE, 1, code));
        }
        if folder != 0 {
            props.push(Prop::u32_value(prop::PARENT, 0x15, folder));
        }
        let mut s = s.clone();
        s.source.get_or_insert_with(|| "Internal".into());
        if ty_name == "STRING" && s.string_bytes.is_none() {
            s.string_bytes = Some(20);
        }
        self.apply(&mut props, ty_name, &s)?;
        // An internal numeric variable without an initial value fails to compile (Vijeo:
        // "[Variable] [X] [ScanGroup] invalid selection", verified with UDINT): Vijeo always sets one, even 0.
        let internal = get(&props, prop::SCAN_GROUP).is_none();
        if internal && !matches!(ty_name, "BOOL" | "STRING") && get(&props, prop::INITIAL).is_none() {
            props.push(initial(ty_name, "0")?);
        }
        let id = u32_at(&self.b, self.next_id_at).filter(|&n| n < u32::MAX).ok_or("invalid or exhausted variable ID counter")?;
        let enc_props = encode_props(&props);
        let mut rec = id.to_le_bytes().to_vec();
        rec.extend(class_header(CLS_VAR));
        let props_len = enc_props.len();
        rec.extend(enc_props);
        rec.extend([0u8; 8]); // no dynamics, no children
        rec.extend(MARK);
        let at = self.list_end;
        let rec_len = rec.len();
        splice(&mut self.b, at, at, &rec);
        let next_at = self.next_id_at + rec_len;
        put_u32(&mut self.b, next_at, id + 1);
        let count_at = self.count_at;
        let n = u32_at(&self.b, count_at).unwrap_or_default() + 1;
        put_u32(&mut self.b, count_at, n);
        self.shift_b(at, rec_len as isize);
        let full_name = match folder_path {
            Some(p) => {
                let fp = self.find_folder(p).map(|f| f.path.as_str()).unwrap_or(p);
                format!("{fp}.{short}")
            }
            None => short.to_owned(),
        };
        let v_idx = self.vars.len();
        self.var_by_name.insert(full_name.to_ascii_lowercase(), v_idx);
        self.vars.push(Var {
            id,
            at,
            end: at + rec_len,
            props,
            props_end: at + 12 + props_len,
            name: full_name,
            system: false,
        });
        self.ns_add_entry(node, name_id, short)?;
        self.reindex()
    }

    /// Updates the settings of a variable or structure element (`Instance.Member`: address, description,
    /// initial value).
    pub fn set_variable(&mut self, name: &str, s: &Settings) -> Result<(), String> {
        let name = name.trim();
        if let Some(v) = self.find_var(name).cloned() {
            if get(&v.props, prop::INDIRECT).is_some() {
                return Err(format!("«{}» is an indirect reference: cannot be edited without Vijeo", v.name));
            }
            let ty = self.data_type_name(get(&v.props, prop::TYPE).and_then(Prop::int));
            let mut props = v.props.clone();
            self.apply(&mut props, &ty, s)?;
            self.replace_var_props(v.id, props)?;
            return self.reindex();
        }
        let (inst, member) = name.rsplit_once('.').ok_or_else(|| format!("no variable «{name}»{}", self.var_hint(name)))?;
        let v = self.find_var(inst).cloned().ok_or_else(|| format!("no variable «{name}»{}", self.var_hint(name)))?;
        let ty = get(&v.props, prop::TYPE).and_then(Prop::int).and_then(|c| self.data_type(c)).cloned().ok_or_else(|| format!("no variable «{name}»{}", self.var_hint(name)))?;
        let m = ty.members.iter().find(|m| m.1.eq_ignore_ascii_case(member)).cloned().ok_or_else(|| format!("«{inst}» ({}) has no member «{member}»", ty.name))?;
        if s.source.is_some() || s.scan_group.is_some() || s.logging_group.is_some() || s.string_bytes.is_some() {
            return Err("on a structure element only address, description, and initial_value can be changed (source and scan group belong to the instance)".into());
        }
        let e = self.elements(&v).into_iter().find(|e| e.index == m.0).ok_or_else(|| format!("«{name}» is not present in the instance"))?;
        let mut props = e.props.clone();
        let ety = self.data_type_name(Some(m.2));
        if let Some(a) = &s.address {
            set_text(&mut props, prop::ADDRESS, a);
        }
        let only = Settings { description: s.description.clone(), initial_value: s.initial_value.clone(), ..Default::default() };
        self.apply(&mut props, &ety, &only)?;
        let enc = encode_props(&props);
        let delta = enc.len() as isize - (e.props_end - (e.at + 12)) as isize;
        splice(&mut self.b, e.at + 12, e.props_end, &enc);
        self.shift_b(e.props_end, delta);
        self.reindex()
    }

    /// Changes the scalar `data_type` of an existing top-level variable in place (`BOOL`, `INT`, `UINT`,
    /// `DINT`, `UDINT`, `Integer`, `REAL`, `STRING`), updating all dependent binary properties (`TYPE`,
    /// integer format `0x2F`/`0x30`, `BYTES`, `INITIAL`, `INPUT_RANGE`, `DATA_SCALING`, and alarms) while
    /// preserving the variable's OID (`var.id`), name, folder, description, sharing, retentive, scan/logging
    /// group, device address (where valid), and all panel/script `{T,2:1.<id>,Name}` references.
    ///
    /// Pass `lang` to clean up an unshared alarm message from `LangTable` if the conversion clears an
    /// incompatible alarm (e.g., `BOOL -> INT` or `INT -> STRING`).
    pub fn retype_variable(
        &mut self,
        name: &str,
        new_type: &str,
        string_bytes: Option<u32>,
        lang: Option<&mut crate::langdb::LangTable>,
    ) -> Result<RetypeReport, String> {
        let name = name.trim();
        let v = self
            .find_var(name)
            .cloned()
            .ok_or_else(|| format!("no variable '{name}'{}", self.var_hint(name)))?;
        if v.system {
            return Err(format!("'{}' is a system variable and cannot be retyped", v.name));
        }
        if get(&v.props, prop::INDIRECT).is_some() {
            return Err(format!("'{}' is an indirect variable and cannot be retyped in place", v.name));
        }
        if !self.elements(&v).is_empty() {
            return Err(format!("'{}' is a structure instance and cannot be retyped to a scalar", v.name));
        }
        let old_ty = self.data_type_name(get(&v.props, prop::TYPE).and_then(Prop::int));
        if !CREATABLE_TYPES.iter().any(|(t, _)| t.eq_ignore_ascii_case(&old_ty)) {
            return Err(format!("'{}' has non-scalar type '{old_ty}' and cannot be retyped in place", v.name));
        }
        let (new_ty, new_code) = CREATABLE_TYPES
            .iter()
            .find(|(t, _)| t.eq_ignore_ascii_case(new_type.trim()))
            .copied()
            .ok_or_else(|| {
                format!(
                    "unsupported type '{new_type}' (available: {})",
                    CREATABLE_TYPES.map(|t| t.0).join(", ")
                )
            })?;

        let external = get(&v.props, prop::SCAN_GROUP).is_some();
        if old_ty.eq_ignore_ascii_case(new_ty) {
            // Same type: only update string_bytes if explicitly provided on STRING.
            let mut props = v.props.clone();
            if let Some(nb) = string_bytes {
                if new_ty != "STRING" {
                    return Err("string_bytes applies only to STRING variables".into());
                }
                if !(1..=1024).contains(&nb) {
                    return Err("string_bytes: must be between 1 and 1024".into());
                }
                set(&mut props, Prop::u32_value(prop::BYTES, 3, nb));
                self.replace_var_props(v.id, props)?;
                self.reindex()?;
            }
            return Ok(RetypeReport {
                var_id: v.id,
                name: v.name,
                old_type: old_ty,
                new_type: new_ty.to_owned(),
                address: get(&v.props, prop::ADDRESS).and_then(Prop::text),
                cleared: Vec::new(),
                warnings: Vec::new(),
            });
        }

        let mut props = v.props.clone();
        let outcome =
            retype_scalar_props(&mut props, &old_ty, new_ty, new_code, string_bytes, external, true)?;
        if let (Some(msg_id), Some(lt)) = (outcome.removed_alarm_msg_id, lang) {
            if lt.has(msg_id) && !self.text_shared(msg_id, v.id) {
                lt.remove(msg_id)?;
                self.messages = lt.texts();
            }
        }
        let address = get(&props, prop::ADDRESS).and_then(Prop::text);
        self.replace_var_props(v.id, props)?;
        self.reindex()?;
        Ok(RetypeReport {
            var_id: v.id,
            name: v.name,
            old_type: old_ty,
            new_type: new_ty.to_owned(),
            address,
            cleared: outcome.cleared,
            warnings: outcome.warnings,
        })
    }

    /// Renames a top-level variable within its folder (`Folder.Old` → `Folder.<new_leaf>`): updates only its
    /// `NameServer` entry; the id stays unchanged. Returns the new full name.
    pub fn rename_variable(&mut self, name: &str, new_leaf: &str) -> Result<String, String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no variable «{name}» (structure elements cannot be renamed){}", self.var_hint(name)))?;
        let new_leaf = new_leaf.trim();
        if new_leaf.contains('.') {
            return Err("new_name must be the leaf name only, without folders: the variable stays in its current folder".into());
        }
        vijeo_core::validate::vijeo_var_name(new_leaf).map_err(|e| e.to_string())?;
        let prefix = v.name.rsplit_once('.').map(|(p, _)| format!("{p}.")).unwrap_or_default();
        let full = format!("{prefix}{new_leaf}");
        if full == v.name {
            return Err(format!("«{}» is already named that", v.name));
        }
        let taken = self.vars.iter().any(|o| o.id != v.id && o.name.eq_ignore_ascii_case(&full)) || self.find_folder(&full).is_some();
        if taken {
            return Err(format!("a variable or folder «{full}» already exists"));
        }
        let name_id = get(&v.props, prop::NAME).and_then(Prop::int).ok_or("variable has no name")?;
        self.ns_set_entry(name_id, new_leaf)?;
        if let Some(idx) = self.vars.iter().position(|x| x.id == v.id) {
            self.var_by_name.remove(&self.vars[idx].name.to_ascii_lowercase());
            self.vars[idx].name = full.clone();
            self.var_by_name.insert(full.to_ascii_lowercase(), idx);
        }
        self.reindex()?;
        Ok(full)
    }

    /// Renames a folder within its parent folder (`A.Old` → `A.<new_leaf>`): updates only its `NameServer` entry;
    /// the id stays unchanged and its contents become `A.<new_leaf>.…`. Returns the new path.
    pub fn rename_folder(&mut self, path: &str, new_leaf: &str) -> Result<String, String> {
        let f = self.find_folder(path.trim().trim_matches('.')).cloned().ok_or_else(|| format!("no folder «{}»{}", path.trim(), self.folder_hint(path)))?;
        let new_leaf = new_leaf.trim();
        if new_leaf.contains('.') {
            return Err("new_name must be the leaf name only, without folders: the folder stays in its current location".into());
        }
        vijeo_core::validate::vijeo_var_name(new_leaf).map_err(|e| e.to_string())?;
        let prefix = f.path.rsplit_once('.').map(|(p, _)| format!("{p}.")).unwrap_or_default();
        let full = format!("{prefix}{new_leaf}");
        if full == f.path {
            return Err(format!("«{}» is already named that", f.path));
        }
        let taken = self.folders.iter().any(|o| o.id != f.id && o.path.eq_ignore_ascii_case(&full)) || self.vars.iter().any(|v| v.name.eq_ignore_ascii_case(&full));
        if taken {
            return Err(format!("a variable or folder «{full}» already exists"));
        }
        self.ns_set_entry(f.name_id, new_leaf)?;
        if let Some(fo) = self.folders.iter_mut().find(|x| x.id == f.id) {
            fo.name = new_leaf.to_owned();
        }
        self.refresh_paths();
        self.reindex()?;
        Ok(full)
    }

    /// Checks whether another variable has an indirect reference (`Folder.%s.Var`) that could target `name`
    /// (a variable or, when `folder` is true, anything inside that folder): returns `(referencing_var, template)`.
    /// Renaming would break the template because it is stored as plain text rather than an OID link.
    pub fn indirect_hit(&self, name: &str, folder: bool) -> Option<(String, String)> {
        let lower = name.to_lowercase();
        let fits = |n: &str, parts: &[String]| match parts {
            [one] => n == one,
            [first, .., last] => n.starts_with(first.as_str()) && n.ends_with(last.as_str()) && n.len() >= first.len() + last.len(),
            [] => false,
        };
        let inside: Vec<String> = if folder {
            let pre = format!("{lower}.");
            self.vars.iter().map(|v| v.name.to_lowercase()).filter(|n| n.starts_with(&pre)).collect()
        } else {
            vec![lower.clone()]
        };
        self.vars.iter().find_map(|v| {
            let t = get(&v.props, prop::INDIRECT_ADDRESS).and_then(Prop::text)?;
            let parts: Vec<String> = t.to_lowercase().split("%s").map(str::to_owned).collect();
            // The fixed prefix names the folder, or some variable inside (or the variable itself) matches.
            let hit = (folder && parts[0].starts_with(&format!("{lower}."))) || inside.iter().any(|n| fits(n, &parts));
            hit.then(|| (v.name.clone(), t))
        })
    }

    /// Moves a top-level variable into folder `to` (`""` = root; missing folders are created), keeping its leaf
    /// name and id: updates its parent folder (prop `0x51`) and moves its `NameServer` entry to the destination
    /// folder's node. Returns the new full name.
    pub fn move_variable(&mut self, name: &str, to: &str) -> Result<String, String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no variable «{}» (structure elements cannot be moved){}", name.trim(), self.var_hint(name)))?;
        let to = to.trim().trim_matches('.');
        let leaf = v.name.rsplit('.').next().unwrap_or(&v.name).to_owned();
        let full = if to.is_empty() { leaf.clone() } else { format!("{to}.{leaf}") };
        let from = get(&v.props, prop::PARENT).and_then(Prop::int).unwrap_or(0);
        if !to.is_empty() && self.find_var(to).is_some() {
            return Err(format!("«{to}» is a variable, not a folder"));
        }
        if !to.is_empty() {
            self.add_folder(to)?;
        }
        let dest = if to.is_empty() { 0 } else { self.find_folder(to).map(|f| f.id).ok_or_else(|| format!("failed to create folder «{to}»"))? };
        if dest == from {
            return Err(format!("«{}» is already in that folder", v.name));
        }
        if self.taken(self.container_of(dest)?, &leaf) {
            return Err(format!("a variable or folder «{full}» already exists"));
        }
        let name_id = get(&v.props, prop::NAME).and_then(Prop::int).ok_or("variable has no name")?;
        // Creating the new folder may have shifted the variable's offset in the database.
        let v = self.vars.iter().find(|x| x.id == v.id).cloned().ok_or("variable disappeared while creating folder")?;
        let mut props: Vec<Prop> = v.props.iter().filter(|p| p.id != prop::PARENT).cloned().collect();
        if dest != 0 {
            props.push(Prop::u32_value(prop::PARENT, 0x15, dest));
        }
        self.replace_var_props(v.id, props)?;
        self.ns_remove_entry(name_id)?;
        let node = self.container_of(dest)?;
        self.ns_add_entry(node, name_id, &leaf)?;
        if let Some(idx) = self.vars.iter().position(|x| x.id == v.id) {
            self.var_by_name.remove(&self.vars[idx].name.to_ascii_lowercase());
            self.vars[idx].name = full.clone();
            self.var_by_name.insert(full.to_ascii_lowercase(), idx);
        }
        self.reindex()?;
        Ok(full)
    }

    /// Moves a folder and all its contents into folder `to` (`""` = root; missing folders are created), keeping its
    /// name and id: updates its parent (at record offset +16) and moves its `NameServer` entry to the destination
    /// folder's node (its own container node stays unchanged). Returns the new path.
    pub fn move_folder(&mut self, path: &str, to: &str) -> Result<String, String> {
        let f = self.find_folder(path.trim().trim_matches('.')).cloned().ok_or_else(|| format!("no folder «{}»{}", path.trim(), self.folder_hint(path)))?;
        let to = to.trim().trim_matches('.');
        if to.eq_ignore_ascii_case(&f.path) || to.to_lowercase().starts_with(&format!("{}.", f.path.to_lowercase())) {
            return Err(format!("cannot move «{}» inside itself", f.path));
        }
        if !to.is_empty() && self.find_var(to).is_some() {
            return Err(format!("«{to}» is a variable, not a folder"));
        }
        if !to.is_empty() {
            self.add_folder(to)?;
        }
        let dest = if to.is_empty() { 0 } else { self.find_folder(to).map(|d| d.id).ok_or_else(|| format!("failed to create folder «{to}»"))? };
        if dest == f.parent {
            return Err(format!("«{}» is already in that folder", f.path));
        }
        let full = if to.is_empty() { f.name.clone() } else { format!("{to}.{}", f.name) };
        if self.taken(self.container_of(dest)?, &f.name) {
            return Err(format!("a variable or folder «{full}» already exists"));
        }
        // Creating the destination folder may have shifted this folder's record offset.
        let at = self.folders.iter().find(|x| x.id == f.id).map(|x| x.at).ok_or("folder disappeared while creating destination folder")?;
        put_u32(&mut self.b, at + 16, dest);
        self.ns_remove_entry(f.name_id)?;
        let node = self.container_of(dest)?;
        self.ns_add_entry(node, f.name_id, &f.name)?;
        if let Some(fo) = self.folders.iter_mut().find(|x| x.id == f.id) {
            fo.parent = dest;
        }
        self.refresh_paths();
        self.reindex()?;
        Ok(full)
    }

    /// Returns folder `folder` (`0` = root, none) and its enclosing ancestors from root downward as `(id, name)`:
    /// these form the link prefix for items inside it (`{F,2:1.1,MyController}.{F,2:1.4,System}.`).
    pub fn ancestors(&self, folder: u32) -> Vec<(u32, String)> {
        let mut out = Vec::new();
        let mut at = folder;
        while let Some(f) = self.folders.iter().find(|f| f.id == at) {
            out.push((f.id, f.name.clone()));
            at = f.parent;
            if out.len() > 64 {
                break;
            }
        }
        out.reverse();
        out
    }

    /// Alarm message text IDs on a variable and its elements (texts to clean up when deleting the variable).
    pub fn alarm_text_ids(&self, v: &Var) -> Vec<u32> {
        let ids = |props: &[Prop]| props.iter().filter(|p| p.id == prop::ALARM_MESSAGE).filter_map(Prop::int).collect::<Vec<_>>();
        let mut out = ids(&v.props);
        for e in self.elements(v) {
            out.extend(ids(&e.props));
        }
        out.retain(|&id| id != u32::MAX);
        out
    }

    /// Returns true if another variable (or element) in the target, other than `except`, uses text `id` as its alarm message.
    pub fn text_shared(&self, id: u32, except: u32) -> bool {
        self.vars.iter().filter(|v| v.id != except).any(|v| self.alarm_text_ids(v).contains(&id))
    }

    /// Creates or updates a BOOL variable's alarm (use [`set_numeric_alarm`] for numeric limit/deviation alarms).
    /// The message is stored in the target's text table (`lang`). Matches Vijeo 6.3 Import Variables: `0x0A` enabled,
    /// `0x0B` message id, `0x0C` = 2 When Low, `0x10` severity (defaults to 1), `0x26` = 1, `0x4D` group (defaults to
    /// None). Returns a summary of changes made.
    pub fn set_alarm(&mut self, name: &str, a: &AlarmSettings, lang: &mut crate::langdb::LangTable) -> Result<String, String> {
        self.apply_bool_alarm(name, a, lang, false)
    }

    pub(super) fn apply_bool_alarm(
        &mut self,
        name: &str,
        a: &AlarmSettings,
        lang: &mut crate::langdb::LangTable,
        csv_import: bool,
    ) -> Result<String, String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no variable «{}» (structure element alarms cannot be edited without Vijeo){}", name.trim(), self.var_hint(name)))?;
        let ty = self.data_type_name(get(&v.props, prop::TYPE).and_then(Prop::int));
        if ty != "BOOL" {
            return Err(format!("«{}» is {ty}: set_alarm only supports BOOL variables (use set_numeric_alarm for numeric variables)", v.name));
        }
        if get(&v.props, prop::INDIRECT).is_some_and(|p| p.int() != Some(0)) {
            return Err(format!("«{}» is an indirect reference: cannot be edited without Vijeo", v.name));
        }
        let mut props = v.props.clone();
        let old = get(&props, prop::ALARM_MESSAGE).and_then(Prop::int).filter(|&id| id != u32::MAX && lang.has(id));
        let creating = old.is_none();
        let message = match &a.message {
            Some(m) => {
                let m = m.trim();
                if m.is_empty() || m.chars().count() > 160 || m.chars().any(char::is_control) {
                    return Err("alarm message cannot be empty, must be at most 160 characters, and must be single-line".into());
                }
                Some(m.to_owned())
            }
            None if creating => return Err(format!("«{}» has no alarm: alarm.message is required to create one", v.name)),
            None => None,
        };
        // Validate everything that can fail first.
        let trigger = match a.trigger.as_deref().map(|t| t.trim().to_ascii_lowercase()) {
            None => None,
            Some(t) if t == "when high" || t == "high" => Some(false),
            Some(t) if t == "when low" || t == "low" => Some(true),
            Some(t) => return Err(format!("alarm.trigger «{t}»: expected when high or when low")),
        };
        if let Some(s) = a.severity {
            if !(1..=999).contains(&s) {
                return Err("alarm.severity: must be between 1 (highest) and 999".into());
            }
        }
        let group = match a.group.as_deref().map(str::trim) {
            None => None,
            Some(g) if g.is_empty() || g.eq_ignore_ascii_case("None") => Some(None),
            Some(g) => Some(Some(self.group_id("alarm", g)?)),
        };
        let mut done = Vec::new();
        match (old, &message) {
            // Import Variables replaces the message even when its text is
            // unchanged. Ordinary edits keep the existing ID. Clone first so
            // other languages and per-entry fonts survive a CSV update.
            (Some(id), Some(m)) if csv_import => {
                let new = lang.clone_entry(id)?;
                if lang.text(new) != Some(m.as_str()) {
                    lang.set_for_language(0, new, m)?;
                }
                if !self.text_shared(id, v.id) {
                    lang.remove(id)?;
                }
                set(&mut props, Prop::u32_value(prop::ALARM_MESSAGE, 6, new));
                done.push(format!("message «{m}»"));
            }
            (Some(id), Some(m)) if lang.text(id) != Some(m.as_str()) => {
                if self.text_shared(id, v.id) {
                    let new = lang.add(m)?;
                    set(&mut props, Prop::u32_value(prop::ALARM_MESSAGE, 6, new));
                } else {
                    lang.set(id, m)?;
                }
                done.push(format!("message «{m}»"));
            }
            (None, Some(m)) => {
                let id = lang.add(m)?;
                set(&mut props, Prop::u32_value(prop::ALARM_MESSAGE, 6, id));
                set(&mut props, Prop::byte_value(prop::ALARM_FLAG, 1));
                done.push(format!("message «{m}»"));
            }
            _ => {}
        }
        if a.enabled.unwrap_or(creating) {
            if get(&props, prop::ALARM).and_then(Prop::int) != Some(1) {
                done.push("enabled".into());
            }
            set(&mut props, Prop::byte_value(prop::ALARM, 1));
        } else if a.enabled == Some(false) {
            if get(&props, prop::ALARM).is_some() {
                done.push("disabled (preserves message, trigger condition, group, and severity)".into());
            }
            props.retain(|p| p.id != prop::ALARM);
        }
        match trigger {
            Some(true) => {
                set(&mut props, Prop::u32_value(prop::ALARM_TRIGGER, 12, 2));
                done.push("trigger When Low".into());
            }
            Some(false) => {
                props.retain(|p| p.id != prop::ALARM_TRIGGER);
                done.push("trigger When High".into());
            }
            None => {}
        }
        match a.severity {
            Some(1) => props.retain(|p| p.id != prop::ALARM_SEVERITY),
            Some(s) => set(&mut props, Prop::u32_value(prop::ALARM_SEVERITY, 3, s)),
            None => {}
        }
        if let Some(s) = a.severity {
            done.push(format!("severity {s}"));
        }
        match group {
            Some(Some(id)) => {
                set(&mut props, Prop::u32_value(prop::ALARM_GROUP, 0x14, id));
                done.push(format!("group {}", self.groups["alarm"][&id]));
            }
            Some(None) => {
                props.retain(|p| p.id != prop::ALARM_GROUP);
                done.push("no group (None)".into());
            }
            None => {}
        }
        // A CSV transaction refreshes the lookup once, after committing.
        if !csv_import {
            self.messages = lang.texts();
        }
        self.replace_var_props(v.id, props)?;
        self.reindex()?;
        Ok(if done.is_empty() { "no changes".into() } else { done.join(", ") })
    }

    /// Creates or updates a numeric variable's alarm (`INT`, `UINT`, `DINT`, `UDINT`, `Integer`, `REAL`).
    /// Verified against `analogicalarm.SwxCF` and Vijeo 6.3 template `4004`:
    /// `0x0A` enabled, `0x0B` message (`LangTable`), `0x10` severity, `0x17` type (`0`=Limit, `1`=Deviation%, `2`=DeviationFixed),
    /// `0x18` deadband, `0x19`/`0x1A` LoLo, `0x1B`/`0x1C` Lo, `0x1D`/`0x1E` Hi, `0x1F`/`0x20` HiHi,
    /// `0x21` Target, `0x22`/`0x23` Minor, `0x24`/`0x25` Major, `0x4D` group.
    /// Numeric values are encoded as `f64` (`ty = 5`) on `REAL` and as 32-bit integers (`ty = 3`) on integer types.
    pub fn set_numeric_alarm(&mut self, name: &str, a: &NumericAlarmSettings, lang: &mut crate::langdb::LangTable) -> Result<String, String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no variable «{}»{}", name.trim(), self.var_hint(name)))?;
        let ty = self.data_type_name(get(&v.props, prop::TYPE).and_then(Prop::int));
        if !is_numeric_type(&ty) {
            return Err(format!("«{}» is {ty}: set_numeric_alarm only applies to numeric variables (INT, UINT, DINT, UDINT, Integer, REAL)", v.name));
        }
        if get(&v.props, prop::INDIRECT).is_some_and(|p| p.int() != Some(0)) {
            return Err(format!("«{}» is an indirect reference: cannot be edited without Vijeo", v.name));
        }
        let check_num = |field: &str, val: f64| -> Result<(), String> {
            if !val.is_finite() {
                return Err(format!("alarm.{field}: must be a finite number"));
            }
            if ty != "REAL" {
                if val.fract() != 0.0 {
                    return Err(format!("alarm.{field} ({val}): must be an integer for {ty}"));
                }
                let (lo, hi) = match ty.as_str() {
                    "INT" => (i16::MIN as f64, i16::MAX as f64),
                    "UINT" => (0.0, u16::MAX as f64),
                    "UDINT" => (0.0, u32::MAX as f64),
                    _ => (i32::MIN as f64, i32::MAX as f64),
                };
                if !(lo..=hi).contains(&val) {
                    return Err(format!("alarm.{field} ({val}) out of range for {ty} ({lo}..{hi})"));
                }
            }
            Ok(())
        };
        // Validate everything before mutating props or lang.
        let message = match &a.message {
            Some(m) => {
                let m = m.trim();
                if m.chars().count() > 160 || m.chars().any(char::is_control) {
                    return Err("alarm message must be at most 160 characters and single-line".into());
                }
                Some(m.to_owned())
            }
            None => None,
        };
        let alarm_type = match a.alarm_type.as_deref() {
            None => None,
            Some(t) => Some(NumericAlarmType::parse_str(t).ok_or_else(|| format!("alarm.alarm_type «{t}»: expected Limit Alarms, Deviation (Percent), or Deviation (Fixed)"))?),
        };
        if let Some(s) = a.severity {
            if !(1..=999).contains(&s) {
                return Err("alarm.severity: must be between 1 (highest) and 999".into());
            }
        }
        let group = match a.group.as_deref().map(str::trim) {
            None => None,
            Some(g) if g.is_empty() || g.eq_ignore_ascii_case("None") => Some(None),
            Some(g) => Some(Some(self.group_id("alarm", g)?)),
        };
        if let Some(d) = a.deadband {
            check_num("deadband", d)?;
            if d < 0.0 {
                return Err("alarm.deadband must be >= 0".into());
            }
        }
        if let Some(t) = a.target {
            check_num("target", t)?;
        }
        for (field, opt, non_neg) in [
            ("lolo", a.lolo, false),
            ("lo", a.lo, false),
            ("hi", a.hi, false),
            ("hihi", a.hihi, false),
            ("minor", a.minor, true),
            ("major", a.major, true),
        ] {
            if let Some(Some(val)) = opt {
                check_num(field, val)?;
                if non_neg && val < 0.0 {
                    return Err(format!("alarm.{field} must be >= 0"));
                }
            }
        }
        let existing_num = self.alarm_info(&v).and_then(|i| i.numeric);
        let eff = |opt: Option<Option<f64>>, cur: Option<f64>| match opt {
            Some(v) => v,
            None => cur,
        };
        let eff_lolo = eff(a.lolo, existing_num.as_ref().and_then(|n| n.lolo));
        let eff_lo = eff(a.lo, existing_num.as_ref().and_then(|n| n.lo));
        let eff_hi = eff(a.hi, existing_num.as_ref().and_then(|n| n.hi));
        let eff_hihi = eff(a.hihi, existing_num.as_ref().and_then(|n| n.hihi));
        let ordered: Vec<(&str, f64)> = [("lolo", eff_lolo), ("lo", eff_lo), ("hi", eff_hi), ("hihi", eff_hihi)]
            .into_iter()
            .filter_map(|(k, v)| v.map(|x| (k, x)))
            .collect();
        for w in ordered.windows(2) {
            if w[0].1 >= w[1].1 {
                return Err(format!(
                    "alarm limits out of order (requires lolo < lo < hi < hihi): {} ({}) >= {} ({})",
                    w[0].0, w[0].1, w[1].0, w[1].1
                ));
            }
        }
        let eff_minor = eff(a.minor, existing_num.as_ref().and_then(|n| n.minor));
        let eff_major = eff(a.major, existing_num.as_ref().and_then(|n| n.major));
        if let (Some(mn), Some(mj)) = (eff_minor, eff_major) {
            if mn > mj {
                return Err(format!("alarm deviations out of order: minor ({mn}) > major ({mj})"));
            }
        }

        let mut props = v.props.clone();
        let creating = !has_alarm_props(&props);
        let old_msg = get(&props, prop::ALARM_MESSAGE).and_then(Prop::int).filter(|&id| id != u32::MAX && lang.has(id));
        let is_real = ty == "REAL";
        let enc_num = |id: u32, val: f64| -> Prop {
            if is_real {
                Prop::double_value(id, val)
            } else {
                Prop::u32_value(id, 3, (val as i64) as u32)
            }
        };
        let mut done = Vec::new();
        match (old_msg, &message) {
            (Some(id), Some(m)) if m.is_empty() => {
                props.retain(|p| p.id != prop::ALARM_MESSAGE);
                if !self.text_shared(id, v.id) {
                    lang.remove(id)?;
                }
                done.push("message cleared".into());
            }
            (Some(id), Some(m)) if lang.text(id) != Some(m.as_str()) => {
                if self.text_shared(id, v.id) {
                    let new = lang.add(m)?;
                    set(&mut props, Prop::u32_value(prop::ALARM_MESSAGE, 6, new));
                } else {
                    lang.set(id, m)?;
                }
                done.push(format!("message «{m}»"));
            }
            (None, Some(m)) if !m.is_empty() => {
                let id = lang.add(m)?;
                set(&mut props, Prop::u32_value(prop::ALARM_MESSAGE, 6, id));
                done.push(format!("message «{m}»"));
            }
            _ => {}
        }
        if a.enabled.unwrap_or(creating) {
            if get(&props, prop::ALARM).and_then(Prop::int) != Some(1) {
                done.push("enabled".into());
            }
            set(&mut props, Prop::byte_value(prop::ALARM, 1));
        } else if a.enabled == Some(false) {
            if get(&props, prop::ALARM).is_some() {
                done.push("disabled".into());
            }
            props.retain(|p| p.id != prop::ALARM);
        }
        if let Some(at) = alarm_type {
            if at == NumericAlarmType::Limit {
                props.retain(|p| p.id != prop::ALARM_TYPE);
            } else {
                set(&mut props, Prop::u32_value(prop::ALARM_TYPE, 0x0A, at.code()));
            }
            done.push(format!("type {}", at.as_vijeo_str()));
        }
        if let Some(d) = a.deadband {
            if is_real || d != 0.0 {
                set(&mut props, enc_num(prop::ALARM_DEADBAND, d));
            } else {
                props.retain(|p| p.id != prop::ALARM_DEADBAND);
            }
            done.push(format!("deadband {d}"));
        }
        if let Some(t) = a.target {
            if is_real || t != 0.0 {
                set(&mut props, enc_num(prop::ALARM_TARGET, t));
            } else {
                props.retain(|p| p.id != prop::ALARM_TARGET);
            }
            done.push(format!("target {t}"));
        }
        for (label, opt, flag_id, val_id) in [
            ("LoLo", a.lolo, prop::ALARM_LOLO_ENABLED, prop::ALARM_LOLO),
            ("Lo", a.lo, prop::ALARM_LO_ENABLED, prop::ALARM_LO),
            ("Hi", a.hi, prop::ALARM_HI_ENABLED, prop::ALARM_HI),
            ("HiHi", a.hihi, prop::ALARM_HIHI_ENABLED, prop::ALARM_HIHI),
            ("Minor", a.minor, prop::ALARM_MINOR_ENABLED, prop::ALARM_MINOR),
            ("Major", a.major, prop::ALARM_MAJOR_ENABLED, prop::ALARM_MAJOR),
        ] {
            match opt {
                Some(Some(val)) => {
                    set(&mut props, Prop::byte_value(flag_id, 1));
                    set(&mut props, enc_num(val_id, val));
                    done.push(format!("{label}={val}"));
                }
                Some(None) => {
                    props.retain(|p| p.id != flag_id);
                    if is_real {
                        set(&mut props, Prop::double_value(val_id, 0.0));
                    } else {
                        props.retain(|p| p.id != val_id);
                    }
                    done.push(format!("{label} disabled"));
                }
                None => {}
            }
        }
        match a.severity {
            Some(1) => props.retain(|p| p.id != prop::ALARM_SEVERITY),
            Some(s) => set(&mut props, Prop::u32_value(prop::ALARM_SEVERITY, 3, s)),
            None => {}
        }
        if let Some(s) = a.severity {
            done.push(format!("severity {s}"));
        }
        match group {
            Some(Some(id)) => {
                set(&mut props, Prop::u32_value(prop::ALARM_GROUP, 0x14, id));
                done.push(format!("group {}", self.groups["alarm"][&id]));
            }
            Some(None) => {
                props.retain(|p| p.id != prop::ALARM_GROUP);
                done.push("no group (None)".into());
            }
            None => {}
        }
        self.messages = lang.texts();
        self.replace_var_props(v.id, props)?;
        self.reindex()?;
        Ok(if done.is_empty() { "no changes".into() } else { done.join(", ") })
    }

    /// Removes the alarm from a BOOL or numeric variable (and its message from the text table if unshared).
    pub fn delete_alarm(&mut self, name: &str, lang: &mut crate::langdb::LangTable) -> Result<(), String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no variable «{}»{}", name.trim(), self.var_hint(name)))?;
        if !has_alarm_props(&v.props) {
            return Err(format!("«{}» has no alarm", v.name));
        }
        let ty = self.data_type_name(get(&v.props, prop::TYPE).and_then(Prop::int));
        if ty != "BOOL" && !is_numeric_type(&ty) {
            return Err(format!("«{}» is {ty}: does not support alarms", v.name));
        }
        let text = get(&v.props, prop::ALARM_MESSAGE).and_then(Prop::int).filter(|&id| id != u32::MAX && lang.has(id) && !self.text_shared(id, v.id));
        let mut props = v.props.clone();
        props.retain(|p| !ALARM_PROPS.contains(&p.id));
        if let Some(id) = text {
            lang.remove(id)?;
        }
        self.messages = lang.texts();
        self.replace_var_props(v.id, props)?;
        self.reindex()
    }

    /// Deletes a top-level variable (along with its elements, if it is a structure instance).
    pub fn delete_variable(&mut self, name: &str) -> Result<(), String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no variable «{name}» (structure elements are deleted with their instance){}", self.var_hint(name)))?;
        let name_id = get(&v.props, prop::NAME).and_then(Prop::int).ok_or("variable has no name")?;
        let delta = -((v.end - v.at) as isize);
        splice(&mut self.b, v.at, v.end, &[]);
        let count_at = self.count_at;
        let n = u32_at(&self.b, count_at).unwrap_or_default() - 1;
        put_u32(&mut self.b, count_at, n);
        self.vars.retain(|x| x.id != v.id);
        self.shift_b(v.at + 1, delta);
        self.rebuild_lookup_maps();
        self.ns_remove_entry(name_id)?;
        self.reindex()
    }

    fn apply(&self, props: &mut Vec<Prop>, ty: &str, s: &Settings) -> Result<(), String> {
        if let Some(d) = &s.description {
            set_text(props, prop::DESCRIPTION, d);
        }
        let external = match s.source.as_deref().map(str::trim) {
            Some(x) if x.eq_ignore_ascii_case("External") => true,
            Some(x) if x.eq_ignore_ascii_case("Internal") => false,
            Some(x) => return Err(format!("source «{x}»: expected Internal or External")),
            None => get(props, prop::SCAN_GROUP).is_some(),
        };
        if external {
            if let Some(g) = &s.scan_group {
                let id = self.group_id("scan", g)?;
                set(props, Prop::u32_value(prop::SCAN_GROUP, 0x14, id));
            } else if get(props, prop::SCAN_GROUP).is_none() {
                let scan = self.groups.get("scan").cloned().unwrap_or_default();
                match scan.len() {
                    1 => set(props, Prop::u32_value(prop::SCAN_GROUP, 0x14, *scan.keys().next().unwrap())),
                    0 => return Err("the project has no scan groups: create one in Vijeo (communication equipment)".into()),
                    _ => return Err(format!("specify scan_group (available: {})", scan.values().cloned().collect::<Vec<_>>().join(", "))),
                }
            }
            set(props, Prop::u32_value(prop::EXTERNAL, 7, 1));
            if let Some(a) = &s.address {
                set_text(props, prop::ADDRESS, a);
            }
            if get(props, prop::ADDRESS).is_none() {
                return Err("an External variable requires an address (e.g. %MW10)".into());
            }
        } else {
            if s.scan_group.is_some() || s.address.is_some() {
                return Err("scan_group and address apply only to External variables (source: External)".into());
            }
            // Verified by compiling: an internal UDINT fails with "[Variable] [X] [ScanGroup] invalid selection"
            // (Error 1110); all other internal types compile.
            if ty == "UDINT" {
                return Err("in Vijeo a UDINT can only be External (Internal fails to compile with Error 1110); use DINT or UINT".into());
            }
            props.retain(|p| ![prop::SCAN_GROUP, prop::EXTERNAL, prop::ADDRESS].contains(&p.id));
        }
        if let Some(iv) = s.initial_value.as_deref().map(str::trim) {
            if iv.is_empty() {
                props.retain(|p| p.id != prop::INITIAL);
            } else if external {
                return Err("initial_value applies only to Internal variables".into());
            } else {
                set(props, initial(ty, iv)?);
            }
        }
        if let Some(g) = &s.logging_group {
            if g.trim().is_empty() {
                props.retain(|p| p.id != prop::LOGGING_GROUP);
            } else {
                let id = self.group_id("logging", g)?;
                set(props, Prop::u32_value(prop::LOGGING_GROUP, 0x14, id));
            }
        }
        if let Some(n) = s.string_bytes {
            if ty != "STRING" {
                return Err("string_bytes applies only to STRING variables".into());
            }
            if !(1..=1024).contains(&n) {
                return Err("string_bytes: must be between 1 and 1024".into());
            }
            set(props, Prop::u32_value(prop::BYTES, 3, n));
        }
        Ok(())
    }

    // ---------- extended scalar properties ----------

    fn apply_extra(&self, props: &mut Vec<Prop>, ty: &str, extra: &ExtraSettings) -> Result<(), String> {
        let external = get(props, prop::SCAN_GROUP).is_some();
        let numeric = matches!(ty, "INT" | "UINT" | "DINT" | "UDINT" | "Integer" | "REAL");
        if let Some(sh) = &extra.sharing {
            match sh.trim().to_ascii_lowercase().replace(['_', '-'], " ").as_str() {
                "" | "none" => props.retain(|p| p.id != prop::SHARING),
                "read only" | "readonly" => set(props, Prop::u32_value(prop::SHARING, 8, 2)),
                other => return Err(format!("sharing «{other}»: only None or Read Only are verified offline")),
            }
        }
        if let Some(ret) = extra.retentive {
            if ret {
                if external {
                    return Err("retentive applies only to Internal variables".into());
                }
                set(props, Prop::byte_value(prop::RETENTIVE, 1));
            } else {
                props.retain(|p| p.id != prop::RETENTIVE);
            }
        }
        if let Some(ir) = &extra.input_range {
            if !numeric {
                return Err(format!("input_range applies only to numeric variables (not {ty})"));
            }
            if ir.enabled {
                super::limits::set_range(props, ty, ir.min, ir.max)?;
            } else {
                props.retain(|p| ![prop::INPUT_RANGE, prop::MIN, prop::MAX].contains(&p.id));
            }
        }
        if let Some(ds) = &extra.data_scaling {
            if !numeric || !external {
                return Err(format!("data_scaling applies only to External numeric variables (not {ty} {})", if external { "External" } else { "Internal" }));
            }
            if ds.enabled {
                super::limits::set_scaling(props, ty, [ds.raw_min, ds.raw_max, ds.scaled_min, ds.scaled_max])?;
            } else {
                props.retain(|p| ![prop::DATA_SCALING, prop::RAW_MIN, prop::RAW_MAX, prop::SCALED_MIN, prop::SCALED_MAX].contains(&p.id));
            }
        }
        Ok(())
    }

    /// Updates additional scalar settings (`sharing`, `retentive`, `input_range`, `data_scaling`) on a variable.
    pub fn set_extra_settings(&mut self, name: &str, extra: &ExtraSettings) -> Result<(), String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no variable «{}»{}", name.trim(), self.var_hint(name)))?;
        if get(&v.props, prop::INDIRECT).is_some() {
            return Err(format!("«{}» is an indirect reference", v.name));
        }
        let ty = self.data_type_name(get(&v.props, prop::TYPE).and_then(Prop::int));
        let mut props = v.props.clone();
        self.apply_extra(&mut props, &ty, extra)?;
        self.replace_var_props(v.id, props)?;
        self.reindex()
    }

    /// Creates a simple variable with both [`Settings`] and [`ExtraSettings`].
    pub fn add_variable_ext(&mut self, name: &str, data_type: &str, s: &Settings, extra: &ExtraSettings) -> Result<(), String> {
        self.batch(|db| {
            db.add_variable(name, data_type, s)?;
            if extra.sharing.is_some() || extra.retentive.is_some() || extra.input_range.is_some() || extra.data_scaling.is_some() {
                db.set_extra_settings(name, extra)?;
            }
            Ok(())
        })
    }

    // ---------- alarm groups (block 4010 section 0x4D) ----------

    /// Lists the active target's alarm groups `(id, name)` read from block `4010`.
    pub fn alarm_groups(&self) -> Vec<(u32, String)> {
        self.groups.get("alarm").map(|m| m.iter().map(|(&id, n)| (id, n.clone())).collect()).unwrap_or_default()
    }

    /// Renames an existing alarm group in block `4010` (`0x4D`) and in `NameServer`.
    /// Note: creating new alarm groups also requires serializing the target's `Alarms/AlarmUnits` stream,
    /// and when renaming, the label in `AlarmUnits` should also be updated if used by the project.
    /// Returns the `id` of the renamed group.
    pub fn rename_alarm_group(&mut self, old_name: &str, new_name: &str) -> Result<u32, String> {
        let old_name = old_name.trim();
        let new_name = new_name.trim();
        if new_name.is_empty() || new_name.eq_ignore_ascii_case("None") || new_name.chars().any(char::is_control) {
            return Err(format!("invalid alarm group name: «{new_name}»"));
        }
        let target_id = self.group_id("alarm", old_name)?;
        if self.groups.get("alarm").is_some_and(|m| m.iter().any(|(&id, n)| id != target_id && n.eq_ignore_ascii_case(new_name))) {
            return Err(format!("an alarm group «{new_name}» already exists"));
        }
        let k = self.active;
        let g0 = *find_all(&self.b, &class_header(CLS_GROUPS)).get(k).ok_or("block 4010 not found")?;
        let g1 = *find_all(&self.b, &class_header(CLS_FOLDERS)).get(k).ok_or("block 4011 not found")?;
        if g1 <= g0 {
            return Err("invalid 4010/4011 block".into());
        }
        // Walk section 0x4D within b[g0..g1]: `4010 | EF×4 | u32 next_id | u32 3 | u32 0x4D | u32 count | entries...`
        let sec_start = (g0 + 8..g1.saturating_sub(20))
            .find(|&p| u32_at(&self.b, p) == Some(0x4D) && self.b.get(p + 8..p + 20) == Some(&[0u8; 12][..]))
            .ok_or("alarm groups section (0x4D) not found in block 4010")?;
        let count = u32_at(&self.b, sec_start + 4).ok_or("unreadable section 0x4D count")?;
        let mut p = sec_start + 8;
        let mut found: Option<(usize, usize, u32)> = None;
        for _ in 0..count {
            let id = u32_at(&self.b, p).ok_or("truncated 0x4D entry")?;
            let name_id = u32_at(&self.b, p + 4).ok_or("truncated 0x4D entry")?;
            let chars = u32_at(&self.b, p + 8).ok_or("truncated 0x4D entry")? as usize;
            let entry_end = p + 12 + 2 * chars;
            if entry_end > g1 {
                return Err("0x4D entry out of bounds".into());
            }
            if id == target_id {
                found = Some((p + 8, entry_end, name_id));
                break;
            }
            p = entry_end;
        }
        let (str_start, str_end, name_id) = found.ok_or_else(|| format!("group {target_id} not found in section 0x4D"))?;
        let mut repl = (new_name.encode_utf16().count() as u32).to_le_bytes().to_vec();
        repl.extend(utf16_bytes(new_name));
        let delta = repl.len() as isize - (str_end - str_start) as isize;
        splice(&mut self.b, str_start, str_end, &repl);
        self.shift_b(str_end, delta);
        if name_id != 0 && name_id != u32::MAX && self.names.node_with_entry(name_id).is_some() {
            self.ns_set_entry(name_id, new_name)?;
        }
        if let Some(m) = self.groups.get_mut("alarm") {
            m.insert(target_id, new_name.to_owned());
        }
        self.reindex()?;
        Ok(target_id)
    }

    /// Registers a new alarm group in `NameServer` (under the node with `group == ns_group_id`,
    /// read from `Alarms/AlarmUnitManager` at offset `0x04`) and in `TagDatabase` block `4010`
    /// section `0x4D`. Returns `(tagdb_group_id, ns_name_id)`.
    ///
    /// To create a complete alarm group in a `.vdz`/`.SwxCF` (also updating `LangManagerData`,
    /// `AlarmUnitManager`, and `AlarmUnits`), use [`super::add_alarm_group`] or
    /// [`super::add_alarm_group_on_db`].
    pub fn add_alarm_group_entry(&mut self, ns_group_id: u32, name: &str) -> Result<(u32, u32), String> {
        let name = name.trim();
        if name.is_empty() || name.eq_ignore_ascii_case("None") || name.chars().any(char::is_control) {
            return Err(format!("invalid alarm group name: «{name}»"));
        }
        if self.groups.get("alarm").is_some_and(|m| m.values().any(|n| n.eq_ignore_ascii_case(name))) {
            return Err(format!("an alarm group «{name}» already exists"));
        }
        let ns_node = self
            .names
            .node_of_group(ns_group_id)
            .ok_or_else(|| format!("alarm groups node (group={ns_group_id}) not found in NameServer"))?;
        if self.taken(ns_node, name) {
            return Err(format!("«{name}» already exists in the NameServer alarms node"));
        }
        self.batch(|db| {
            let k = db.active;
            let g0 = *find_all(&db.b, &class_header(CLS_GROUPS)).get(k).ok_or("block 4010 not found")?;
            let g1 = *find_all(&db.b, &class_header(CLS_FOLDERS)).get(k).ok_or("block 4011 not found")?;
            if g1 <= g0 + 16 {
                return Err("invalid 4010/4011 block".into());
            }
            let next_id_stored = u32_at(&db.b, g0 + 8).ok_or("truncated 4010 header")?;
            let n_sections = u32_at(&db.b, g0 + 12).ok_or("truncated 4010 header")?;
            let mut p = g0 + 16;
            let mut max_id = next_id_stored;
            let mut target_sec: Option<(usize, u32, usize)> = None;
            for _ in 0..n_sections {
                let kind = u32_at(&db.b, p).ok_or("truncated 4010 section")?;
                let count = u32_at(&db.b, p + 4).ok_or("truncated 4010 section")?;
                let count_at = p + 4;
                p += 8;
                for _ in 0..count {
                    let id = u32_at(&db.b, p).ok_or("truncated 4010 entry")?;
                    max_id = max_id.max(id);
                    let chars = u32_at(&db.b, p + 8).ok_or("truncated 4010 entry")? as usize;
                    p += 12 + 2 * chars;
                    if p > g1 {
                        return Err("4010 entry out of bounds".into());
                    }
                }
                if kind == prop::ALARM_GROUP {
                    target_sec = Some((count_at, count, p));
                }
            }
            let (count_at, count, insert_at) = target_sec.ok_or("alarm groups section (0x4D) not found in block 4010")?;
            let new_group_id = max_id + 1;
            let new_name_id = db.new_name_id()?;
            let mut entry = Vec::with_capacity(12 + name.len() * 2);
            entry.extend_from_slice(&new_group_id.to_le_bytes());
            entry.extend_from_slice(&new_name_id.to_le_bytes());
            entry.extend_from_slice(&(name.encode_utf16().count() as u32).to_le_bytes());
            entry.extend_from_slice(&utf16_bytes(name));
            let delta = entry.len() as isize;
            splice(&mut db.b, insert_at, insert_at, &entry);
            put_u32(&mut db.b, count_at, count + 1);
            put_u32(&mut db.b, g0 + 8, new_group_id);
            db.shift_b(insert_at, delta);
            db.ns_add_entry(ns_node, new_name_id, name)?;
            db.groups.entry("alarm").or_default().insert(new_group_id, name.to_owned());
            db.reindex()?;
            Ok((new_group_id, new_name_id))
        })
    }

    /// Adds a scan group to block `4010` (section `0x4F`) of the active target, linked to the
    /// `ns_scan_group_id` already registered in `NameServer` (e.g. by `swx::add_equipment_offline`).
    /// Returns the `id` assigned in `TagDatabase`.
    pub fn add_scan_group(&mut self, ns_scan_group_id: u32, name: &str) -> Result<u32, String> {
        let name = name.trim();
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err(format!("invalid scan group name: «{name}»"));
        }
        if self.groups.get("scan").is_some_and(|m| m.values().any(|n| n.eq_ignore_ascii_case(name))) {
            return Err(format!("a scan group «{name}» already exists"));
        }
        let k = self.active;
        let g0 = *find_all(&self.b, &class_header(CLS_GROUPS)).get(k).ok_or("block 4010 not found")?;
        let g1 = *find_all(&self.b, &class_header(CLS_FOLDERS)).get(k).ok_or("block 4011 not found")?;
        if g1 <= g0 + 16 {
            return Err("invalid 4010/4011 block".into());
        }
        let next_id_stored = u32_at(&self.b, g0 + 8).ok_or("truncated 4010 header")?;
        let n_sections = u32_at(&self.b, g0 + 12).ok_or("truncated 4010 header")?;
        let mut p = g0 + 16;
        let mut max_id = next_id_stored;
        let mut target_sec: Option<(usize, u32, usize)> = None;
        for _ in 0..n_sections {
            let kind = u32_at(&self.b, p).ok_or("truncated 4010 section")?;
            let count = u32_at(&self.b, p + 4).ok_or("truncated 4010 section")?;
            let count_at = p + 4;
            p += 8;
            for _ in 0..count {
                let id = u32_at(&self.b, p).ok_or("truncated 4010 entry")?;
                max_id = max_id.max(id);
                let chars = u32_at(&self.b, p + 8).ok_or("truncated 4010 entry")? as usize;
                p += 12 + 2 * chars;
                if p > g1 {
                    return Err("4010 entry out of bounds".into());
                }
            }
            if kind == prop::SCAN_GROUP {
                target_sec = Some((count_at, count, p));
            }
        }
        let (count_at, count, insert_at) = target_sec.ok_or("scan groups section (0x4F) not found in block 4010")?;
        let new_id = max_id + 1;
        let mut entry = Vec::with_capacity(12 + name.len() * 2);
        entry.extend_from_slice(&new_id.to_le_bytes());
        entry.extend_from_slice(&ns_scan_group_id.to_le_bytes());
        entry.extend_from_slice(&(name.encode_utf16().count() as u32).to_le_bytes());
        entry.extend_from_slice(&utf16_bytes(name));
        let delta = entry.len() as isize;
        splice(&mut self.b, insert_at, insert_at, &entry);
        put_u32(&mut self.b, count_at, count + 1);
        put_u32(&mut self.b, g0 + 8, new_id);
        self.shift_b(insert_at, delta);
        self.scan_name_ids.insert(new_id, ns_scan_group_id);
        self.groups.entry("scan").or_default().insert(new_id, name.to_owned());
        self.reindex()?;
        Ok(new_id)
    }

    /// Renames a scan group entry in block `4010` (section `0x4F`) of the active target when an
    /// entry's stored name matches `old_name` (case-insensitive). Returns `Ok(true)` if an entry was updated.
    ///
    /// Note: Vijeo displays the equipment name in block `4010` for single/default scan groups even
    /// when `DeviceList` stores `<Eq>SG01`; matching by `old_name` ensures renaming a hidden default
    /// `DeviceList` name does not overwrite the equipment display name, while renaming an explicit
    /// scan group keeps `TagDatabase` in sync with `DeviceList` and `NameServer`.
    pub fn rename_scan_group(&mut self, old_name: &str, new_name: &str) -> Result<bool, String> {
        let old_name = old_name.trim();
        let new_name = new_name.trim();
        if new_name.is_empty() || new_name.chars().any(char::is_control) {
            return Err(format!("invalid scan group name: «{new_name}»"));
        }
        if old_name.eq_ignore_ascii_case(new_name) && old_name == new_name {
            return Ok(false);
        }
        let k = self.active;
        let g0 = *find_all(&self.b, &class_header(CLS_GROUPS)).get(k).ok_or("block 4010 not found")?;
        let g1 = *find_all(&self.b, &class_header(CLS_FOLDERS)).get(k).ok_or("block 4011 not found")?;
        if g1 <= g0 + 16 {
            return Err("invalid 4010/4011 block".into());
        }
        let n_sections = u32_at(&self.b, g0 + 12).ok_or("truncated 4010 header")?;
        let mut p = g0 + 16;
        let mut target_entry: Option<(u32, usize, usize)> = None;
        for _ in 0..n_sections {
            let kind = u32_at(&self.b, p).ok_or("truncated 4010 section")?;
            let count = u32_at(&self.b, p + 4).ok_or("truncated 4010 section")?;
            p += 8;
            for _ in 0..count {
                let entry_start = p;
                let id = u32_at(&self.b, p).ok_or("truncated 4010 entry")?;
                let chars = u32_at(&self.b, p + 8).ok_or("truncated 4010 entry")? as usize;
                let entry_end = p + 12 + 2 * chars;
                if entry_end > g1 {
                    return Err("4010 entry out of bounds".into());
                }
                if kind == prop::SCAN_GROUP && id != 0 && chars > 0 {
                    if let Some(name) = utf16(&self.b[p + 12..entry_end]) {
                        if name.eq_ignore_ascii_case(old_name) {
                            target_entry = Some((id, entry_start, entry_end));
                        }
                    }
                }
                p = entry_end;
            }
        }
        let Some((id, entry_start, entry_end)) = target_entry else {
            return Ok(false);
        };
        if self
            .groups
            .get("scan")
            .is_some_and(|m| m.iter().any(|(&oid, n)| oid != id && n.eq_ignore_ascii_case(new_name)))
        {
            return Err(format!("a scan group «{new_name}» already exists in TagDatabase"));
        }
        let ns_id = u32_at(&self.b, entry_start + 4).ok_or("truncated 4010 entry")?;
        let mut repl = Vec::with_capacity(12 + new_name.len() * 2);
        repl.extend_from_slice(&id.to_le_bytes());
        repl.extend_from_slice(&ns_id.to_le_bytes());
        repl.extend_from_slice(&(new_name.encode_utf16().count() as u32).to_le_bytes());
        repl.extend_from_slice(&utf16_bytes(new_name));
        let delta = repl.len() as isize - (entry_end - entry_start) as isize;
        splice(&mut self.b, entry_start, entry_end, &repl);
        self.shift_b(entry_end, delta);
        self.groups.entry("scan").or_default().insert(id, new_name.to_owned());
        self.reindex()?;
        Ok(true)
    }

    /// Atomically updates scan group display names in block `4010` (section `0x4F`) of the active target
    /// after one or more equipment items are renamed (`(old_eq_name, new_eq_name, sg_ns_ids)`).
    ///
    /// Vijeo stores `<EquipName>` for an equipment's single/default scan group (and `<EquipName>.<SG>` when
    /// prefixed by equipment name). Supports batch renames, chains (`A -> B, B -> C`), and swaps (`A <-> B`)
    /// without false collisions, preserving each entry's `id` and `ns_id` so all variable links stay intact.
    /// Returns the number of block `4010` entries updated.
    pub fn rename_equipment_scan_groups(&mut self, renames: &[(String, String, Vec<u32>)]) -> Result<usize, String> {
        self.rename_scan_entries(renames, false)
    }

    pub(crate) fn rename_scan_entries(&mut self, renames: &[(String, String, Vec<u32>)], exact: bool) -> Result<usize, String> {
        if renames.is_empty() {
            return Ok(0);
        }
        for (_, new_name, _) in renames {
            let trimmed = new_name.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                return Err(format!("invalid equipment name for TagDatabase scan group: «{trimmed}»"));
            }
        }
        let k = self.active;
        let g0 = *find_all(&self.b, &class_header(CLS_GROUPS)).get(k).ok_or("block 4010 not found")?;
        let g1 = *find_all(&self.b, &class_header(CLS_FOLDERS)).get(k).ok_or("block 4011 not found")?;
        if g1 <= g0 + 16 {
            return Err("invalid 4010/4011 block".into());
        }
        let n_sections = u32_at(&self.b, g0 + 12).ok_or("truncated 4010 header")?;
        let mut p = g0 + 16;
        // (id, ns_id, cur_name, entry_start, entry_end)
        let mut entries: Vec<(u32, u32, String, usize, usize)> = Vec::new();
        for _ in 0..n_sections {
            let kind = u32_at(&self.b, p).ok_or("truncated 4010 section")?;
            let count = u32_at(&self.b, p + 4).ok_or("truncated 4010 section")?;
            p += 8;
            for _ in 0..count {
                let entry_start = p;
                let id = u32_at(&self.b, p).ok_or("truncated 4010 entry")?;
                let ns_id = u32_at(&self.b, p + 4).ok_or("truncated 4010 entry")?;
                let chars = u32_at(&self.b, p + 8).ok_or("truncated 4010 entry")? as usize;
                let entry_end = p + 12 + 2 * chars;
                if entry_end > g1 {
                    return Err("4010 entry out of bounds".into());
                }
                if kind == prop::SCAN_GROUP && id != 0 && chars > 0 {
                    if let Some(name) = utf16(&self.b[p + 12..entry_end]) {
                        entries.push((id, ns_id, name, entry_start, entry_end));
                    }
                }
                p = entry_end;
            }
        }

        let mut planned: Vec<(usize, String)> = Vec::new();
        let mut final_names: Vec<(u32, String)> = Vec::with_capacity(entries.len());
        for (idx, (id, ns_id, cur_name, _, _)) in entries.iter().enumerate() {
            let mut next_name: Option<String> = None;
            for (old_eq, new_eq, sg_ns_ids) in renames {
                let old_eq = old_eq.trim();
                let new_eq = new_eq.trim();
                let ns_ok = sg_ns_ids.contains(ns_id) || (!exact && (sg_ns_ids.is_empty() || *ns_id == 0));
                if !ns_ok {
                    continue;
                }
                if cur_name.eq_ignore_ascii_case(old_eq) {
                    next_name = Some(new_eq.to_owned());
                    break;
                }
                if !exact && cur_name.len() > old_eq.len() + 1
                    && cur_name.is_char_boundary(old_eq.len())
                    && cur_name[..old_eq.len()].eq_ignore_ascii_case(old_eq)
                    && cur_name.as_bytes()[old_eq.len()] == b'.'
                {
                    next_name = Some(format!("{new_eq}{}", &cur_name[old_eq.len()..]));
                    break;
                }
            }
            match next_name {
                Some(nn) if nn != *cur_name => {
                    final_names.push((*id, nn.clone()));
                    planned.push((idx, nn));
                }
                _ => final_names.push((*id, cur_name.clone())),
            }
        }
        if planned.is_empty() {
            return Ok(0);
        }
        // Check post-rename scan group uniqueness (case-insensitive).
        for (i, (_, a)) in final_names.iter().enumerate() {
            if let Some((_, b)) = final_names[i + 1..].iter().find(|(_, b)| a.eq_ignore_ascii_case(b)) {
                return Err(format!("scan group name collision in TagDatabase after equipment rename: «{a}» / «{b}»"));
            }
        }

        // Splice back-to-front so earlier byte offsets remain valid.
        planned.sort_by_key(|(idx, _)| entries[*idx].3);
        let updated = planned.len();
        for (idx, new_name) in planned.into_iter().rev() {
            let (id, ns_id, _, entry_start, entry_end) = &entries[idx];
            let mut repl = Vec::with_capacity(12 + new_name.len() * 2);
            repl.extend_from_slice(&id.to_le_bytes());
            repl.extend_from_slice(&ns_id.to_le_bytes());
            repl.extend_from_slice(&(new_name.encode_utf16().count() as u32).to_le_bytes());
            repl.extend_from_slice(&utf16_bytes(&new_name));
            let delta = repl.len() as isize - (*entry_end - *entry_start) as isize;
            splice(&mut self.b, *entry_start, *entry_end, &repl);
            self.shift_b(*entry_end, delta);
            self.groups.entry("scan").or_default().insert(*id, new_name);
        }
        self.reindex()?;
        Ok(updated)
    }

    /// Returns all non-system variable names in the active target whose `SCAN_GROUP` property
    /// references any block `4010` scan group matching `ns_scan_group_ids` or `sg_names`.
    pub fn variables_using_scan_groups(&self, ns_scan_group_ids: &[u32], sg_names: &[String]) -> Vec<String> {
        let mut matched_ids = std::collections::BTreeSet::new();
        let k = self.active;
        if let (Some(&g0), Some(&g1)) = (
            find_all(&self.b, &class_header(CLS_GROUPS)).get(k),
            find_all(&self.b, &class_header(CLS_FOLDERS)).get(k),
        ) {
            if g1 > g0 + 16 {
                let n_sections = u32_at(&self.b, g0 + 12).unwrap_or(0);
                let mut p = g0 + 16;
                for _ in 0..n_sections {
                    let Some(kind) = u32_at(&self.b, p) else { break };
                    let Some(count) = u32_at(&self.b, p + 4) else { break };
                    p += 8;
                    for _ in 0..count {
                        let Some(id) = u32_at(&self.b, p) else { break };
                        let Some(ns_id) = u32_at(&self.b, p + 4) else { break };
                        let Some(chars) = u32_at(&self.b, p + 8).map(|c| c as usize) else { break };
                        let entry_end = p + 12 + 2 * chars;
                        if entry_end > g1 {
                            break;
                        }
                        if kind == prop::SCAN_GROUP && id != 0 {
                            let by_ns = ns_id != 0 && ns_scan_group_ids.contains(&ns_id);
                            let by_name = chars > 0
                                && utf16(&self.b[p + 12..entry_end])
                                    .is_some_and(|n| sg_names.iter().any(|s| s.eq_ignore_ascii_case(&n)));
                            if by_ns || by_name {
                                matched_ids.insert(id);
                            }
                        }
                        p = entry_end;
                    }
                }
            }
        }
        if matched_ids.is_empty() {
            return Vec::new();
        }
        self.vars
            .iter()
            .filter(|v| !v.system)
            .filter(|v| get(&v.props, prop::SCAN_GROUP).and_then(Prop::int).is_some_and(|sid| matched_ids.contains(&sid)))
            .map(|v| v.name.clone())
            .collect()
    }

    /// Removes scan group entries in block `4010` (section `0x4F`) of the active target whose
    /// `ns_id` is in `ns_scan_group_ids` or whose name matches `sg_names` (never removes sentinel `id == 0`).
    /// Returns the removed names.
    pub fn remove_scan_groups(&mut self, ns_scan_group_ids: &[u32], sg_names: &[String]) -> Result<Vec<String>, String> {
        let k = self.active;
        let g0 = *find_all(&self.b, &class_header(CLS_GROUPS)).get(k).ok_or("block 4010 not found")?;
        let g1 = *find_all(&self.b, &class_header(CLS_FOLDERS)).get(k).ok_or("block 4011 not found")?;
        if g1 <= g0 + 16 {
            return Err("invalid 4010/4011 block".into());
        }
        let n_sections = u32_at(&self.b, g0 + 12).ok_or("truncated 4010 header")?;
        let mut p = g0 + 16;
        let mut count_at: Option<(usize, u32)> = None;
        let mut to_remove: Vec<(u32, String, usize, usize)> = Vec::new();
        for _ in 0..n_sections {
            let kind = u32_at(&self.b, p).ok_or("truncated 4010 section")?;
            let count = u32_at(&self.b, p + 4).ok_or("truncated 4010 section")?;
            if kind == prop::SCAN_GROUP {
                count_at = Some((p + 4, count));
            }
            p += 8;
            for _ in 0..count {
                let entry_start = p;
                let id = u32_at(&self.b, p).ok_or("truncated 4010 entry")?;
                let ns_id = u32_at(&self.b, p + 4).ok_or("truncated 4010 entry")?;
                let chars = u32_at(&self.b, p + 8).ok_or("truncated 4010 entry")? as usize;
                let entry_end = p + 12 + 2 * chars;
                if entry_end > g1 {
                    return Err("4010 entry out of bounds".into());
                }
                if kind == prop::SCAN_GROUP && id != 0 {
                    let name = if chars > 0 { utf16(&self.b[p + 12..entry_end]).unwrap_or_default() } else { String::new() };
                    let by_ns = ns_id != 0 && ns_scan_group_ids.contains(&ns_id);
                    let by_name = !name.is_empty() && sg_names.iter().any(|s| s.eq_ignore_ascii_case(&name));
                    if by_ns || by_name {
                        to_remove.push((id, name, entry_start, entry_end));
                    }
                }
                p = entry_end;
            }
        }
        if to_remove.is_empty() {
            return Ok(Vec::new());
        }
        let (cnt_pos, old_cnt) = count_at.ok_or("scan groups section (0x4F) not found in block 4010")?;
        let removed_count = to_remove.len() as u32;
        let mut removed_names = Vec::with_capacity(to_remove.len());
        // Remove back-to-front so earlier offsets remain valid.
        for (id, name, start, end) in to_remove.into_iter().rev() {
            let delta = -((end - start) as isize);
            splice(&mut self.b, start, end, &[]);
            self.shift_b(end, delta);
            if let Some(m) = self.groups.get_mut("scan") {
                m.remove(&id);
            }
            removed_names.push(name);
        }
        put_u32(&mut self.b, cnt_pos, old_cnt.saturating_sub(removed_count));
        removed_names.reverse();
        self.reindex()?;
        Ok(removed_names)
    }

    /// Clones an existing simple variable (`src_name`) under `new_name` (creating folders as needed),
    /// preserving all of its properties (type, address, sharing, scaling, alarm, etc.) and optionally
    /// overriding the scan group, alarm group, and/or alarm message in `LangTable`.
    /// Returns the new OID (`var.id`) assigned in `TagDatabase`.
    pub fn clone_variable(
        &mut self,
        src_name: &str,
        new_name: &str,
        scan_group: Option<&str>,
        alarm_group: Option<&str>,
        alarm_message: Option<&str>,
        lang: Option<&mut crate::langdb::LangTable>,
    ) -> Result<u32, String> {
        let new_name = new_name.trim();
        let src = self.find_var(src_name.trim()).cloned().ok_or_else(|| format!("no variable «{}»{}", src_name.trim(), self.var_hint(src_name)))?;
        if src.system {
            return Err(format!("«{}» is a system variable", src.name));
        }
        if !self.elements(&src).is_empty() || get(&src.props, prop::INDIRECT).is_some() {
            return Err(format!("«{}» is a structure or indirect reference: cannot be cloned with clone_variable", src.name));
        }
        if self.find_var(new_name).is_some() || self.find_folder(new_name).is_some() {
            return Err(format!("«{new_name}» already exists"));
        }
        let (folder_path, short) = match new_name.rsplit_once('.') {
            Some((p, s)) => (Some(p), s),
            None => (None, new_name),
        };
        let folder = match folder_path {
            Some(p) => {
                self.add_folder(p)?;
                self.find_folder(p).map(|f| f.id).unwrap_or(0)
            }
            None => 0,
        };
        let node = self.container_of(folder)?;
        if self.taken(node, short) {
            return Err(format!("«{new_name}» already exists"));
        }
        let mut props = src.props.clone();
        let name_id = self.new_name_id()?;
        set(&mut props, Prop::u32_value(prop::NAME, 0x10, name_id));
        if folder != 0 {
            set(&mut props, Prop::u32_value(prop::PARENT, 0x15, folder));
        } else {
            props.retain(|p| p.id != prop::PARENT);
        }
        if let Some(sg) = scan_group {
            let sg_id = self.group_id("scan", sg)?;
            set(&mut props, Prop::u32_value(prop::SCAN_GROUP, 0x14, sg_id));
        }
        if let Some(ag) = alarm_group {
            if ag.trim().is_empty() || ag.eq_ignore_ascii_case("None") {
                props.retain(|p| p.id != prop::ALARM_GROUP);
            } else {
                let ag_id = self.group_id("alarm", ag)?;
                set(&mut props, Prop::u32_value(prop::ALARM_GROUP, 0x14, ag_id));
            }
        }
        if let Some(msg) = alarm_message {
            let lt = lang.ok_or("alarm_message was provided without a LangTable")?;
            let msg_id = lt.add(msg)?;
            set(&mut props, Prop::u32_value(prop::ALARM_MESSAGE, 6, msg_id));
            self.messages.insert(msg_id, msg.to_owned());
        }
        let id = u32_at(&self.b, self.next_id_at).filter(|&n| n < u32::MAX).ok_or("invalid or exhausted variable ID counter")?;
        let enc_props = encode_props(&props);
        let mut rec = id.to_le_bytes().to_vec();
        rec.extend(class_header(CLS_VAR));
        let props_len = enc_props.len();
        rec.extend(enc_props);
        rec.extend([0u8; 8]);
        rec.extend(MARK);
        let at = self.list_end;
        let rec_len = rec.len();
        splice(&mut self.b, at, at, &rec);
        let next_at = self.next_id_at + rec_len;
        put_u32(&mut self.b, next_at, id + 1);
        let count_at = self.count_at;
        let n = u32_at(&self.b, count_at).unwrap_or_default() + 1;
        put_u32(&mut self.b, count_at, n);
        self.shift_b(at, rec_len as isize);
        let full_name = match folder_path {
            Some(p) => {
                let fp = self.find_folder(p).map(|f| f.path.as_str()).unwrap_or(p);
                format!("{fp}.{short}")
            }
            None => short.to_owned(),
        };
        let v_idx = self.vars.len();
        self.var_by_name.insert(full_name.to_ascii_lowercase(), v_idx);
        self.vars.push(Var {
            id,
            at,
            end: at + rec_len,
            props,
            props_end: at + 12 + props_len,
            name: full_name,
            system: false,
        });
        self.ns_add_entry(node, name_id, short)?;
        self.reindex()?;
        Ok(id)
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;
    use crate::swx;
    use std::path::Path;

    fn corpus_vdz(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus")
            .join(name)
    }

    fn load_db_and_lang() -> Option<(TagDb, crate::langdb::LangTable)> {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return None;
        }
        let mut cfb = swx::open_vdz(&p).ok()?;
        let t = swx::stream(&mut cfb, "/Services/TagDatabase")?;
        let ns = swx::stream(&mut cfb, "/Services/NameServer")?;
        let db = TagDb::parse(t, ns).ok()?;
        let lang_path = swx::all_streams(&mut cfb)
            .into_iter()
            .find(|(k, _)| k.ends_with("LangManagerData"))
            .map(|(_, b)| b)?;
        let lang = crate::langdb::LangTable::parse(lang_path).ok()?;
        Some((db, lang))
    }

    #[test]
    fn add_and_rename_reject_reserved_words_and_invalid_names() {
        let Some((mut db, _)) = load_db_and_lang() else { return };
        let s = Settings::default();
        assert!(db.add_variable("while", "INT", &s).is_err());
        assert!(db.add_variable("Area.HMI", "INT", &s).is_err());
        assert!(db.add_variable("123Bad", "INT", &s).is_err());
        assert!(db.add_folder("int").is_err());
        assert!(db.add_folder("Bad-Folder").is_err());

        db.add_variable("GuardOk_01", "INT", &s).unwrap();
        assert!(db.rename_variable("GuardOk_01", "class").is_err());
        assert!(db.rename_variable("GuardOk_01", "9Bad").is_err());
        assert!(db.rename_variable("GuardOk_01", "GuardOk_02").is_ok());

        db.add_folder("GuardFolderA").unwrap();
        assert!(db.rename_folder("GuardFolderA", "void").is_err());
        assert!(db.rename_folder("GuardFolderA", "GuardFolderB").is_ok());
    }

    #[test]
    fn numeric_alarm_enforces_strict_lolo_lo_hi_hihi_ordering() {
        let Some((mut db, mut lang)) = load_db_and_lang() else { return };
        let s = Settings::default();
        db.add_variable("AlarmLimTest", "INT", &s).unwrap();

        // Equal limits (lo == hi) must be rejected
        let eq_alarm = NumericAlarmSettings {
            lo: Some(Some(50.0)),
            hi: Some(Some(50.0)),
            ..Default::default()
        };
        let err = db.set_numeric_alarm("AlarmLimTest", &eq_alarm, &mut lang).unwrap_err();
        assert!(err.contains("lolo < lo < hi < hihi"), "unexpected error: {err}");

        // Inverted limits (lolo > lo) must be rejected
        let inv_alarm = NumericAlarmSettings {
            lolo: Some(Some(20.0)),
            lo: Some(Some(10.0)),
            ..Default::default()
        };
        assert!(db.set_numeric_alarm("AlarmLimTest", &inv_alarm, &mut lang).is_err());

        // Strictly ordered limits must succeed
        let ok_alarm = NumericAlarmSettings {
            lolo: Some(Some(10.0)),
            lo: Some(Some(20.0)),
            hi: Some(Some(80.0)),
            hihi: Some(Some(90.0)),
            ..Default::default()
        };
        assert!(db.set_numeric_alarm("AlarmLimTest", &ok_alarm, &mut lang).is_ok());
    }

    #[test]
    fn retype_variable_preserves_oid_and_updates_binary_invariants() {
        let Some((mut db, mut lang)) = load_db_and_lang() else { return };
        // Add a scan group so we can test External variables + UDINT + DataScaling + bit address stripping.
        db.add_scan_group(9990, "PLC1").unwrap();

        // 1. Internal INT -> DINT -> REAL -> INT -> BOOL -> STRING(24) -> INT
        db.add_variable(
            "RetypeFolder.Val",
            "INT",
            &Settings {
                initial_value: Some("-50".into()),
                description: Some("Counter".into()),
                ..Default::default()
            },
        )
        .unwrap();
        db.set_extra_settings(
            "RetypeFolder.Val",
            &ExtraSettings {
                sharing: Some("Read Only".into()),
                retentive: Some(true),
                input_range: Some(InputRangeSpec { enabled: true, min: -100.0, max: 500.0 }),
                data_scaling: None,
            },
        )
        .unwrap();
        db.set_numeric_alarm(
            "RetypeFolder.Val",
            &NumericAlarmSettings {
                message: Some("Val alarm".into()),
                deadband: Some(2.0),
                lolo: Some(Some(-20.0)),
                lo: Some(Some(-5.0)),
                hi: Some(Some(100.0)),
                hihi: Some(Some(200.0)),
                severity: Some(3),
                group: Some("AlarmGroup1".into()),
                ..Default::default()
            },
            &mut lang,
        )
        .unwrap();
        let orig_id = db.find_var("RetypeFolder.Val").unwrap().id;

        // Internal UDINT must be rejected (consistent with variable_type_impact Error 1110).
        assert!(db.retype_variable("RetypeFolder.Val", "UDINT", None, Some(&mut lang)).is_err());

        // INT -> REAL: alarm limits & initial value re-encoded as ty=5 f64.
        let r1 = db.retype_variable("RetypeFolder.Val", "REAL", None, Some(&mut lang)).unwrap();
        assert_eq!(r1.var_id, orig_id);
        assert_eq!((r1.old_type.as_str(), r1.new_type.as_str()), ("INT", "REAL"));
        assert!(r1.cleared.is_empty());
        let v_real = db.find_var("RetypeFolder.Val").unwrap();
        assert_eq!(get(&v_real.props, prop::INITIAL).unwrap().ty, 5);
        assert_eq!(get(&v_real.props, prop::ALARM_LOLO).unwrap().ty, 5);
        assert!(get(&v_real.props, 0x2F).is_none() && get(&v_real.props, 0x30).is_none());

        // REAL -> UINT: negative initial value (-50) clamps to 0, negative limits (-20, -5) clamp to 0 and colliding lo is disabled!
        let r2 = db.retype_variable("RetypeFolder.Val", "UINT", None, Some(&mut lang)).unwrap();
        assert_eq!(r2.var_id, orig_id);
        assert!(!r2.warnings.is_empty(), "expected clamping/collision warnings");
        let a_uint = db.alarm_info_by_name("RetypeFolder.Val").unwrap();
        let n_uint = a_uint.numeric.unwrap();
        assert_eq!(n_uint.lolo, Some(0.0));
        assert_eq!(n_uint.lo, None, "colliding lo=0 must be disabled to preserve lolo < lo < hi < hihi");
        assert_eq!((n_uint.hi, n_uint.hihi), (Some(100.0), Some(200.0)));
        let v_uint = db.find_var("RetypeFolder.Val").unwrap();
        assert_eq!(get(&v_uint.props, prop::ALARM_HI).unwrap().ty, 3);
        assert!(get(&v_uint.props, 0x2F).is_none() && get(&v_uint.props, 0x30).is_none());

        // UINT -> DINT: sets 0x2F=0 (2sComplement) and 0x30=1 (32Bits).
        db.retype_variable("RetypeFolder.Val", "DINT", None, Some(&mut lang)).unwrap();
        let v_dint = db.find_var("RetypeFolder.Val").unwrap();
        assert_eq!(get(&v_dint.props, 0x2F).and_then(Prop::int), Some(0));
        assert_eq!(get(&v_dint.props, 0x30).and_then(Prop::int), Some(1));

        // DINT -> STRING(24): clears numeric alarm (and removes unshared LangTable message) + clears InputRange.
        let lang_count_before = lang.entries.len();
        let r3 = db.retype_variable("RetypeFolder.Val", "STRING", Some(24), Some(&mut lang)).unwrap();
        assert_eq!(r3.var_id, orig_id);
        assert_eq!(lang.entries.len(), lang_count_before - 1);
        assert!(r3.cleared.iter().any(|c| c.contains("input_range")));
        assert!(r3.cleared.iter().any(|c| c.contains("alarm")));

        // 2. External BOOL (%MW610:X3) -> UDINT (allowed on External!) -> strips :X3, sets 0x30=1.
        db.add_variable(
            "ExtBit",
            "BOOL",
            &Settings {
                source: Some("External".into()),
                scan_group: Some("PLC1".into()),
                address: Some("%MW610:X3".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let ext_id = db.find_var("ExtBit").unwrap().id;
        let re = db.retype_variable("ExtBit", "UDINT", None, Some(&mut lang)).unwrap();
        assert_eq!(re.var_id, ext_id);
        assert_eq!(re.address.as_deref(), Some("%MW610"));
        assert!(re.warnings.iter().any(|w| w.contains(":X3")));
        let v_udint = db.find_var("ExtBit").unwrap();
        assert_eq!(get(&v_udint.props, 0x30).and_then(Prop::int), Some(1));
        assert!(get(&v_udint.props, 0x2F).is_none());

        // 3. External UDINT with DataScaling -> BOOL clears DataScaling.
        db.set_extra_settings(
            "ExtBit",
            &ExtraSettings {
                data_scaling: Some(DataScalingSpec {
                    enabled: true,
                    raw_min: 0.0,
                    raw_max: 1000.0,
                    scaled_min: 0.0,
                    scaled_max: 100.0,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let rb = db.retype_variable("ExtBit", "BOOL", None, Some(&mut lang)).unwrap();
        assert!(rb.cleared.iter().any(|c| c.contains("data_scaling")));
        assert!(get(&db.find_var("ExtBit").unwrap().props, prop::TYPE).is_none(), "BOOL omits prop::TYPE");

        // 4. Guards: system variable rejected.
        assert!(db.retype_variable("_CurPanelID", "REAL", None, None).is_err());

        // 5. Full binary round-trip.
        let (b, ns) = db.into_streams();
        let again = TagDb::parse(b, ns).unwrap();
        let v1 = again.find_var("RetypeFolder.Val").unwrap();
        assert_eq!(v1.id, orig_id);
        assert_eq!(again.data_type_name(get(&v1.props, prop::TYPE).and_then(Prop::int)), "STRING");
        assert_eq!(get(&v1.props, prop::BYTES).and_then(Prop::int), Some(24));
        assert_eq!(get(&v1.props, prop::SHARING).and_then(Prop::int), Some(2));
        assert_eq!(get(&v1.props, prop::RETENTIVE).and_then(Prop::int), Some(1));
        assert_eq!(get(&v1.props, prop::DESCRIPTION).and_then(Prop::text).as_deref(), Some("Counter"));
        let v2 = again.find_var("ExtBit").unwrap();
        assert_eq!(v2.id, ext_id);
        assert_eq!(again.data_type_name(get(&v2.props, prop::TYPE).and_then(Prop::int)), "BOOL");
    }
}
