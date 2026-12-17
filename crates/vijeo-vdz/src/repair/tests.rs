use super::*;
use crate::{
    actions::{self, StoredAction, Trigger},
    panel_ops, screens,
    widgets::action::{Action, Op},
};
use serde_json::json;
use std::path::Path;

fn seed() -> Cfb {
    swx::open_vdz(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap()
}

fn request() -> VdzRepairRequest {
    serde_json::from_value(json!({"path":"sample.vdz"})).unwrap()
}

#[test]
fn repair_counters_only_raise_proven_usage() {
    let mut c = seed();
    let item=serde_json::from_value(json!({"name":"Run","x":10,"y":10,"width":100,"height":40,"create":{"type":"switch","label":"GO","on_touch":[{"op":"change_panel","panel":"Panel1"}]}})).unwrap();
    panel_ops::insert_panel_offline(&mut c, 0, None, "Panel1", &[item], None, false).unwrap();
    let dir = screens::list_screens(&mut c, 0, false)[0].dir.clone();
    let wo = format!("{dir}/WindowObject");
    let style = format!("{}/NativePartStorage/NativePartStream", panel_ops::comp_dir_of(&dir));
    let mut panel = swx::stream(&mut c, &wo).unwrap();
    let (at, old) = screens::panel_object_counter(&panel).unwrap();
    assert!(old > 0);
    let mut parts = swx::stream(&mut c, &style).unwrap();
    panel[at..at + 4].fill(0);
    parts[8..12].fill(0);
    swx::write_stream(&mut c, &wo, &panel).unwrap();
    swx::write_stream(&mut c, &style, &parts).unwrap();
    let report = plan(&mut c, None, &request()).unwrap();
    assert!(report.changes.iter().any(|e| e.kind == "panel_counter"), "{report:?}");
    assert!(report.changes.iter().any(|e| e.kind == "style_counter"));
    assert!(plan(&mut c, None, &request()).unwrap().changes.is_empty());
    parts[8..12].copy_from_slice(&50u32.to_le_bytes());
    swx::write_stream(&mut c, &style, &parts).unwrap();
    assert!(plan(&mut c, None, &request()).unwrap().changes.is_empty());
    assert_eq!(swx::stream(&mut c, &style).unwrap(), parts);
    c.remove_stream(&style).unwrap();
    let report = plan(&mut c, None, &request()).unwrap();
    assert!(report.review.iter().any(|r| r.kind == "native_style"));
    assert!(!c.exists(&style));
}

#[test]
fn repair_explicit_panels_preserve_other_events() {
    let mut c = seed();
    let first = screens::list_screens(&mut c, 0, false).remove(0);
    let popup = screens::create_popup_window(&mut c, 0, "Details").unwrap();
    let action = |id, event: &str, op| StoredAction {
        index: id,
        trigger_id: id as u16,
        publish_to: 1,
        trigger: Trigger::Event { event: event.into() },
        interlock: None,
        description: None,
        operations: vec![Action::new(op, 1)],
        interlock_expr: None,
        trigger_expr: None,
        description_null: true,
        description_raw: None,
        group_name_null: false,
    };
    let rows = [
        action(1, "OnOpen", Op::Script { source: "int x = 1;".into(), compiled: "int x = 1;".into() }),
        action(2, "OnClose", Op::PopupOpenCentered("P10099".into())),
    ];
    let storage = format!("{}/ActionsManagerStorage", first.dir);
    c.create_storage_all(&storage).unwrap();
    let path = format!("{storage}/ActionsManagerStream");
    let original = actions::write_stream(&rows, 2).unwrap();
    swx::write_stream(&mut c, &path, &original).unwrap();
    let copy = screens::clone_panel(&mut c, 0, &first.name, "Clone27", None, false).unwrap();
    let audit = plan(&mut c, None, &request()).unwrap();
    assert!(audit.review.iter().any(|r| r.kind == "shared_on_open"));
    assert!(audit.review.iter().any(|r| r.kind == "popup"), "{audit:?}");
    let req=serde_json::from_value(json!({"path":"demo.vdz","target":"Target1","panels":[{"panel_id":copy.id,"popup_map":{"10099":popup.id},"remove_on_open_scripts":true}]})).unwrap();
    let result = plan(&mut c, None, &req).unwrap();
    assert!(result.changes.iter().any(|e| e.kind == "panel_actions"));
    assert_eq!(swx::stream(&mut c, &path).unwrap(), original);
    let raw = swx::stream(&mut c, &format!("{}/ActionsManagerStorage/ActionsManagerStream", copy.storage_dir)).unwrap();
    let (_, actions) = actions::parse_stream_with_header(&raw).unwrap();
    assert_eq!(actions.len(), 1);
    assert!(matches!(&actions[0].operations[0].op,Op::PopupOpenCentered(s) if s==&format!("P{}",popup.id)));
}

#[test]
fn repair_rejects_ambiguous_or_incomplete_requests() {
    let mut c = seed();
    for value in [
        json!({"path":"x","target":"Missing"}),
        json!({"path":"x","scaling":{"Missing":[0,10,0,1]}}),
        json!({"path":"x","target":"Target1","scaling":{"Missing":[0,10,0,1]}}),
        json!({"path":"x","target":"Target1","eth2":{"ip_address":"192.168.0.10"}}),
        json!({"path":"x","target":"Target1","panels":[{"panel_id":1,"popup_map":{"10001":10002}}]}),
    ] {
        assert!(plan(&mut c, None, &serde_json::from_value(value).unwrap()).is_err());
    }
    assert!(serde_json::from_value::<VdzRepairRequest>(json!({"path":"x","dryrun":false})).is_err());
}

#[test]
fn repair_corpus_is_stable_after_one_pass() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus");
    for name in ["McpAlarmas.vdz", "McpCarpetas.vdz", "McpDosTargets.vdz"] {
        let path = root.join(name);
        if !path.is_file() {
            continue;
        }
        let mut c = swx::open_vdz(&path).unwrap();
        let req = request();
        let first = plan(&mut c, None, &req).unwrap();
        assert_eq!(first.targets.len(), if name == "McpDosTargets.vdz" { 2 } else { 1 });
        if first.targets.len() == 2 {
            let selected = VdzRepairRequest { target: Some(first.targets[1].clone()), ..request() };
            let scoped = plan(&mut c, None, &selected).unwrap();
            assert_eq!(scoped.targets, first.targets[1..]);
        }
        let mut reopened = cfb::CompoundFile::open(std::io::Cursor::new(swx::into_bytes(c).unwrap())).unwrap();
        assert!(plan(&mut reopened, None, &req).unwrap().changes.is_empty());
    }
}

#[test]
fn repair_eth2_uses_confirmed_values_only() {
    let mut c = seed();
    let mut t = swx::read_targets(&mut c, None).remove(0);
    t.model = Some("Model_HMIG3U".into());
    let cat=Catalog::from_xml("<TargetList/>",&[("GTU".into(),r#"<ModelList><Model><Identity><InternalName>Model_HMIG3U</InternalName><Name>HMIG3U</Name></Identity><Ethernet><DualEthernetSupported>true</DualEthernetSupported></Ethernet></Model></ModelList>"#.into())]).unwrap();
    let path = format!("/Targets/{}/PrimaryTarget/Document", t.storage);
    let mut doc = swx::stream(&mut c, &path).unwrap();
    let at = swx::parse_target_doc_layout(&doc).unwrap().eth2_dhcp_enabled_at.unwrap();
    let old = swx::preceding_eth2_address(&doc).unwrap();
    let previous = swx::read_eth2(&mut c, &t.storage).unwrap();
    let entry = |v: &str| {
        let mut b = vec![0xff, 0xfe, 0xff, v.len() as u8];
        b.extend(v.encode_utf16().flat_map(u16::to_le_bytes));
        b
    };
    let start =
        at - [&old, &previous.ip_address, &previous.subnet_mask, &previous.default_gateway].iter().map(|s| entry(s).len()).sum::<usize>();
    doc.splice(start..start + entry(&old).len(), entry("192.168.5.7"));
    swx::write_stream(&mut c, &path, &doc).unwrap();
    let mut report = VdzRepairReport::default();
    let mut out = Findings { target: &t.name, report: &mut report };
    let mut req = request();
    ethernet(&mut c, &t, Some(&cat), &req, &mut out).unwrap();
    assert!(out.report.review.iter().any(|x| x.kind == "legacy_eth2_slot"));
    assert_eq!(swx::stream(&mut c, &path).unwrap(), doc);
    req.eth2 = Some(
        serde_json::from_value(json!({"ip_address":"10.20.30.40","subnet_mask":"255.255.255.0","default_gateway":"10.20.30.1"})).unwrap(),
    );
    ethernet(&mut c, &t, Some(&cat), &req, &mut out).unwrap();
    assert_eq!(swx::read_eth2(&mut c, &t.storage).unwrap().ip_address, "10.20.30.40");
    assert_eq!(swx::preceding_eth2_address(&swx::stream(&mut c, &path).unwrap()).unwrap(), "192.168.5.7");
}

#[test]
fn repair_real_equipment_link_keeps_nameserver_intact() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
    if !path.is_file() {
        return;
    }
    let mut c = swx::open_vdz(&path).unwrap();
    let t = swx::read_targets(&mut c, None).remove(0);
    let mut db = validator::validated_services(&mut c).unwrap();
    let before = db.ns.clone();
    let streams =
        vdz::target_streams_matching(&mut c, 0, |s| s.ends_with("DeviceList") || s.ends_with("ProtocolList")).into_iter().collect();
    let (internal, equip) =
        swx::single_scan_equipment(&streams).into_iter().find(|(i, e)| i != e && db.groups["scan"].values().any(|g| g == e)).unwrap();
    assert!(swx::scan_group_ns_id(&mut c, &t.storage, &internal).is_some());
    assert!(db.rename_scan_group(&equip, &internal).unwrap());
    swx::write_stream(&mut c, "/Services/TagDatabase", &db.b).unwrap();
    let result = plan(&mut c, None, &request()).unwrap();
    assert!(result.changes.iter().any(|r| r.kind == "equipment_label" && r.location == internal), "{result:?}");
    let db = validator::validated_services(&mut c).unwrap();
    assert_eq!(before, db.ns);
    assert!(db.groups["scan"].values().any(|g| g == &equip));
}

#[test]
fn repair_regression_guard_compares_error_identity_and_multiplicity() {
    let error = vdz_validate::ValidationDiagnostic {
        severity: DiagnosticSeverity::Error,
        code: Some(2010),
        target: "Target1".into(),
        rule: "dangling_panel_ref".into(),
        location: "Panel1".into(),
        message: "Missing popup".into(),
        hint: None,
    };
    let before = ValidationReport {
        valid: false,
        errors: 1,
        warnings: 0,
        info: 0,
        targets_checked: vec!["Target1".into()],
        diagnostics: vec![error.clone()],
        notes: vec![],
    };
    let mut after = before.clone();
    assert!(check_regressions(&before, &after).is_ok());
    after.diagnostics[0].location = "Panel2".into();
    assert!(check_regressions(&before, &after).is_err());
    after = before.clone();
    after.diagnostics.push(error);
    after.errors += 1;
    assert!(check_regressions(&before, &after).is_err());
}
