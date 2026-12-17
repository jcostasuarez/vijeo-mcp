//! Exact Vijeo-Designer 6.3 (`Main.ENU` / `*_PDL_Lang.Enu`) Feedback Zone diagnostic catalog
//! and formatting helpers.
//!
//! Every banner, summary line, and error/warning template here is extracted verbatim from
//! `Vijeo-Designer 6.3\Vijeo-Frame\Main.ENU` and `HMI IO\*_PDL_Lang.Enu` and verified against
//! `Vijeo-Frame.exe` (`FUN_00411a30`, `FUN_004117d0`, `FUN_00463980`, `FUN_00416710`).

/// Severity of a Feedback Zone diagnostic emitted by Vijeo-Designer 6.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub const fn word(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Warning => "Warning",
        }
    }
}

/// A single Feedback Zone diagnostic with its exact Vijeo-Designer 6.3 section and formatted line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawDiagnostic {
    pub severity: Severity,
    pub code: u32,
    /// Feedback Zone section header where this diagnostic belongs:
    /// - `""` for `Validating Services`
    /// - `"Target - <TargetName>"` for target-level checks
    /// - `"<TargetName> - I/O"` for I/O driver/equipment checks
    /// - `"<TargetName> - HMI"` for HMI / subsystem / script / expression checks
    pub section: String,
    /// Exact Feedback Zone line, e.g. `"Error 1331: [Driver] [ModbusEquipment01] requires Equipment Address."`
    pub line: String,
}

// ============================================================================
// Feedback Zone Banners & Summary Lines (`Main.ENU` RT_STRING verbatim)
// ============================================================================

/// `Main.ENU` `0x546` (`Validating`) or `0x61f` (`Validating All`).
pub fn header_line(validate_all: bool) -> &'static str {
    if validate_all {
        "------------------------------- Validating All -------------------------------"
    } else {
        "--------------------------------- Validating ---------------------------------"
    }
}

/// `Main.ENU` `0x54f`.
pub fn services_line() -> &'static str {
    "Validating Services"
}

/// `Main.ENU` `0x550` / `0x553` / `0x558`.
pub fn target_section(target: &str) -> String {
    format!("Target - {target}")
}

/// Section header for a target's HMI editor (`<Target> - HMI`).
pub fn hmi_section(target: &str) -> String {
    format!("{target} - HMI")
}

/// Section header for a target's I/O editor (`<Target> - I/O`).
pub fn io_section(target: &str) -> String {
    format!("{target} - I/O")
}

/// `Main.ENU` `0x5d8` (emitted when `errors > 0 || warnings > 0`).
pub const F4_HINT: &str = "Press F4 to cycle through errors and warnings";

/// Exact validation summary line from `Vijeo-Frame.exe` `FUN_00411a30` (`Main.ENU` `0x5dc`, `0x5dd`, `0x549`).
pub fn summary_line(errors: u32, warnings: u32) -> String {
    if errors > 0 {
        format!("Validation Failed - {errors} Error(s), {warnings} Warning(s)")
    } else if warnings > 0 {
        format!("Validation Complete - {warnings} Warning(s)")
    } else {
        "Validation Complete".to_owned()
    }
}

/// Exact build summary line from `Vijeo-Frame.exe` `FUN_004117d0` (`Main.ENU` `0x5d9`, `0x5da`, `0x54a`).
pub fn build_summary_line(errors: u32, warnings: u32) -> String {
    if errors > 0 {
        format!("Build Failed - {errors} Error(s), {warnings} Warning(s)")
    } else if warnings > 0 {
        format!("Build Complete - {warnings} Warning(s)")
    } else {
        "Build Complete".to_owned()
    }
}

/// Formats `<Error|Warning> <code>: <body>`.
pub fn format_diag(severity: Severity, code: u32, body: impl AsRef<str>) -> String {
    format!("{} {}: {}", severity.word(), code, body.as_ref())
}

/// Builds a [`RawDiagnostic`] with exact `<Error|Warning> <code>: <body>` formatting.
pub fn raw_diag(severity: Severity, code: u32, section: impl Into<String>, body: impl AsRef<str>) -> RawDiagnostic {
    RawDiagnostic {
        severity,
        code,
        section: section.into(),
        line: format_diag(severity, code, body),
    }
}

// ============================================================================
// Typed `Main.ENU` / `*_PDL_Lang.Enu` Diagnostic Builders
// ============================================================================

/// `Error 1000: Internal Error (<detail>)`
pub fn err_1000_internal(section: impl Into<String>, detail: &str) -> RawDiagnostic {
    raw_diag(Severity::Error, 1000, section, format!("Internal Error ({detail})"))
}

/// `Error 1104: The selected Scan Group does not support a block type variable.`
pub fn err_1104_block_unsupported(section: impl Into<String>) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        1104,
        section,
        "The selected Scan Group does not support a block type variable.",
    )
}

/// `Error 1110: [<ctx1>] [<ctx2>] [<ctx3>] invalid selection.`
pub fn err_1110_invalid_selection(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(Severity::Error, 1110, section, format!("[{ctx1}] [{ctx2}] [{ctx3}] invalid selection."))
}

/// `Error 1125: [<ctx1>] [<ctx2>] [<ctx3>] requires a valid IP Address.`
pub fn err_1125_invalid_ip(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        1125,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] requires a valid IP Address."),
    )
}

/// `Warning 1125: [Target] [<target>] [Target IP Address] IP Address is empty. You may lose connection with this network port`
pub fn warn_1125_empty_ip(section: impl Into<String>, target: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Warning,
        1125,
        section,
        format!("[Target] [{target}] [Target IP Address] IP Address is empty. You may lose connection with this network port"),
    )
}

/// `Error 1125: [<ctx1>] [<ctx2>] [<ctx3>] The network address ([IP Address] & [Subnet Mask]) of Ethernet1 is same as or overlapped with Ethernet2. Please enter a valid combination of [IP Address] and [Subnet Mask].`
pub fn err_1125_dual_eth_overlap(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        1125,
        section,
        format!(
            "[{ctx1}] [{ctx2}] [{ctx3}] The network address ([IP Address] & [Subnet Mask]) of Ethernet1 is same as or overlapped with Ethernet2. Please enter a valid combination of [IP Address] and [Subnet Mask]."
        ),
    )
}

/// `Error 1126: [<ctx1>] [<ctx2>] [<ctx3>] is invalid.`
pub fn err_1126_invalid(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(Severity::Error, 1126, section, format!("[{ctx1}] [{ctx2}] [{ctx3}] is invalid."))
}

/// `Error 1146: [<kind>] [<name>] is invalid. This name does not support extended ASCII characters.`
pub fn err_1146_extended_ascii(section: impl Into<String>, kind: &str, name: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        1146,
        section,
        format!("[{kind}] [{name}] is invalid. This name does not support extended ASCII characters."),
    )
}

/// `Error 1331: [Driver] [<equipment>] requires Equipment Address.` (`*_PDL_Lang.Enu` `1289`)
pub fn err_1331_requires_equipment_address(section: impl Into<String>, equipment: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        1331,
        section,
        format!("[Driver] [{equipment}] requires Equipment Address."),
    )
}

/// `Error 1392: [<panel>] [<object>] [Logging Group] When using logged variable values, assign the variable to a data logging group.`
pub fn err_1392_unlogged_variable(section: impl Into<String>, ctx1: &str, ctx2: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        1392,
        section,
        format!("[{ctx1}] [{ctx2}] [Logging Group] When using logged variable values, assign the variable to a data logging group."),
    )
}

/// `Error 1396: [<ctx1>] [<ctx2>] [<ctx3>] cannot be used by Bit Field integer variables.`
pub fn err_1396_bitfield_unsupported(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        1396,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] cannot be used by Bit Field integer variables."),
    )
}

/// `Error 1398: [<ctx1>] [<ctx2>] [<ctx3>] driver statistics cannot be used with Indirect Address.`
pub fn err_1398_driver_stats_indirect(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        1398,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] driver statistics cannot be used with Indirect Address."),
    )
}

/// `Error 1841: [Security] [Download] Download operation is not possible with current security settings. No user has permission to download.`
pub fn err_1841_no_download_user(section: impl Into<String>) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        1841,
        section,
        "[Security] [Download] Download operation is not possible with current security settings. No user has permission to download.",
    )
}

/// `Error 2003: [<ctx1>] [<ctx2>] [<ctx3>] doesn't follow naming convention.`
pub fn err_2003_naming_convention(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2003,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] doesn't follow naming convention."),
    )
}

/// `Error 2008: [<ctx1>] [<ctx2>] [<ctx3>] The optional drive path is not specified.  Please specify a path.`
pub fn err_2008_optional_drive(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2008,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] The optional drive path is not specified.  Please specify a path."),
    )
}

/// `Error 2010: [<ctx1>] [<ctx2>] [InitPanelID] invalid selection.`
pub fn err_2010_init_panel(section: impl Into<String>, ctx1: &str, ctx2: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2010,
        section,
        format!("[{ctx1}] [{ctx2}] [InitPanelID] invalid selection."),
    )
}

/// `Error 2010: [<ctx1>] [<ctx2>] [<ctx3>] invalid selection.`
pub fn err_2010_invalid_selection(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(Severity::Error, 2010, section, format!("[{ctx1}] [{ctx2}] [{ctx3}] invalid selection."))
}

/// `Error 2061: [<ctx1>] [<ctx2>] [<ctx3>] Time-Based features cannot be used when Time Management is disabled.`
pub fn err_2061_time_mgmt_disabled(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2061,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] Time-Based features cannot be used when Time Management is disabled."),
    )
}

/// `Error 2105: [Security] [Download] Download operation is not possible with current security settings. None of the security groups are allowed download access.`
pub fn err_2105_no_download_group(section: impl Into<String>) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2105,
        section,
        "[Security] [Download] Download operation is not possible with current security settings. None of the security groups are allowed download access.",
    )
}

/// `Error 2108: [Security][<panel>] The specified panel cannot be used as the logout panel because it has security applied to it.`
pub fn err_2108_logout_panel_secured(section: impl Into<String>, panel: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2108,
        section,
        format!("[Security][{panel}] The specified panel cannot be used as the logout panel because it has security applied to it."),
    )
}

/// `Warning 2111: [Target] [<target>] [<panel>] Panel is empty.`
pub fn warn_2111_empty_panel(section: impl Into<String>, target: &str, panel: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Warning,
        2111,
        section,
        format!("[Target] [{target}] [{panel}] Panel is empty."),
    )
}

/// `Error 2120: [<ctx1>] [<ctx2>] [<ctx3>] [Security] needs a password. You must have a password to log on to this security group.`
pub fn err_2120_needs_password(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2120,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] [Security] needs a password. You must have a password to log on to this security group."),
    )
}

/// `Error 2124: [<ctx1>] [<ctx2>] [<ctx3>] [Security] cannot use fingerprint authentication without a biometric switch driver installed.`
pub fn err_2124_no_biometric_driver(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2124,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] [Security] cannot use fingerprint authentication without a biometric switch driver installed."),
    )
}

/// `Error 2130: [<target>] [Security] invalid password strength. Increase the minimum password length, or reduce the minimum character properties.`
pub fn err_2130_password_strength(section: impl Into<String>, target: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2130,
        section,
        format!("[{target}] [Security] invalid password strength. Increase the minimum password length, or reduce the minimum character properties."),
    )
}

/// `Warning 2131: Enable Download Security to reduce unauthorized access to the target machine.`
pub fn warn_2131_download_security(section: impl Into<String>) -> RawDiagnostic {
    raw_diag(
        Severity::Warning,
        2131,
        section,
        "Enable Download Security to reduce unauthorized access to the target machine.",
    )
}

/// `Warning 2133: [Target] [<target>] [Allow Ethernet Download & Upload at Run Time] The security risk is elevated as the target machine allows Ethernet download and upload at run time. Disabling this setting is recommended.`
pub fn warn_2133_ethernet_runtime_download(section: impl Into<String>, target: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Warning,
        2133,
        section,
        format!(
            "[Target] [{target}] [Allow Ethernet Download & Upload at Run Time] The security risk is elevated as the target machine allows Ethernet download and upload at run time. Disabling this setting is recommended."
        ),
    )
}

/// `Error 2504: [<ctx1>] [<ctx2>] [<ctx3>] must contain a valid value.`
pub fn err_2504_invalid_value(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2504,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] must contain a valid value."),
    )
}

/// `Error 2505: [<ctx1>] [<ctx2>] [<ctx3>] is a duplicate of Row [<row>]. Each value must be unique.`
pub fn err_2505_duplicate_row(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str, row: usize) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2505,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] is a duplicate of Row [{row}]. Each value must be unique."),
    )
}

/// `Error 2511: Resource [<name>] has exceeded the maximum limit of <max>.`
pub fn err_2511_resource_limit(section: impl Into<String>, name: &str, max: usize) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2511,
        section,
        format!("Resource [{name}] has exceeded the maximum limit of {max}."),
    )
}

/// `Error 2630: [<ctx1>] [<ctx2>] [<ctx3>] Momentary actions cannot occur after a Delay action.`
pub fn err_2630_momentary_after_delay(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2630,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] Momentary actions cannot occur after a Delay action."),
    )
}

/// `Error 2709: [<ctx1>] [<ctx2>] [<ctx3>] text too long. Maximum length [<max>].`
pub fn err_2709_text_too_long(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str, max: usize) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2709,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] text too long. Maximum length [{max}]."),
    )
}

/// `Error 2841: [<ctx1>][<ctx2>][<ctx3>][<ctx4>] Target does not support Backlight Color control.`
pub fn err_2841_backlight_unsupported(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str, ctx4: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2841,
        section,
        format!("[{ctx1}][{ctx2}][{ctx3}][{ctx4}] Target does not support Backlight Color control."),
    )
}

/// `Error 2842: [<ctx1>][<ctx2>][<ctx3>][<ctx4>] The color ID is not supported.`
pub fn err_2842_color_id_unsupported(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str, ctx4: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        2842,
        section,
        format!("[{ctx1}][{ctx2}][{ctx3}][{ctx4}] The color ID is not supported."),
    )
}

/// `Error 4310: [<ctx1>] [<ctx2>] [<ctx3>] expression is invalid.`
pub fn err_4310_invalid_expr(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        4310,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] expression is invalid."),
    )
}

/// `Error 4311: [<ctx1>] [<ctx2>] [<ctx3>] requires a number only.`
pub fn err_4311_number_only(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        4311,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] requires a number only."),
    )
}

/// `Error 4313: [<ctx1>] [<ctx2>] [<ctx3>] syntax error before position [<pos>].`
pub fn err_4313_syntax_error(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str, pos: usize) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        4313,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] syntax error before position [{pos}]."),
    )
}

/// `Error 4317: [<ctx1>] [<ctx2>] [<ctx3>] requires a valid variable with the [Reference] property set to Disabled.`
pub fn err_4317_reference_disabled(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        4317,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] requires a valid variable with the [Reference] property set to Disabled."),
    )
}

/// `Error 4330: [<ctx1>] [<ctx2>] [<ctx3>] Invalid address.`
pub fn err_4330_invalid_address(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        4330,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] Invalid address."),
    )
}

/// `Error 4335: [<ctx1>] [<ctx2>] [<ctx3>] undefined variable before position [<pos>].`
pub fn err_4335_undefined_var(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str, pos: usize) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        4335,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] undefined variable before position [{pos}]."),
    )
}

/// `Error 4336: [<ctx1>] [<ctx2>] [<ctx3>] requires a valid variable.`
pub fn err_4336_requires_variable(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        4336,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] requires a valid variable."),
    )
}

/// `Error 4340: [<ctx1>] [<ctx2>] [<ctx3>] data type mismatch.`
pub fn err_4340_type_mismatch(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        4340,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] data type mismatch."),
    )
}

/// `Error 4351: [<ctx1>] [<ctx2>] [<ctx3>] Sharing property of remote variable used before position [<pos>] must be Read or Read/Write.`
pub fn err_4351_remote_sharing(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str, pos: usize) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        4351,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] Sharing property of remote variable used before position [{pos}] must be Read or Read/Write."),
    )
}

/// `Error 4401: [<ctx1>] [<ctx2>] [<ctx3>] block variable used before position [<pos>]. Block variables cannot be used in variable or expression fields.`
pub fn err_4401_block_variable(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str, pos: usize) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        4401,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] block variable used before position [{pos}]. Block variables cannot be used in variable or expression fields."),
    )
}

/// `Warning 4402: [<ctx1>] [<ctx2>] [<ctx3>] 32-bit unsigned variable used before position [<pos>]. Only the Numeric Display part can display a value of 32-bit unsigned range.`
pub fn warn_4402_udint_in_expr(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str, pos: usize) -> RawDiagnostic {
    raw_diag(
        Severity::Warning,
        4402,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] 32-bit unsigned variable used before position [{pos}]. Only the Numeric Display part can display a value of 32-bit unsigned range."),
    )
}

/// `Error 8060: [<ctx1>] [<ctx2>] [<ctx3>] invalid method name before position [<pos>].`
pub fn err_8060_invalid_method(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str, pos: usize) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        8060,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] invalid method name before position [{pos}]."),
    )
}

/// `Error 8061: [<ctx1>] [<ctx2>] [<ctx3>] invalid method parameter before position [<pos>].`
pub fn err_8061_invalid_method_param(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str, pos: usize) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        8061,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] invalid method parameter before position [{pos}]."),
    )
}

/// `Error 8065: [<ctx1>] [<ctx2>] [<ctx3>] invalid array index before position [<pos>].`
pub fn err_8065_invalid_array_index(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str, pos: usize) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        8065,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] invalid array index before position [{pos}]."),
    )
}

/// `Error 8080: [<ctx1>] [<ctx2>] [<ctx3>] attempt to divide by zero before position [<pos>].`
pub fn err_8080_div_by_zero(section: impl Into<String>, ctx1: &str, ctx2: &str, ctx3: &str, pos: usize) -> RawDiagnostic {
    raw_diag(
        Severity::Error,
        8080,
        section,
        format!("[{ctx1}] [{ctx2}] [{ctx3}] attempt to divide by zero before position [{pos}]."),
    )
}
