//! Offline parity tests and differential oracle for Designer diagnostics (character-for-character errors + warnings)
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

type ParityCase = (PathBuf, i32, i32, &'static [(u32, usize)]);
fn parity_cases() -> [ParityCase; 4] {
    [
        (corpus_vdz("McpAlarmas.vdz"), 0, 3, &[(99081, 1)][..]),
        (corpus_vdz("McpCarpetas.vdz"), 2, 3, &[
            (99066, 6), (99070, 1), (99080, 1), (99083, 1), (99090, 10),
            (99115, 1), (99122, 1), (99132, 1), (99171, 1), (99215, 1),
        ][..]),
        (corpus_vdz("McpDosTargets.vdz"), 0, 6, &[][..]),
        // Offline-only regression. Missing style registrations prevent Designer
        // from saving these panels reliably. Do not use this demo as a live oracle.
        (demo_vdz(), 13, 7, &[(2106, 2), (2107, 1), (99081, 1), (99083, 3), (99215, 1)][..]),
    ]
}

#[test]
fn offline_validator_corpus_fast_and_feedback_parseable() {
    // Track added reliability findings separately from the previous Designer/editor counts.
    for (path, exp_e, baseline_warnings, added) in parity_cases() {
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
        let mut exp_w = baseline_warnings;
        for &(code, expected) in added {
            let count = res.messages.iter().filter(|m| m.code == Some(code) && m.severity == MessageSeverity::Warning).count();
            assert_eq!(count, expected, "warning {code} in {}", path.display());
            exp_w += expected as i32;
        }
        assert_eq!(
            (res.errors, res.warnings),
            (exp_e, exp_w),
            "unexpected counts in {}: {:?}",
            path.display(),
            res.output
        );
        if path == demo_vdz() {
            let count = |code, severity| res.messages.iter().filter(|m| m.code == Some(code) && m.severity == severity).count();
            assert_eq!(count(99015, MessageSeverity::Error), 13);
            assert_eq!(count(99013, MessageSeverity::Warning), 3);
            assert_eq!(count(99005, MessageSeverity::Warning), 1);
            for code in [1125, 2131, 2111] {
                assert_eq!(count(code, MessageSeverity::Warning), 1);
            }
        }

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

    // Download and Web Gate protection are independent of target authentication.
    let security = vijeo_core::SecurityReport {
        enabled: true,
        key_encrypted: String::new(),
        groups: vec![
            vijeo_core::SecurityGroup { name: "Viewer".into(), level: 1, raw_flags: [0; 8] },
            vijeo_core::SecurityGroup { name: "Tech".into(), level: 2, raw_flags: [0, 0, 0, 0, 1, 0, 0, 0] },
        ],
        users: vec![],
        config: None,
        password_policy: None,
    };
    let flags = vijeo_vdz::subsystems::SecurityTargetFlags {
        secured_object_display: "normal".into(),
        webgate_security: false,
        data_manager_security: "deny_access".into(),
        download_security: false,
        usb_media_install: false,
    };
    let check = |flags: Option<&vijeo_vdz::subsystems::SecurityTargetFlags>| {
        let mut found = vec![];
        subsystems::validate_subsystems_with_flags(&t_valid_ip, Some(&security), flags, None, None, None, &mut found);
        found.into_iter().map(|d| d.code).collect::<Vec<_>>()
    };
    assert_eq!(check(None), [2131]);
    assert_eq!(check(Some(&flags)), [2106, 2131, 2107]);
    let protected = vijeo_vdz::subsystems::SecurityTargetFlags { webgate_security: true, download_security: true, ..flags };
    assert!(check(Some(&protected)).is_empty());
    let mut transfer = vec![];
    target::validate_target(&t_valid_ip, &[1], false, None, 0, Some(&security), &mut transfer);
    assert!(transfer.iter().any(|d| d.code == 2133));

    // 4. Round-trip through render_build_result + feedback::parse
    let res = validator::render_build_result(true, &["HMI1".to_owned()], &diags, 1, vec![]);
    let parsed = feedback::parse(&res.output);
    assert_eq!(parsed.messages, res.messages);
}

#[test]
fn hmi_validator_native_action_opcode_parity_regression() {
    use vijeo_backend_vd63::actions::{self, ActionTriggerSpec, NativeActionEditOp, NativeOperation};
    use vijeo_backend_vd63::validator::rules::hmi::{preflight_stored_action, HmiCapabilities};
    use vijeo_backend_vd63::widgets::action::{Action, Op, ACTION_VERSION};

    let path = corpus_vdz("McpCarpetas.vdz");
    if !path.is_file() {
        return;
    }
    let mut cfb = vijeo_backend_vd63::swx::open_vdz(&path).unwrap();
    let tagdb_b = vijeo_backend_vd63::swx::stream(&mut cfb, "/Services/TagDatabase").unwrap();
    let ns_b = vijeo_backend_vd63::swx::stream(&mut cfb, "/Services/NameServer").unwrap();
    let mut db = vijeo_backend_vd63::tagdb::TagDb::parse(tagdb_b, ns_b).unwrap();
    db.select(0).unwrap();

    // Create a baseline StoredAction via public edit_native_actions_offline, then read it back via parse_stream.
    actions::edit_native_actions_offline(
        &mut cfb,
        0,
        &[NativeActionEditOp::AddGlobal {
            trigger: ActionTriggerSpec::Event { event: "OnStartup".into() },
            interlock: None,
            description: Some("OpcodeParityTest".into()),
            operations: vec![
                NativeOperation::SetSystemLanguage { language: "English".into() },
                NativeOperation::Logout,
            ],
        }],
        None,
        false,
    )
    .unwrap();
    let all = vijeo_backend_vd63::swx::all_streams(&mut cfb);
    let stream_bytes = all
        .iter()
        .find(|(p, _)| p.replace('\\', "/").ends_with("/ActionsManagerStorage/ActionsManagerStream"))
        .map(|(_, b)| b.as_slice())
        .expect("ActionsManagerStream");
    let template = actions::parse_stream(stream_bytes)
        .unwrap()
        .into_iter()
        .find(|a| a.description.as_deref() == Some("OpcodeParityTest"))
        .expect("OpcodeParityTest action");

    let make = |ops: Vec<Op>| {
        let mut a = template.clone();
        a.operations = ops
            .into_iter()
            .map(|op| Action { version: ACTION_VERSION, reserved: 0, op, internal_id: 1 })
            .collect();
        a
    };

    let caps_strict = HmiCapabilities {
        supports_backlight_color: false,
        supports_sound: false,
        supports_video: false,
        has_forms: false,
        ..Default::default()
    };

    // 0x46/0x47 (SetLanguage / SetSystemLanguage) must NOT trigger Sound Error 2099.
    let lang_act = make(vec![
        Op::Other { kind: 0x46, exprs: vec![], strings: vec!["1:".into()] },
        Op::Other { kind: 0x47, exprs: vec![], strings: vec!["0: English".into()] },
    ]);
    assert!(preflight_stored_action("Actions", &lang_act, &db, &caps_strict).is_ok());

    // 0x3C/0x3D/0x3E (Sound) must trigger Error 2099 when supports_sound=false (NOT Form Error 2010).
    let sound_act = make(vec![Op::Other { kind: 0x3C, exprs: vec![], strings: vec!["beep.wav".into()] }]);
    let err_sound = preflight_stored_action("Actions", &sound_act, &db, &caps_strict).unwrap_err();
    assert!(err_sound.contains("Error 2099"), "expected Error 2099, got: {err_sound}");

    // 0xEB/0xEC (Form) must trigger Error 2010 when has_forms=false (NOT Copy Data Error 2008).
    let form_act = make(vec![Op::Other { kind: 0xEB, exprs: vec![], strings: vec!["Form1".into()] }]);
    let err_form = preflight_stored_action("Actions", &form_act, &db, &caps_strict).unwrap_err();
    assert!(err_form.contains("Error 2010"), "expected Error 2010, got: {err_form}");

    // 0xE0/0xF3 (Copy Data) with empty path triggers Error 2008 (and 0xF3 does NOT trigger Backlight Error 2841).
    let copy_act = make(vec![Op::Other { kind: 0xF3, exprs: vec![], strings: vec!["".into()] }]);
    let err_copy = preflight_stored_action("Actions", &copy_act, &db, &caps_strict).unwrap_err();
    assert!(err_copy.contains("Error 2008") && !err_copy.contains("Error 2841"), "got: {err_copy}");

    // 0xC8 (Video) triggers Error 2603 when supports_video=false; 0xDC (Browser) does NOT.
    let video_act = make(vec![Op::Other { kind: 0xC8, exprs: vec![], strings: vec![] }]);
    let err_vid = preflight_stored_action("Actions", &video_act, &db, &caps_strict).unwrap_err();
    assert!(err_vid.contains("Error 2603"), "expected Error 2603, got: {err_vid}");
    let browser_act = make(vec![Op::Other { kind: 0xDC, exprs: vec![], strings: vec![] }]);
    assert!(preflight_stored_action("Actions", &browser_act, &db, &caps_strict).is_ok());

    // 0x55 (Logout) is NOT Delay (does not trigger Error 2630); 0x64 (Delay) IS Delay.
    let logout_act = make(vec![
        Op::Other { kind: 0x55, exprs: vec![], strings: vec![] },
        Op::BitMomentaryOn(vijeo_backend_vd63::widgets::expr::Expr::bit_dest("xRTCSyncDone")),
    ]);
    assert!(preflight_stored_action("Actions", &logout_act, &db, &HmiCapabilities::default()).is_ok());
}

/// differential oracle for Designer diagnostics (errors + warnings, codes, severities, contexts, and exact text)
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

    for (path, _, _, added) in parity_cases().into_iter().take(3) {
        let offline = backend.offline_analysis().unwrap().validate_offline(&path, None).unwrap();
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

        // Subtract only the exact, independently tested MCP warnings for this fixture.
        let mut off_msgs: Vec<_> = offline.messages.iter().map(msg_key).collect();
        let mut warnings = offline.warnings;
        for &(code, expected) in added {
            let before = off_msgs.len();
            off_msgs.retain(|m| !(m.0 == 1 && m.1 == Some(code)));
            assert_eq!(before - off_msgs.len(), expected, "MCP warning {code} on {}", path.display());
            warnings -= expected as i32;
        }
        assert_eq!(
            (offline.errors, warnings),
            (live.errors, live.warnings),
            "(errors, warnings) count differs on {}",
            path.display()
        );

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
