//! Offline parity tests and 100% differential oracle (character-for-character errors + warnings)
//! against `Vijeo-Frame.exe` (`build_file`).

use std::collections::HashMap;
use std::path::PathBuf;

use vijeo_backend_vd63::{feedback, validator};
use vijeo_core::{
    BackendConfig, BackendFactory, BuildMessage, IoDriverConfig, IoEquipmentConfig, MessageSeverity, Support,
    TargetConfig, TargetDownload,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf()
}

fn corpus_vdz(name: &str) -> PathBuf {
    repo_root().join("docs/reference/vd-6.3/corpus").join(name)
}

fn demo_vdz() -> PathBuf {
    repo_root().join("print/demo_planta/PlantaDemo.vdz")
}

/// Normalizes a `BuildMessage` into a sortable tuple `(severity, code, context, text)` to compare
/// exact character-for-character parity regardless of target iteration order.
fn msg_key(m: &BuildMessage) -> (u8, Option<u32>, Option<String>, String) {
    let sev = match m.severity {
        MessageSeverity::Error => 0,
        MessageSeverity::Warning => 1,
    };
    (sev, m.code, m.context.clone(), m.text.clone())
}

#[test]
fn offline_validator_corpus_fast_and_feedback_parseable() {
    let cases = [
        (corpus_vdz("McpAlarmas.vdz"), 0, 3),
        (corpus_vdz("McpCarpetas.vdz"), 2, 3),
        (corpus_vdz("McpDosTargets.vdz"), 0, 6),
        (demo_vdz(), 0, 3),
    ];

    for (path, exp_e, exp_w) in cases {
        if !path.is_file() {
            continue;
        }
        let res = validator::validate_vdz_offline(&path, None, None)
            .unwrap_or_else(|e| panic!("validate_vdz_offline failed on {}: {e}", path.display()));

        assert!(
            res.duration_ms < 2_000,
            "{} took {} ms (expected <2s)",
            path.display(),
            res.duration_ms
        );
        assert_eq!(
            (res.errors, res.warnings),
            (exp_e, exp_w),
            "unexpected counts in {}: {:?}",
            path.display(),
            res.output
        );

        // Generated output must be 100% parseable by the real Feedback Zone parser.
        let parsed = feedback::parse(&res.output);
        assert_eq!(
            parsed.messages, res.messages,
            "mismatch between BuildResult.messages and feedback::parse(&output) in {}",
            path.display()
        );

        let sum = feedback::summary(&res.output)
            .unwrap_or_else(|| panic!("feedback::summary returned None on {}: {:?}", path.display(), res.output));
        assert_eq!(sum.errors, res.errors, "error count in {}", path.display());
        assert_eq!(sum.warnings, res.warnings, "warning count in {}", path.display());

        let msg_errors = res.messages.iter().filter(|m| m.severity == MessageSeverity::Error).count() as i32;
        let msg_warnings = res.messages.iter().filter(|m| m.severity == MessageSeverity::Warning).count() as i32;
        assert_eq!(msg_errors, res.errors);
        assert_eq!(msg_warnings, res.warnings);
    }
}

#[test]
fn offline_validator_filters_single_target() {
    let path = corpus_vdz("McpDosTargets.vdz");
    if !path.is_file() {
        return;
    }
    let all = validator::validate_vdz_offline(&path, None, None).unwrap();
    assert!(all.output.iter().any(|l| l.contains("Validating All")), "{:?}", all.output);

    let first_target = all
        .output
        .iter()
        .find_map(|l| l.strip_prefix("Target - "))
        .expect("must have at least one Target - <T> section")
        .to_owned();

    let single = validator::validate_vdz_offline(&path, None, Some(&first_target)).unwrap();
    assert!(
        single.output.iter().any(|l| l == "--------------------------------- Validating ---------------------------------"),
        "{:?}",
        single.output
    );
    let target_headers: Vec<&String> = single.output.iter().filter(|l| l.starts_with("Target - ")).collect();
    assert_eq!(target_headers, vec![&format!("Target - {first_target}")]);
}

#[test]
fn synthetic_expression_and_rule_parity_regression() {
    use validator::catalog::{RawDiagnostic, Severity};
    use validator::expr::{validate_expression, ExprType, VarInfo};
    use validator::rules::{io, subsystems, target};

    // 1. ExprMgr expressions: 4335 (undefined), 4340 (type mismatch), 8080 (div/0), 8061 (.X(99))
    let mut vars = HashMap::new();
    vars.insert(
        "MotorSpeed".to_owned(),
        VarInfo { name: "MotorSpeed".to_owned(), data_type: ExprType::Int, array_len: None, is_read_only: false, bit_width: 16 },
    );
    vars.insert(
        "Label".to_owned(),
        VarInfo { name: "Label".to_owned(), data_type: ExprType::String, array_len: None, is_read_only: false, bit_width: 0 },
    );

    let e4335 = validate_expression("NoExiste + 1", Some(ExprType::Int), &vars);
    assert!(e4335.iter().any(|e| e.code == 4335), "expected 4335: {e4335:?}");

    let e4340 = validate_expression("Label", Some(ExprType::Int), &vars);
    assert!(e4340.iter().any(|e| e.code == 4340), "expected 4340: {e4340:?}");

    let e8080 = validate_expression("MotorSpeed / 0", Some(ExprType::Int), &vars);
    assert!(e8080.iter().any(|e| e.code == 8080), "expected 8080: {e8080:?}");

    let e8061 = validate_expression("MotorSpeed.X(99)", Some(ExprType::Bool), &vars);
    assert!(e8061.iter().any(|e| e.code == 8061), "expected 8061: {e8061:?}");

    // 2. Invalid target IP (Error 1125) + empty IP (Warning 1125) + Runtime Ethernet Download (Warning 2133)
    let make_target = |ip: Option<&str>| TargetConfig {
        name: "HMI1".to_owned(),
        storage: "Target 1".to_owned(),
        family: Some("Target_HMIGTO".to_owned()),
        description: None,
        model: Some("Model_HMIGTO6310".to_owned()),
        hmi_type: None,
        resolution: None,
        download: TargetDownload {
            ip_address: ip.map(str::to_owned),
            subnet_mask: Some("255.255.255.0".to_owned()),
            ..Default::default()
        },
        splash_file: None,
        startup: None,
        extended: None,
        secondary: None,
        other_values: vec![],
        drivers: vec![IoDriverConfig {
            name: "ModbusTCP01".to_owned(),
            manufacturer: Some("Schneider Electric".to_owned()),
            driver_id: Some("Schneider_Modbus_PDL_TCP".to_owned()),
            storage: "Driver1".to_owned(),
            settings: Default::default(),
            equipment: vec![IoEquipmentConfig {
                name: "PLC_NoIP".to_owned(),
                protocol_id: Some("Schneider_Modbus_PCL_TCP".to_owned()),
                storage: "Equipment1".to_owned(),
                address: Some("0.0.0.0".to_owned()),
                ip_address: Some("0.0.0.0".to_owned()),
                port: Some(502),
                unit_id: None,
                scan_groups: vec![],
                scan_group_details: vec![],
            }],
        }],
    };

    let mut diags: Vec<RawDiagnostic> = Vec::new();
    let t_bad_ip = make_target(Some("999.1.2.3"));
    target::validate_target(&t_bad_ip, &[], false, None, 0, None, &mut diags);
    assert!(diags.iter().any(|d| d.severity == Severity::Error && d.code == 1125), "expected Error 1125: {diags:?}");

    diags.clear();
    let t_empty_ip = make_target(Some("0.0.0.0"));
    target::validate_target(&t_empty_ip, &[1], false, None, 0, None, &mut diags);
    assert!(diags.iter().any(|d| d.severity == Severity::Warning && d.code == 1125), "expected Warning 1125: {diags:?}");

    diags.clear();
    let t_valid_ip = make_target(Some("192.168.1.10"));
    target::validate_target(&t_valid_ip, &[1], false, None, 0, None, &mut diags);
    assert!(diags.iter().any(|d| d.severity == Severity::Warning && d.code == 2133), "expected Warning 2133: {diags:?}");

    // 3. I/O equipment without IP (1331) + Download Security disabled (Warning 2131)
    io::validate_io(&t_valid_ip, &mut diags);
    assert!(diags.iter().any(|d| d.code == 1331), "expected 1331: {diags:?}");

    subsystems::validate_subsystems(&t_valid_ip, None, None, None, None, &mut diags);
    assert!(diags.iter().any(|d| d.severity == Severity::Warning && d.code == 2131), "expected Warning 2131: {diags:?}");

    // 4. Round-trip through render_build_result + feedback::parse
    let res = validator::render_build_result(true, &["HMI1".to_owned()], &diags, 1, vec![]);
    let parsed = feedback::parse(&res.output);
    assert_eq!(parsed.messages, res.messages);
}

/// 100% differential oracle (errors + warnings, codes, severities, contexts, and exact text)
/// against real `Vijeo-Frame.exe` (`cargo test -p vijeo-backend-vd63 --test parity_oracle -- --ignored --nocapture`).
#[test]
#[ignore]
fn live_differential_parity_against_vijeo_build() {
    let inst = vijeo_ui::discover_installations()
        .into_iter()
        .find(|i| vijeo_backend_vd63::Vd63Factory.supports(i) == Support::Exact)
        .expect("Vijeo-Designer 6.3 installation not found");
    let backend = vijeo_backend_vd63::Vd63Factory
        .create(&inst, Support::Exact, &BackendConfig::default())
        .expect("failed to create Vd63Backend");

    for path in [corpus_vdz("McpAlarmas.vdz"), corpus_vdz("McpCarpetas.vdz"), corpus_vdz("McpDosTargets.vdz")] {
        let offline = backend.config().unwrap().validate_offline(&path, None).unwrap();
        let live = backend.build().unwrap().build_file(&path, None).unwrap();

        eprintln!(
            "=== {} ===\n  offline: {}E {}W ({}ms)\n  live:    {}E {}W ({}ms)",
            path.file_name().unwrap().to_string_lossy(),
            offline.errors,
            offline.warnings,
            offline.duration_ms,
            live.errors,
            live.warnings,
            live.duration_ms,
        );

        assert_eq!(
            (offline.errors, offline.warnings),
            (live.errors, live.warnings),
            "(errors, warnings) count differs on {}",
            path.display()
        );

        let mut off_msgs: Vec<_> = offline.messages.iter().map(msg_key).collect();
        let mut live_msgs: Vec<_> = live.messages.iter().map(msg_key).collect();
        off_msgs.sort();
        live_msgs.sort();
        assert_eq!(
            off_msgs, live_msgs,
            "messages (severity, code, context, text) differ on {}",
            path.display()
        );
    }
}
