//! Tests against the real installation.
//! - `real_catalog_*`: read `TargetInfo` only (do not launch Vijeo); skipped if 6.3 is not installed.
//! - `live_*` (feature `live-vijeo`): launch Vijeo on copies in the temp directory.

use vijeo_backend_vd63::catalog::Catalog;
use vijeo_core::{BackendFactory, ModelFilter, Support};

fn installation() -> Option<vijeo_core::Installation> {
    vijeo_ui::discover_installations().into_iter().find(|i| vijeo_backend_vd63::Vd63Factory.supports(i) == Support::Exact)
}

#[test]
fn real_catalog_matches_live_validation() {
    let Some(inst) = installation() else {
        eprintln!("Vijeo 6.3 not found: skipping");
        return;
    };
    let cat = Catalog::load(&inst.frame_dir).unwrap();
    let creatable = cat.filter(&ModelFilter { creatable: Some(true), ..Default::default() });
    // docs/reference/vd-6.3/models.json: 29 creatable via COM (live validation), which are the ones with
    // a <SoMachine> block. The wizard does not require that block.
    let somachine: Vec<_> = creatable.iter().filter(|m| m.somachine).map(|m| &m.internal_name).collect();
    // 6.3.1 adds the Harmony P6 Atom target to the 6.3.0 catalog.
    let has_atom = inst.product_version.patch == 1;
    assert_eq!(somachine.iter().any(|id| id.as_str() == "TARGET_HMI_P6_ATOM"), has_atom);
    assert_eq!(somachine.len(), 29 + usize::from(has_atom), "{somachine:?}");
    assert!(cat.models.iter().any(|m| m.internal_name == "Model_HMIS5T" && m.creatable));
    assert!(cat.models.iter().any(|m| m.internal_name == "Model_HMIG5U" && m.creatable && !m.somachine));
    // Only these have ETH2; target_config_set does not touch their network even when it shares the download IP.
    let mut dual: Vec<_> = cat.models.iter().filter(|m| m.dual_ethernet).map(|m| m.internal_name.as_str()).collect();
    dual.sort();
    assert_eq!(dual, ["Model_HMIG2U", "Model_HMIG3U", "Model_HMIG3X"]);
}

const EXAMPLES: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples";

/// Reads drivers and properties from the Machine Expert Basic examples without launching Vijeo.
#[test]
fn real_sample_config() {
    let modbus = std::path::Path::new(EXAMPLES).join("Compact_Modbus SL_M221_Book.vdz");
    if !modbus.is_file() {
        eprintln!("Machine Expert Basic examples not found: skipping");
        return;
    }
    let mut cfb = vijeo_backend_vd63::swx::open_vdz(&modbus).unwrap();
    let ts = vijeo_backend_vd63::swx::read_targets(&mut cfb, None);
    assert_eq!(ts.len(), 1);
    let t = &ts[0];
    assert_eq!(t.name, "HMISTO531_532");
    assert_eq!(t.model.as_deref(), Some("Model_HMISTO531_532"));
    assert_eq!(t.download.ip_address.as_deref(), Some("172.20.10.168"));
    assert_eq!(t.download.subnet_mask.as_deref(), Some("255.255.0.0"));
    assert_eq!(t.download.baud_rate, Some(9600));
    assert_eq!(t.drivers.len(), 1);
    let d = &t.drivers[0];
    assert_eq!((d.name.as_str(), d.driver_id.as_deref()), ("ModbusTCP", Some("Schneider_Modbus_PDL_TCP")));
    assert_eq!(d.settings.get("TimeoutPeriod").map(String::as_str), Some("3000"));
    assert_eq!(d.equipment.len(), 1);
    let e = &d.equipment[0];
    assert_eq!(e.name, "M221_Controller");
    assert_eq!((e.ip_address.as_deref(), e.port, e.unit_id), (Some("172.20.10.167"), Some(502), Some(255)));
    assert_eq!(e.scan_groups, ["ScanGroup1"]);

    // The target lives in "Target 2" (1 was deleted) and I/O in "Component 4". It brings a SoMachine
    // network with an address from SoMachine: part of the project, not the one added by COM validation.
    let hw = std::path::Path::new(EXAMPLES).join("Compact_Hardwired_M221.vdz");
    let mut cfb = vijeo_backend_vd63::swx::open_vdz(&hw).unwrap();
    let ts = vijeo_backend_vd63::swx::read_targets(&mut cfb, None);
    assert_eq!((ts.len(), ts[0].storage.as_str()), (1, "Target 2"));
    let som = ts[0].drivers.iter().find(|d| d.driver_id.as_deref() == Some("Schneider_PDL_OMS_Gateway3")).expect("SoMachine network");
    assert_eq!(som.name, "SoMachineNetwork01");
    assert_eq!(som.equipment[0].ip_address.as_deref(), Some("127.0.0.1"));
    assert!(ts[0].model.as_deref().is_some_and(|m| m.starts_with("Model_")));
}

#[cfg(feature = "live-vijeo")]
mod live {
    use super::*;
    use std::path::PathBuf;
    use vijeo_core::{BackendConfig, ModelSelector};

    fn sample() -> Option<PathBuf> {
        let p = PathBuf::from(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz");
        p.is_file().then_some(p)
    }

    fn work_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join("vijeo-mcp-live").join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn modbus() -> Option<PathBuf> {
        let p = std::path::Path::new(EXAMPLES).join("Compact_Modbus SL_M221_Book.vdz");
        p.is_file().then_some(p)
    }

    /// `BP:\…` paths of a target's base panels, read without XML (`vdz_panel_list` with `project`).
    fn base_refs(c: &dyn vijeo_core::OfflinePanelOps, p: vijeo_core::ProjectId, target: &str) -> Vec<String> {
        c.project_screens(p, Some(target)).unwrap().into_iter().filter_map(|s| s.panel_ref).collect()
    }

    fn backend() -> std::sync::Arc<dyn vijeo_core::Backend> {
        let inst = installation().expect("Vijeo 6.3");
        // Without the user's --probe-models cache: tests see the creatability rule.
        let cfg = BackendConfig { cache_dir: Some(std::env::temp_dir().join("vijeo-mcp-live").join("no-cache")), ..Default::default() };
        vijeo_backend_vd63::Vd63Factory.create(&inst, Support::Exact, &cfg).unwrap()
    }

    #[test]
    fn live_ipc_target_is_kept() {
        // An iPC's Document does not expose the model: the target is still created and not rolled back (--probe-models).
        let backend = backend();
        let vdz = work_dir("ipc").join("McpIpc.vdz");
        let projects = backend.projects().unwrap();
        let info = projects.new_project("McpIpc", &vdz, false, "Rack", &sel("Model_IPC_RACK_RSO", None)).unwrap();
        eprintln!("{info:?}");
        let p = info.id;
        let t = backend.targets().unwrap().add(p, "Box", &sel("Model_IPC_XBT_MPC22", None)).unwrap();
        eprintln!("{t:?}");
        let t = backend.targets().unwrap().add(p, "P6", &sel("TARGET_HMI_P6", None)).unwrap();
        eprintln!("{t:?}");
        projects.save(p, None, false).unwrap();
        projects.close(p, false).unwrap();
        let cfg = backend.config().unwrap().file_config(&vdz, None).unwrap();
        let got: Vec<(&str, Option<&str>)> = cfg.targets.iter().map(|t| (t.name.as_str(), t.model.as_deref())).collect();
        // P6 is selected in the wizard as "Harmony P6 Box PN" (WIZARD_MODEL_NAMES).
        assert_eq!(got, [("Rack", Some("Model_IPC_RACK_RSO")), ("Box", Some("Model_IPC_XBT_MPC22")), ("P6", Some("TARGET_HMI_P6"))]);
        eprintln!("{}", serde_json::to_string_pretty(&cfg).unwrap());
    }

    fn sel(model: &str, display: Option<&str>) -> ModelSelector {
        ModelSelector { model: model.into(), display: display.map(Into::into) }
    }

    fn workspace_entries() -> std::collections::BTreeSet<std::ffi::OsString> {
        let ws = std::path::Path::new(r"C:\Users\Public\Documents\Vijeo-Designer 6.3\Vijeo-Manager");
        std::fs::read_dir(ws).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).filter(|n| !n.to_string_lossy().starts_with("M5DTemPHolder")).collect()
    }

    #[test]
    fn live_new_project_targets_build_save() {
        let backend = backend();
        let ws_before = workspace_entries();
        let dir = work_dir("new");
        let vdz = dir.join("McpNuevo.vdz");
        let projects = backend.projects().unwrap();
        let info = projects.new_project("McpNuevo", &vdz, false, "Pantalla1", &sel("HMIG3U", Some("HMIDT351"))).unwrap();
        assert!(vdz.is_file());
        assert_eq!(info.name, "McpNuevo");
        assert_eq!(info.targets.len(), 1);
        assert_eq!((info.targets[0].name.as_str(), info.targets[0].hmi_type.as_str()), ("Pantalla1", "Model_HMIG3U:HMIDT351 (800x480)"));
        assert!(!info.dirty);
        let p = info.id;

        // Order and model of each target, even after deleting one (NameServer names ↔ `Target N` folders).
        let targets = backend.targets().unwrap();
        assert_eq!(targets.add(p, "pantalla1", &sel("Model_HMIS5T", None)).unwrap_err().code(), "invalid_argument", "duplicate");
        targets.add(p, "ZZ", &sel("Model_HMIS5T", None)).unwrap();
        let g5u = targets.add(p, "AA", &sel("HMIG5U", None)).unwrap();
        assert!(g5u.hmi_type.starts_with("Model_HMIG5U"), "model without <SoMachine>: {g5u:?}");
        targets.delete(p, "zz").unwrap();
        targets.add(p, "MM", &sel("Model_HMIS5T", None)).unwrap();
        let list: Vec<(String, String)> = targets.list(p).unwrap().into_iter().map(|t| (t.name, t.hmi_type)).collect();
        eprintln!("{list:?}");
        let names: Vec<&str> = list.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["Pantalla1", "AA", "MM"]);
        assert!(list[1].1.starts_with("Model_HMIG5U") && list[2].1 == "Model_HMIS5T", "{list:?}");
        assert!(!base_refs(backend.offline_panels().unwrap(), p, "Pantalla1").is_empty());
        assert!(backend.reports().unwrap().actions(p, None).unwrap().is_empty());

        let b = backend.build().unwrap().build_target(p, "Pantalla1").unwrap();
        eprintln!("build: {b:?}");
        assert_eq!(b.messages.len() as i32, b.errors + b.warnings);

        assert_eq!(projects.close(p, false).unwrap_err().code(), "refused", "unsaved changes");
        let saved = projects.save(p, None, false).unwrap();
        assert!(!saved.dirty);
        projects.close(p, false).unwrap();

        // Reopen: targets persist.
        let info = projects.open(&vdz).unwrap();
        assert_eq!(info.name, "McpNuevo");
        let names: Vec<&str> = info.targets.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Pantalla1", "AA", "MM"]);
        assert_eq!(info.targets[0].model.as_ref().unwrap().internal_name, "Model_HMIG3U");
        projects.close(info.id, true).unwrap();
        backend.shutdown().unwrap();
        assert_eq!(workspace_entries(), ws_before, "temporary folders in Vijeo-Manager");
    }

    #[test]
    fn live_sample_reads_and_export() {
        let Some(src) = sample() else { return };
        let backend = backend();
        let dir = work_dir("sample");
        let vdz = dir.join("sample.vdz");
        std::fs::copy(&src, &vdz).unwrap();
        let info = backend.projects().unwrap().open(&vdz).unwrap();
        let p = info.id;
        let target = info.targets[0].name.clone();
        let reports = backend.reports().unwrap();

        let vars = backend.offline_variables().unwrap().project_variables(p, None, false, false).unwrap();
        eprintln!("{} variables; external: {:?}", vars.len(), vars.iter().filter(|v| v.source == "External").map(|v| &v.name).take(5).collect::<Vec<_>>());
        let ext = vars.iter().find(|v| v.name == "MyController.Alarms.xAlarmEStop_1").expect("external variable");
        assert!(ext.address.as_deref().unwrap_or_default().starts_with("%M"));

        let l = backend.variables().unwrap().lookup(p, &target, "mycontroller.alarms.xalarmestop_1").unwrap();
        assert!(l.exists);
        assert_eq!(l.data_type.as_deref(), Some("BOOL"));
        assert!(!backend.variables().unwrap().lookup(p, &target, "NoExiste_XYZ").unwrap().exists);

        let panels = reports.panels(p, None).unwrap();
        let mut base: Vec<String> = panels.iter().filter_map(|x| x.panel_ref.clone()).collect();
        let mut listed: Vec<String> = base_refs(backend.offline_panels().unwrap(), p, &target);
        base.sort();
        listed.sort();
        assert!(!base.is_empty());
        assert_eq!(base, listed);
        let actions = reports.actions(p, Some(&target)).unwrap();
        eprintln!("{actions:#?}");
        assert!(!actions.is_empty());
        // Usage read from the working copy (without XML): same used variables as in the exported XML below.
        let usage = backend.offline_variables().unwrap().project_usage(p, None, false).unwrap();
        assert!(usage.references.iter().any(|r| !r.references.is_empty()));
        assert!(usage.broken.is_empty(), "{:?}", usage.broken);

        let out = reports.export_xml(p, &dir.join("export"), false).unwrap();
        eprintln!("{out:?}");
        let text = std::fs::read_to_string(&out.path).unwrap();
        let doc = vijeo_backend_vd63::vxml::parse(&text).unwrap();
        let xml_used: std::collections::BTreeSet<String> =
            vijeo_backend_vd63::vxml::targets(&doc).into_iter().flat_map(vijeo_backend_vd63::vxml::cross_references).filter(|r| !r.references.is_empty()).map(|r| r.variable).collect();
        let used: std::collections::BTreeSet<String> = usage.references.iter().filter(|r| !r.references.is_empty() && !r.variable.starts_with('_')).map(|r| r.variable.clone()).collect();
        assert_eq!(used, xml_used, "used variables: offline vs XML");
        assert_eq!(vijeo_backend_vd63::vxml::project_name(&doc).as_deref(), Some(info.name.as_str()), "project name, not temporary name");
        assert_eq!(out.panels, listed.len());
        assert_eq!(reports.export_xml(p, &dir.join("export"), false).unwrap_err().code(), "invalid_argument", "already exists");
        backend.projects().unwrap().close(p, true).unwrap();
        backend.shutdown().unwrap();
    }

    #[test]
    fn live_build_messages_and_config() {
        // Compact_Modbus SL_M221_Book builds with 2 errors and 2 warnings in normal mode (no false 1331).
        let Some(src) = modbus() else { return };
        let backend = backend();
        let dir = work_dir("messages");
        let vdz = dir.join("modbus.vdz");
        std::fs::copy(&src, &vdz).unwrap();
        let info = backend.projects().unwrap().open(&vdz).unwrap();
        eprintln!("{info:#?}");
        let p = info.id;
        let b = backend.build().unwrap().build_project(p).unwrap();
        eprintln!("{b:#?}");
        assert_eq!((b.errors, b.warnings), (2, 2));
        assert!(b.messages.iter().all(|m| m.code != Some(1331)), "no false 1331");
        let count = |s| b.messages.iter().filter(|m| m.severity == s).count() as i32;
        assert_eq!((count(vijeo_core::MessageSeverity::Error), count(vijeo_core::MessageSeverity::Warning)), (b.errors, b.warnings));
        // Output is cleared on every build: building twice does not duplicate messages.
        let again = backend.build().unwrap().build_target(p, &info.targets[0].name).unwrap();
        assert_eq!(again.messages.len() as i32, again.errors + again.warnings);
        assert_eq!(backend.build().unwrap().feedback(p).unwrap().messages.len(), b.messages.len());
        assert_eq!(backend.build().unwrap().build_target(p, "NoExiste").unwrap_err().code(), "target_not_found");
        assert!(!backend.projects().unwrap().info(p).unwrap().dirty, "building does not dirty project");

        let cfg = backend.config().unwrap().project_config(p, None).unwrap();
        assert_eq!(cfg.targets[0].name, info.targets[0].name);
        assert!(cfg.targets[0].hmi_type.is_some());
        assert_eq!(cfg.targets[0].drivers[0].equipment[0].name, "M221_Controller");
        backend.projects().unwrap().close(p, false).unwrap();
        backend.shutdown().unwrap();
    }

    #[test]
    fn live_build_file_without_com() {
        let Some(src) = modbus() else { return };
        let backend = backend();
        let dir = work_dir("build_file");
        let vdz = dir.join("modbus.vdz");
        std::fs::copy(&src, &vdz).unwrap();
        let before = std::fs::read(&vdz).unwrap();
        let ws_before = workspace_entries();

        let b = backend.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("{b:#?}");
        assert_eq!((b.errors, b.warnings), (2, 2));
        assert!(b.messages.iter().all(|m| m.code != Some(1331)), "no false 1331");
        assert_eq!(b.messages.iter().filter(|m| m.code == Some(2841)).count(), 2);
        assert!(b.notes.iter().any(|n| n.contains("converted")), "model HMISTO531 does not exist in 6.3: {:?}", b.notes);

        let t = backend.build().unwrap().build_file(&vdz, Some("hmisto531_532")).unwrap();
        assert_eq!(t.messages.len() as i32, t.errors + t.warnings);
        assert_eq!(backend.build().unwrap().build_file(&vdz, Some("NoExiste")).unwrap_err().code(), "target_not_found");

        // Original is unchanged and no temporary folders remain in the workspace.
        assert_eq!(std::fs::read(&vdz).unwrap(), before);
        assert_eq!(workspace_entries(), ws_before);
        backend.shutdown().unwrap();
    }

    #[test]
    fn live_config_set_build_and_reopen() {
        // Changes download and equipment IP on the Modbus example, builds it (same 2/2), and verifies Vijeo
        // opens it and preserves the values after saving. With VIJEO_MCP_LIVE_EXTRA=<.vdz> repeats the
        // first equipment edit on a copy of that project.
        use vijeo_core::{DownloadChanges, EquipmentChanges, TargetConfigChanges};
        let Some(src) = modbus() else { return };
        let backend = backend();
        let config = backend.config().unwrap();
        let dir = work_dir("config_set");
        let vdz = dir.join("modbus.vdz");
        std::fs::copy(&src, &vdz).unwrap();
        let original = std::fs::read(&vdz).unwrap();
        let edited = dir.join("modbus_ip.vdz");
        let changes = TargetConfigChanges {
            download: Some(DownloadChanges { ip_address: Some("192.168.50.20".into()), subnet_mask: Some("255.255.255.0".into()), default_gateway: Some("192.168.50.1".into()) }),
            equipment: vec![EquipmentChanges { name: "M221_Controller".into(), ip_address: Some("192.168.50.10".into()), port: Some(502), unit_id: Some(1), ..Default::default() }],
        };
        let dry = config.edit_file_config(&vdz, None, &changes, Some(&edited), false, true).unwrap();
        assert!(!dry.written && !edited.exists());
        // The three download fields, their network copy (STO has a single Ethernet port), and the equipment.
        assert_eq!(dry.changes.len(), 7, "{:#?}", dry.changes);
        assert_eq!(dry.changes.iter().filter(|c| c.item == "ethernet").count(), 3);
        let r = config.edit_file_config(&vdz, None, &changes, Some(&edited), false, false).unwrap();
        eprintln!("{r:#?}");
        assert!(r.written);
        assert_eq!(std::fs::read(&vdz).unwrap(), original, "source is unchanged with save_as");
        let again = config.edit_file_config(&edited, None, &changes, None, false, false).unwrap();
        assert!(!again.written && again.changes.is_empty(), "idempotent");
        assert!(!dir.join("modbus_ip.vdz.mcp-tmp").exists());

        let b = backend.build().unwrap().build_file(&edited, None).unwrap();
        eprintln!("{b:#?}");
        assert_eq!((b.errors, b.warnings), (2, 2), "same errors as original");

        // Vijeo opens it and, on Save Project, preserves the values.
        let projects = backend.projects().unwrap();
        let info = projects.open(&edited).unwrap();
        assert_eq!(config.edit_file_config(&edited, None, &changes, None, false, true).unwrap_err().code(), "refused", "open");
        let resaved = dir.join("modbus_resaved.vdz");
        projects.save(info.id, Some(&resaved), false).unwrap();
        projects.close(info.id, false).unwrap();
        let t = config.file_config(&resaved, None).unwrap().targets.remove(0);
        assert_eq!(t.download.ip_address.as_deref(), Some("192.168.50.20"));
        assert_eq!(t.download.default_gateway.as_deref(), Some("192.168.50.1"));
        let e = &t.drivers[0].equipment[0];
        assert_eq!((e.ip_address.as_deref(), e.port, e.unit_id), (Some("192.168.50.10"), Some(502), Some(1)));

        if let Some(extra) = std::env::var_os("VIJEO_MCP_LIVE_EXTRA").map(PathBuf::from) {
            let copy = dir.join("extra.vdz");
            std::fs::copy(&extra, &copy).unwrap();
            let before = config.file_config(&copy, None).unwrap().targets.remove(0);
            let b0 = backend.build().unwrap().build_file(&copy, None).unwrap();
            let eq = &before.drivers.iter().find(|d| !d.equipment.is_empty()).unwrap().equipment[0];
            let ch = TargetConfigChanges {
                download: Some(DownloadChanges { ip_address: Some("10.0.7.126".into()), subnet_mask: Some("255.255.0.0".into()), default_gateway: None }),
                equipment: vec![EquipmentChanges { name: eq.name.clone(), ip_address: Some("10.0.7.99".into()), ..Default::default() }],
            };
            // On a GTU with a second Ethernet port, Vijeo validates the gateway against it: rejected before writing.
            if before.other_values.iter().filter(|v| v.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| !ip.is_unspecified())).count() > 0 {
                let gw = TargetConfigChanges { download: Some(DownloadChanges { default_gateway: Some("10.0.0.1".into()), ..Default::default() }), equipment: vec![] };
                let e = config.edit_file_config(&copy, Some(&before.name), &gw, None, false, true).unwrap_err();
                eprintln!("extra gateway: {e}");
            }
            let r = config.edit_file_config(&copy, Some(&before.name), &ch, None, false, false).unwrap();
            eprintln!("extra: {:#?}", r.changes);
            let cat = Catalog::load(&installation().unwrap().frame_dir).unwrap();
            if before.model.as_deref().and_then(|m| cat.dual_ethernet(m)) == Some(true) {
                assert!(r.changes.iter().all(|c| c.item != "ethernet"), "ETH2 must not be touched");
                let after = config.file_config(&copy, Some(&before.name)).unwrap().targets.remove(0);
                assert_eq!(after.other_values, before.other_values);
            }
            let b1 = backend.build().unwrap().build_file(&copy, None).unwrap();
            eprintln!("extra build before {}/{}, after {}/{}", b0.errors, b0.warnings, b1.errors, b1.warnings);
            assert_eq!((b1.errors, b1.warnings), (b0.errors, b0.warnings));
        }
        backend.shutdown().unwrap();
    }

    #[test]
    fn live_config_set_dual_ethernet() {
        // With VIJEO_MCP_LIVE_DUAL=<.vdz> of a dual-Ethernet model (HMIG3U…): changing download settings does not
        // touch ETH2, even when it has the same IP (like PROYC). Does not launch Vijeo.
        use vijeo_core::{DownloadChanges, TargetConfigChanges};
        let Some(src) = std::env::var_os("VIJEO_MCP_LIVE_DUAL").map(PathBuf::from) else { return };
        let backend = backend();
        let config = backend.config().unwrap();
        let copy = work_dir("config_dual").join("dual.vdz");
        std::fs::copy(&src, &copy).unwrap();
        let before = config.file_config(&copy, None).unwrap().targets.remove(0);
        let cat = Catalog::load(&installation().unwrap().frame_dir).unwrap();
        assert_eq!(before.model.as_deref().and_then(|m| cat.dual_ethernet(m)), Some(true), "{:?} does not have ETH2", before.model);
        let ip: std::net::Ipv4Addr = before.download.ip_address.as_deref().unwrap().parse().unwrap();
        let new_ip = std::net::Ipv4Addr::from(u32::from(ip) ^ 1).to_string();
        let ch = TargetConfigChanges { download: Some(DownloadChanges { ip_address: Some(new_ip.clone()), ..Default::default() }), equipment: vec![] };
        let r = config.edit_file_config(&copy, Some(&before.name), &ch, None, false, false).unwrap();
        eprintln!("{:#?}", r.changes);
        assert!(r.written);
        assert!(r.changes.iter().all(|c| c.item == "download"), "ETH2 must not be touched");
        let after = config.file_config(&copy, Some(&before.name)).unwrap().targets.remove(0);
        assert_eq!(after.download.ip_address.as_deref(), Some(new_ip.as_str()));
        assert_eq!(after.other_values, before.other_values);
    }

    #[test]
    fn live_save_keeps_project() {
        // Saving does not add drivers (COM mode's SoMachineNetwork01) and preserves the project name.
        let Some(src) = modbus() else { return };
        let backend = backend();
        let dir = work_dir("save");
        let vdz = dir.join("modbus.vdz");
        std::fs::copy(&src, &vdz).unwrap();
        let info = backend.projects().unwrap().open(&vdz).unwrap();
        let p = info.id;
        backend.build().unwrap().build_project(p).unwrap();
        let saved = dir.join("saved.vdz");
        let s = backend.projects().unwrap().save(p, Some(&saved), false).unwrap();
        assert_eq!(s.path.as_deref(), Some(saved.as_path()));
        backend.projects().unwrap().close(p, false).unwrap();

        let ids = |f: &std::path::Path| -> Vec<Option<String>> {
            let mut c = vijeo_backend_vd63::swx::open_vdz(f).unwrap();
            vijeo_backend_vd63::swx::read_targets(&mut c, None).into_iter().flat_map(|t| t.drivers).map(|d| d.driver_id).collect()
        };
        assert_eq!(ids(&saved), ids(&src));
        assert_eq!(vijeo_backend_vd63::swx::project_name(&saved).unwrap(), vijeo_backend_vd63::swx::project_name(&src).unwrap());
        let again = backend.build().unwrap().build_file(&saved, None).unwrap();
        assert_eq!((again.errors, again.warnings), (2, 2), "{again:#?}");
        backend.shutdown().unwrap();
    }

    #[test]
    fn live_parallel_opens_are_serialized() {
        let Some(src) = sample() else { return };
        let backend = backend();
        let dir = work_dir("parallel");
        let handles: Vec<_> = (0..2)
            .map(|i| {
                let vdz = dir.join(format!("p{i}.vdz"));
                std::fs::copy(&src, &vdz).unwrap();
                let b = backend.clone();
                std::thread::spawn(move || b.projects().unwrap().open(&vdz).map(|info| info.id))
            })
            .collect();
        let ids: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        for id in &ids {
            if let Ok(p) = id {
                backend.projects().unwrap().close(*p, true).unwrap();
            }
        }
        backend.shutdown().unwrap();
        assert!(ids.iter().all(Result::is_ok), "{ids:?}");
    }

    #[test]
    fn live_rename_persists() {
        let backend = backend();
        let dir = work_dir("rename");
        let vdz = dir.join("Renombrar.vdz");
        let projects = backend.projects().unwrap();
        let targets = backend.targets().unwrap();
        let p = projects.new_project("Renombrar", &vdz, false, "Uno", &sel("Model_HMIS5T", None)).unwrap().id;
        targets.add(p, "Dos", &sel("Model_HMIS5T", None)).unwrap();

        assert_eq!(targets.rename(p, "uno", "dos").unwrap_err().code(), "invalid_argument", "duplicate");
        assert_eq!(targets.rename(p, "uno", "Uno").unwrap().name, "Uno", "same name: no-op");
        assert_eq!(targets.rename(p, "uno", "Principal").unwrap().name, "Principal");
        assert!(targets.rename(p, "Nada", "X").is_err());
        projects.save(p, None, false).unwrap();
        let info = projects.rename(p, "Renombrado_1").unwrap();
        assert_eq!(info.name, "Renombrado_1");
        assert!(info.dirty, "unsaved change after rename");
        assert_eq!(projects.close(p, false).unwrap_err().code(), "refused");
        assert!(!projects.save(p, None, false).unwrap().dirty);
        projects.close(p, false).unwrap();

        let info = projects.open(&vdz).unwrap();
        assert_eq!(info.name, "Renombrado_1");
        let names: Vec<&str> = info.targets.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Principal", "Dos"]);
        projects.close(info.id, true).unwrap();
        backend.shutdown().unwrap();
    }

    /// Smart objects (batch 14): inserts `DateTime\Date_Display_01` and `Time_Display_01` from the Toolchest with
    /// their properties into the Alarms panel of the Hardwired example, reads the example's own (DateAndTime panel),
    /// edits properties with panel_edit (dry_run and real), exports XML to inspect how Vijeo sees it, saves, and
    /// builds a separate copy: no error 4336 (4230 is already in the example).
    #[test]
    fn live_smart_object_properties() {
        use vijeo_core::{PanelEditRequest, PanelInsertRequest, PanelObject};
        let Some(src) = sample() else { return };
        fn find<'a>(objs: &'a [PanelObject], name: &str) -> Option<&'a PanelObject> {
            objs.iter().find_map(|o| if o.name == name { Some(o) } else { find(&o.children, name) })
        }
        fn prop<'a>(o: &'a PanelObject, name: &str) -> &'a str {
            o.properties.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("{} missing {name}: {:?}", o.name, o.properties)).value.as_str()
        }
        let b = backend();
        let clip_before = vijeo_ui::clipboard::get_text();
        let info = b.projects().unwrap().open(&src).unwrap();
        let (p, target) = (info.id, info.targets[0].name.clone());
        let panels = b.panels().unwrap();
        let d = "MyController.DateAndTime";

        // Those from the example, as exported by Vijeo (corpus/xml: VariableType 1, DateFormat 2, iGetRTC* variables).
        let objs = panels.objects(p, &target, "DateAndTime").unwrap();
        let ex = find(&objs.objects, "Date_Display_3D_01").unwrap();
        eprintln!("{}", serde_json::to_string_pretty(ex).unwrap());
        assert_eq!((ex.kind.as_str(), ex.smart_object.as_deref()), ("SmartObject", Some("ISHEN190804115521")));
        assert_eq!((prop(ex, "VariableType"), prop(ex, "DateFormat")), ("1", "2"));
        assert_eq!(prop(ex, "DayVariable"), format!("{d}.iGetRTCDay"));
        assert_eq!(prop(ex, "DateVariable"), "");
        assert!(ex.strings.is_empty());

        // Non-existent variables: rejected before touching Vijeo.
        let bad: PanelInsertRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "Alarms",
            "items": [{"toolchest": r"DateTime\Date_Display_01", "x": 10, "y": 40, "properties": {"DayVariable": "NoExiste.iDia"}}]
        }))
        .unwrap();
        assert!(panels.insert(&bad).unwrap_err().to_string().contains("NoExiste.iDia"));

        let ins: PanelInsertRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "Alarms",
            "items": [
                {"toolchest": r"DateTime\Date_Display_01", "x": 10, "y": 40, "name": "McpFecha",
                 "properties": {"VariableType": "Separate Variables", "DateFormat": "dd/mm/yyyy", "DayVariable": format!("{d}.iGetRTCDay"),
                                "MonthVariable": format!("{d}.iGetRTCMonth"), "YearVariable": format!("{d}.iGetRTCYear"), "TextColor": "0000FF"}},
                {"toolchest": r"DateTime\Time_Display_01", "x": 130, "y": 40, "name": "McpHora",
                 "properties": {"VariableType": "1", "HourVariable": format!("{d}.iGetRTCHour"), "MinuteVariable": format!("{d}.iGetRTCMin"),
                                "SecondVariable": format!("{d}.iGetRTCSec"), "BgColor": "FFFF00"}}
            ]
        }))
        .unwrap();
        let r = panels.insert(&ins).unwrap();
        eprintln!("{:#?}\n{:?}\n{:?}", r.changes, r.warnings, r.notes);
        let f = find(&r.objects, "McpFecha").expect("McpFecha");
        assert_eq!((f.kind.as_str(), f.left, f.top), ("SmartObject", 10, 40));
        assert_eq!((prop(f, "VariableType"), prop(f, "DateFormat"), prop(f, "TextColor")), ("1", "0", "0000FF"));
        assert_eq!(prop(f, "YearVariable"), format!("{d}.iGetRTCYear"));
        let h = find(&r.objects, "McpHora").expect("McpHora");
        assert_eq!((prop(h, "SecondVariable"), prop(h, "BgColor")), (format!("{d}.iGetRTCSec").as_str(), "FFFF00"));

        // panel_edit: dry_run changes nothing; then apply for real.
        let ed = |dry_run: bool| -> PanelEditRequest {
            serde_json::from_value(serde_json::json!({
                "project": p.0, "target": target, "panel": "Alarms", "dry_run": dry_run,
                "operations": [{"op": "set_properties", "object": "McpFecha",
                                "properties": {"YearVariable": format!("{d}.iSetRTCYear"), "DateFormat": "4", "BgColor": "C0C0C0"}}]
            }))
            .unwrap()
        };
        let dry = panels.edit(&ed(true)).unwrap();
        assert!(!dry.applied);
        assert_eq!(prop(find(&dry.objects, "McpFecha").unwrap(), "YearVariable"), format!("{d}.iSetRTCYear"));
        assert_eq!(prop(find(&panels.objects(p, &target, "Alarms").unwrap().objects, "McpFecha").unwrap(), "YearVariable"), format!("{d}.iGetRTCYear"));
        let e = panels.edit(&ed(false)).unwrap();
        eprintln!("{:?} {:?}", e.changes, e.warnings);
        assert!(e.applied && e.warnings.is_empty(), "{:?}", e.warnings);
        let f = find(&e.objects, "McpFecha").unwrap();
        assert_eq!((prop(f, "YearVariable"), prop(f, "DateFormat"), prop(f, "BgColor")), (format!("{d}.iSetRTCYear").as_str(), "4", "C0C0C0"));
        let wrong: PanelEditRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "Alarms",
            "operations": [{"op": "set_properties", "object": "McpFecha", "properties": {"MonthVariable": "MyController.NoExiste"}}]
        }))
        .unwrap();
        assert!(panels.edit(&wrong).unwrap_err().to_string().contains("MyController.NoExiste"));

        // How Vijeo sees it: its own XML.
        let dir = work_dir("smart");
        let x = b.reports().unwrap().export_xml(p, &dir.join("xml"), true).unwrap();
        let xml = std::fs::read_to_string(&x.path).unwrap();
        for name in ["McpFecha", "McpHora"] {
            let at = xml.find(&format!("Name=\"{name}\"")).unwrap_or_else(|| panic!("{name} not found in XML"));
            let end = xml[at..].find("</SmartObject>").map(|e| at + e).unwrap();
            let so = &xml[at..end];
            eprintln!("---- {name}\n{so}");
            if name == "McpFecha" {
                assert!(so.contains("SOItem=\"DATEDISP220804184201\""), "{so}");
                assert!(so.contains(&format!("ID=\"YearVariable\" Type=\"Variable\" Expression=\"{d}.iSetRTCYear\"")), "{so}");
                assert!(so.contains(&format!("ID=\"DayVariable\" Type=\"Variable\" Expression=\"{d}.iGetRTCDay\"")), "{so}");
                assert!(so.contains("ID=\"DateFormat\" Type=\"Combo\" ComboIndex=\"4\""), "{so}");
                assert!(so.contains("ID=\"BgColor\" Type=\"Color\" PlaceholderColor=\"C0C0C0\""), "{so}");
            } else {
                assert!(so.contains(&format!("ID=\"SecondVariable\" Type=\"Variable\" Expression=\"{d}.iGetRTCSec\"")), "{so}");
            }
        }

        let vdz = dir.join("McpSmart.vdz");
        b.projects().unwrap().save(p, Some(&vdz), true).unwrap();
        b.projects().unwrap().close(p, false).unwrap();
        assert_eq!(vijeo_ui::clipboard::get_text(), clip_before, "clipboard text is restored");
        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("{:?}", built.messages);
        for m in built.messages.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error) {
            assert!(m.code == Some(4230), "unexpected error: {m:?}");
        }
        b.shutdown().unwrap();
    }

    /// Expands the smart object corpus (makes no assertions): with `VIJEO_MCP_DUMP=<dir>`, copies the DateAndTime
    /// panel from the examples (configured smart objects, version 9) and a panel with pasted Toolchest parts
    /// (versions 4, 7, and 8 upgraded by Vijeo to 9) and writes the clipboard payloads as `.bin`.
    #[test]
    fn live_dump_smart_object_clips() {
        use vijeo_core::{PanelInsertRequest, PanelOps, ProjectOps};
        let Ok(out) = std::env::var("VIJEO_MCP_DUMP") else { return };
        let out = PathBuf::from(out);
        std::fs::create_dir_all(&out).unwrap();
        let inst = installation().expect("Vijeo 6.3");
        let cfg = BackendConfig { cache_dir: Some(std::env::temp_dir().join("vijeo-mcp-live").join("no-cache")), ..Default::default() };
        let b = vijeo_backend_vd63::Vd63Backend::new(&inst, Support::Exact, &cfg).unwrap();
        let examples = [("", "Compact_Hardwired_M221.vdz"), ("MB_", "Compact_Modbus SL_M221_Book.vdz"), ("DR_", "MaterialWork_Drill_HW_M221.vdz")];
        for (prefix, file) in examples {
            let src = std::path::Path::new(EXAMPLES).join(file);
            if !src.is_file() {
                continue;
            }
            let info = ProjectOps::open(&b, &src).unwrap();
            let (p, target) = (info.id, info.targets[0].name.clone());
            let raw = b.copy_panel_raw(p, &target, "DateAndTime").unwrap().expect("DateAndTime with objects");
            std::fs::write(out.join(format!("{prefix}DateAndTime.bin")), &raw).unwrap();
            if prefix.is_empty() {
                let parts = [
                    r"DateTime\Date_Display_01",
                    r"DateTime\Time_Display_01",
                    r"DateTime\Date_Display_3D_01",
                    r"TextDisplay\TextDisplay_01",
                    r"Security\FixedNameLogin",
                    r"Configuration\BrightnessH_01_01",
                ];
                let items: Vec<serde_json::Value> =
                    parts.iter().enumerate().map(|(i, id)| serde_json::json!({"toolchest": id, "x": 5 + 105 * (i as i32 % 3), "y": 40 + 60 * (i as i32 / 3)})).collect();
                let req: PanelInsertRequest = serde_json::from_value(serde_json::json!({"project": p.0, "target": target, "panel": "Alarms", "items": items})).unwrap();
                let r = PanelOps::insert(&b, &req).unwrap();
                eprintln!("{:?} {:?}", r.changes, r.warnings);
                let raw = b.copy_panel_raw(p, &target, "Alarms").unwrap().unwrap();
                std::fs::write(out.join("TC_smart.bin"), &raw).unwrap();
            }
            ProjectOps::close(&b, p, true).unwrap();
        }
    }

    /// Expands the action corpus (makes no assertions): with `VIJEO_MCP_DUMP=<dir>`, copies the panels from the
    /// Modbus example whose buttons open popup P10001 (`PopPanel Open AtPosition`) and saves them as `.bin`.
    #[test]
    fn live_dump_popup_clips() {
        use vijeo_core::ProjectOps;
        let Ok(out) = std::env::var("VIJEO_MCP_DUMP") else { return };
        let Some(src) = modbus() else { return };
        let out = PathBuf::from(out);
        std::fs::create_dir_all(&out).unwrap();
        let inst = installation().expect("Vijeo 6.3");
        let cfg = BackendConfig { cache_dir: Some(std::env::temp_dir().join("vijeo-mcp-live").join("no-cache")), ..Default::default() };
        let b = vijeo_backend_vd63::Vd63Backend::new(&inst, Support::Exact, &cfg).unwrap();
        let info = ProjectOps::open(&b, &src).unwrap();
        let (p, target) = (info.id, info.targets[0].name.clone());
        for panel in ["ATV_Motor_67", "RFID_1"] {
            let raw = b.copy_panel_raw(p, &target, panel).unwrap().expect("panel with objects");
            std::fs::write(out.join(format!("MB_{panel}.bin")), &raw).unwrap();
        }
        ProjectOps::close(&b, p, true).unwrap();
    }

    /// Diagnostic: what dialog Import Variables (0xC419) opens with the Variables node selected.
    #[test]
    fn live_probe_import_variables_dialog() {
        use vijeo_core::ProjectOps;
        let Some(src) = modbus() else { return };
        let inst = installation().expect("Vijeo 6.3");
        let cfg = BackendConfig { cache_dir: Some(std::env::temp_dir().join("vijeo-mcp-live").join("no-cache")), ..Default::default() };
        let b = vijeo_backend_vd63::Vd63Backend::new(&inst, Support::Exact, &cfg).unwrap();
        let info = ProjectOps::open(&b, &src).unwrap();
        let target = info.targets[0].name.clone();
        let probe = |when: &str| {
            let r = b.probe_command(info.id, &target, "Variables", 0xC419);
            if let Ok(l) = &r {
                l.iter().for_each(|x| eprintln!("  {x}"));
            }
            let opened = r.as_ref().is_ok_and(|l| l.iter().any(|x| x.contains("\"Import Variables\"")));
            eprintln!("{when}: dialog opened = {opened}");
            opened
        };
        assert!(probe("freshly opened"));
        // After Build All Vijeo leaves the Feedback Zone focused; until batch 25 the dialog would not open because
        // MFC dropped the command as disabled. With WM_MOUSEACTIVATE in RemoteTree::focus it opens.
        vijeo_core::BuildOps::build_project(&b, info.id).unwrap();
        let after_build = probe("after Build All");
        ProjectOps::close(&b, info.id, true).unwrap();
        assert!(after_build, "dialog must also open after Build All");
    }

    /// Screens without XML: on a copy of the Modbus example, creates a folder in Base Panels via Vijeo (New Folder
    /// 0xC07B) with a panel and a subfolder inside. `vdz_panel_list` with `project` and then on the saved `.vdz`
    /// matches the exported XML (group, path, name, id), and project_goto opens the panel inside the folder via its
    /// `panel_ref`. The resulting `.vdz` is `McpCarpetas.vdz` in the `docs/` corpus.
    #[test]
    fn live_offline_panel_list() {
        use vijeo_core::{OfflinePanelOps, ProjectOps, TargetOps};
        let Some(src) = modbus() else { return };
        let inst = installation().expect("Vijeo 6.3");
        let cfg = BackendConfig { cache_dir: Some(std::env::temp_dir().join("vijeo-mcp-live").join("no-cache")), ..Default::default() };
        let b = vijeo_backend_vd63::Vd63Backend::new(&inst, Support::Exact, &cfg).unwrap();
        let dir = work_dir("probe_folders");
        let info = ProjectOps::open(&b, &src).unwrap();
        let (p, target) = (info.id, info.targets[0].name.clone());
        let base = ["Graphical Panels", "Base Panels"];
        eprintln!("{:?}", b.probe_node_command(p, &target, &base, 0xC07B));
        eprintln!("{:?}", b.probe_node_command(p, &target, &["Graphical Panels", "Base Panels", "Folder1"], 0xC065));
        eprintln!("{:?}", b.probe_node_command(p, &target, &["Graphical Panels", "Base Panels", "Folder1"], 0xC07B));
        let open = OfflinePanelOps::project_screens(&b, p, None).unwrap();
        eprintln!("{open:#?}");
        let inside: Vec<_> = open.iter().filter(|s| s.path.contains('\\') && s.group == "Base Panels").collect();
        assert_eq!(inside.len(), 1, "{open:#?}");
        let panel_ref = inside[0].panel_ref.clone().unwrap();
        assert!(panel_ref.starts_with(r"BP:\Folder1\"), "{panel_ref}");

        let xml = vijeo_core::ReportOps::export_xml(&b, p, &dir.join("export"), true).unwrap();
        let text = std::fs::read_to_string(&xml.path).unwrap();
        let doc = vijeo_backend_vd63::vxml::parse(&text).unwrap();
        let mut expected: Vec<(String, String, String)> =
            vijeo_backend_vd63::vxml::targets(&doc).into_iter().flat_map(vijeo_backend_vd63::vxml::panel_ids).map(|x| (x.group, x.path, x.id)).collect();
        let key = |all: &[vijeo_core::ScreenInfo]| {
            let mut v: Vec<(String, String, String)> = all.iter().map(|s| (s.group.clone(), s.path.clone(), format!("P{}", s.number))).collect();
            v.sort();
            v
        };
        expected.sort();
        assert_eq!(key(&open), expected, "vdz_panel_list (project) / XML");
        assert_eq!(TargetOps::open_panel(&b, p, &target, &panel_ref).unwrap().path, panel_ref);

        let out = dir.join("McpCarpetas.vdz");
        ProjectOps::save(&b, p, Some(&out), true).unwrap();
        ProjectOps::close(&b, p, true).unwrap();
        let file = OfflinePanelOps::file_screens(&b, &out, None).unwrap();
        assert_eq!(key(&file), expected, "vdz_panel_list (path) / XML");
    }


    /// Multiple consecutive Import Variables calls in the same instance, followed by Navigator tools after a Build All.
    /// Previously failed because Vijeo focuses the Feedback Zone after importing or building and MFC dropped Navigator
    /// commands as disabled; now `RemoteTree::focus` sends `WM_MOUSEACTIVATE` like a real click.
    #[test]
    fn live_navigator_after_import_and_build() {
        use vijeo_core::{BuildOps, FileOps, PanelKind, PanelOps, ProjectOps, ReportOps, TargetOps, VariableCsvRequest, VariableImportRequest, VariableOps};
        let Some(src) = modbus() else { return };
        let inst = installation().expect("Vijeo 6.3");
        let cfg = BackendConfig { cache_dir: Some(std::env::temp_dir().join("vijeo-mcp-live").join("no-cache")), ..Default::default() };
        let b = vijeo_backend_vd63::Vd63Backend::new(&inst, Support::Exact, &cfg).unwrap();
        let dir = work_dir("navigator-after-build");
        let info = ProjectOps::open(&b, &src).unwrap();
        let (p, target) = (info.id, info.targets[0].name.clone());
        let import = |n: usize| {
            let path = dir.join(format!("v{n}.csv"));
            let vars = serde_json::json!([{"name": format!("McpNav.V{n}"), "data_type": "INT", "initial_value": "1"}]);
            let req: VariableCsvRequest = serde_json::from_value(serde_json::json!({"path": path, "variables": vars, "language": "English"})).unwrap();
            FileOps::variables_csv(&b, &req).unwrap();
            let imp: VariableImportRequest = serde_json::from_value(serde_json::json!({"project": p.0, "csv": path})).unwrap();
            let r = VariableOps::import_csv(&b, &imp).unwrap();
            assert_eq!(r.imported, Some(1), "import {n}: {r:?}");
        };
        import(1);
        import(2);
        ReportOps::export_xml(&b, p, &dir.join("xml"), true).unwrap();
        import(3);

        let built = BuildOps::build_project(&b, p).unwrap();
        eprintln!("build: {} errors", built.errors);
        import(4);
        let created = TargetOps::create_panel(&b, p, &target, PanelKind::Base, Some("TrasBuild")).unwrap();
        assert_eq!(created.name, "TrasBuild");
        let opened = TargetOps::open_panel(&b, p, &target, r"BP:\Start").unwrap();
        eprintln!("opened: {opened:?}");
        let renamed = TargetOps::rename_panel(&b, p, &target, PanelKind::Base, "TrasBuild", "TrasBuild2").unwrap();
        eprintln!("renamed: {renamed:?}");
        let objs = PanelOps::objects(&b, p, &target, "Start").unwrap();
        assert!(!objs.objects.is_empty());
        let deleted = TargetOps::delete_panel(&b, p, &target, PanelKind::Base, "TrasBuild2", false).unwrap();
        eprintln!("deleted: {deleted:?}");
        let req: vijeo_core::EquipmentAddRequest =
            serde_json::from_value(serde_json::json!({"project": p.0, "target": target, "driver": "modbustcp", "name": "PLC2", "ip_address": "172.20.10.170", "unit_id": 3})).unwrap();
        let eq = TargetOps::add_equipment(&b, &req).unwrap();
        assert_eq!(eq.equipment, "PLC2");
        let vars = vijeo_core::OfflineVariableOps::project_variables(&b, p, None, false, false).unwrap();
        assert_eq!(vars.iter().filter(|v| v.name.starts_with("McpNav.")).count(), 4);
        ProjectOps::close(&b, p, true).unwrap();
    }


    /// A CSV from variables_generate_csv imports cleanly into Vijeo (Import Variables) with the requested
    /// variable properties and the project still builds identically. Uses the Modbus example (M221_Controller,
    /// ScanGroup1).
    #[test]
    fn live_generated_csv_imports() {
        use vijeo_core::{BuildOps, FileOps, OfflineVariableOps, ProjectOps, VariableCsvRequest, VariableImportRequest, VariableOps};
        let Some(src) = modbus() else { return };
        let inst = installation().expect("Vijeo 6.3");
        let cfg = BackendConfig { cache_dir: Some(std::env::temp_dir().join("vijeo-mcp-live").join("no-cache")), ..Default::default() };
        let b = vijeo_backend_vd63::Vd63Backend::new(&inst, Support::Exact, &cfg).unwrap();
        let dir = work_dir("csv-import");
        let info = ProjectOps::open(&b, &src).unwrap();
        let p = info.id;
        let target = info.targets[0].name.clone();
        // The Modbus example builds with 2 errors and 2 warnings (no SoMachine-mode 1331). Built after
        // importing (live_navigator_after_import_and_build tests importing after building).
        let before = (2, 2);

        let ext =|name: &str, t: &str, addr: &str| serde_json::json!({"name": name, "data_type": t, "address": addr, "scan_group": "ScanGroup1"});
        let mut vars = vec![
            ext("McpCsv.Marcha", "BOOL", "%M100"),
            ext("McpCsv.Nivel", "INT", "%MW201"),
            ext("McpCsv.Contador", "UINT", "%MW202"),
            ext("McpCsv.Total", "DINT", "%MW204"),
            ext("McpCsv.Energia", "UDINT", "%MW206"),
            ext("McpCsv.Temp", "REAL", "%MW208"),
            ext("McpCsv.Generico", "Integer", "%MW210"),
            serde_json::json!({"name": "McpCsv.Bit3", "data_type": "BOOL", "address": "%MW212", "bit": "X3", "scan_group": "ScanGroup1"}),
            serde_json::json!({"name": "McpCsv.Texto", "data_type": "STRING", "address": "%MW220", "string_length": 10, "scan_group": "ScanGroup1"}),
            serde_json::json!({"name": "McpCsv.Interno.Consigna", "data_type": "INT", "initial_value": "25", "retentive": true, "description": "Consigna «año» ñ ó"}),
            serde_json::json!({"name": "McpCsv.Interno.Factor", "data_type": "REAL", "initial_value": "1.5"}),
            serde_json::json!({"name": "McpCsv.Interno.Flag", "data_type": "BOOL", "initial_value": "On", "sharing": "Read Only"}),
            serde_json::json!({"name": "McpCsv.Interno.Mensaje", "data_type": "STRING", "initial_value": "hola, \"mundo\"", "string_length": 20}),
            serde_json::json!({"name": "McpCsv.Interno.Alarma", "data_type": "BOOL", "alarm": {"message": "Alarma de prueba: nivel bajo", "trigger": "when low", "severity": 5}}),
        ];
        vars[0]["alarm"] = serde_json::json!({"message": "Motor en marcha", "severity": 2});
        let csv = dir.join("vars.csv");
        let req: VariableCsvRequest = serde_json::from_value(serde_json::json!({"path": csv, "project": p.0, "variables": vars})).unwrap();
        let gen = FileOps::variables_csv(&b, &req).unwrap();
        eprintln!("CSV: {gen:?}");
        assert!(gen.warnings.is_empty(), "{:?}", gen.warnings);

        let imp: VariableImportRequest = serde_json::from_value(serde_json::json!({"project": p.0, "csv": csv})).unwrap();
        let r = VariableOps::import_csv(&b, &imp).unwrap();
        eprintln!("Vijeo: {r:?}");
        assert_eq!(r.imported, Some(vars.len()), "{r:?}");
        assert_eq!(r.target, target);
        // Offline read of the open project already sees them without project_save (the .vdz did not change).
        let fresh = OfflineVariableOps::project_variables(&b, p, None, false, false).unwrap();
        assert_eq!(fresh.iter().filter(|v| v.name.starts_with("McpCsv.")).count(), vars.len());
        assert_eq!(OfflineVariableOps::file_variables(&b, &src, None, false, false).unwrap().iter().filter(|v| v.name.starts_with("McpCsv.")).count(), 0);

        // Passing variables inline in the request: one new and one existing (untouched without replace_existing).
        let more = serde_json::json!([
            {"name": "McpCsv.Interno.Extra", "data_type": "DINT", "initial_value": "7"},
            {"name": "McpCsv.Interno.Factor", "data_type": "DINT", "initial_value": "9"},
        ]);
        let imp: VariableImportRequest = serde_json::from_value(serde_json::json!({"project": p.0, "variables": more})).unwrap();
        let r = VariableOps::import_csv(&b, &imp).unwrap();
        eprintln!("Vijeo (variables): {r:?}");
        assert!(r.warnings.iter().any(|w| w.contains("McpCsv.Interno.Factor")), "{:?}", r.warnings);
        assert!(r.imported.is_some(), "{r:?}");
        vars.push(serde_json::json!({"name": "McpCsv.Interno.Extra"}));
        let got: Vec<_> = OfflineVariableOps::project_variables(&b, p, Some(&target), false, false).unwrap().into_iter().filter(|v| v.name.starts_with("McpCsv.")).collect();
        for v in &got {
            eprintln!("{} {} {} {:?} {:?} {:?}", v.name, v.data_type, v.source, v.address, v.description, v.extra);
        }
        assert_eq!(got.len(), vars.len(), "imported {} of {}", got.len(), vars.len());
        let get = |n: &str| got.iter().find(|v| v.name == n).unwrap_or_else(|| panic!("missing {n}"));
        assert_eq!((get("McpCsv.Nivel").data_type.as_str(), get("McpCsv.Nivel").address.as_deref()), ("INT", Some("%MW201")));
        assert_eq!(get("McpCsv.Temp").data_type, "REAL");
        assert_eq!(get("McpCsv.Interno.Consigna").source, "Internal");
        assert_eq!(get("McpCsv.Interno.Consigna").description.as_deref(), Some("Consigna «año» ñ ó"), "accented characters in OEM");
        assert_eq!(get("McpCsv.Marcha").extra.get("Alarms").map(String::as_str), Some("1"));
        assert_eq!(get("McpCsv.Interno.Extra").data_type, "DINT");
        assert_eq!(get("McpCsv.Interno.Factor").data_type, "REAL", "untouched without replace_existing");

        let after = BuildOps::build_project(&b, p).unwrap();
        eprintln!("build: original had {}/{}, with imported variables {}/{}", before.0, before.1, after.errors, after.warnings);
        for m in &after.messages {
            eprintln!("  {m:?}");
        }
        assert_eq!(after.errors, before.0, "{:?}", after.messages);
        ProjectOps::close(&b, p, true).unwrap();
        std::fs::copy(&csv, std::env::temp_dir().join("vijeo-mcp-live").join("ultimo-import.csv")).ok();
    }

    /// equipment_add on the Modbus example (ModbusTCP driver with M221_Controller): another PLC on ModbusTCP with IP and
    /// Unit ID, a new Modbus (RTU) driver with custom names, error cases (IP on a serial device: rolled back; invalid name;
    /// nonexistent driver; duplicate name), saved copy retains addresses and builds like the original. Also tests adding
    /// a Modbus TCP driver from scratch in a new project.
    #[test]
    fn live_equipment_add() {
        use vijeo_core::{EquipmentAddRequest, EquipmentAddResult};
        let Some(src) = modbus() else { return };
        let b = backend();
        let base = b.build().unwrap().build_file(&src, None).unwrap();
        let errs = |m: &[vijeo_core::BuildMessage]| {
            let mut v: Vec<_> = m.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).map(|m| m.code).collect();
            v.sort();
            v
        };
        let tops = b.targets().unwrap();
        let add = |v: serde_json::Value| -> vijeo_core::VijeoResult<EquipmentAddResult> {
            let req: EquipmentAddRequest = serde_json::from_value(v).unwrap();
            let r = tops.add_equipment(&req);
            eprintln!("{r:#?}");
            r
        };
        let info = b.projects().unwrap().open(&src).unwrap();
        let (p, target) = (info.id, info.targets[0].name.clone());

        let r = add(serde_json::json!({"project": p.0, "target": target, "driver": "modbustcp", "name": "PLC2", "ip_address": "172.20.10.170", "unit_id": 3})).unwrap();
        assert!(!r.created_driver);
        assert_eq!((r.equipment.as_str(), r.driver.name.as_str()), ("PLC2", "ModbusTCP"));
        let e = r.driver.equipment.iter().find(|e| e.name == "PLC2").unwrap();
        assert_eq!((e.ip_address.as_deref(), e.unit_id, e.port), (Some("172.20.10.170"), Some(3), Some(502)), "{e:?}");
        assert!(r.driver.equipment.iter().any(|e| e.name == "M221_Controller"));

        let r = add(serde_json::json!({"project": p.0, "target": target, "driver": "Modbus (RTU)", "driver_name": "SerieRTU", "name": "Variador1"})).unwrap();
        assert!(r.created_driver);
        assert_eq!((r.driver.name.as_str(), r.equipment.as_str()), ("SerieRTU", "Variador1"));
        // `Schneider_ModBus_PDL_ModBus_SIO`.
        assert!(r.driver.driver_id.as_deref().is_some_and(|d| d.to_lowercase().contains("modbus") && d.contains("SIO")), "{:?}", r.driver.driver_id);

        let count = || -> usize { b.config().unwrap().project_config(p, Some(&target)).map(|c| c.targets[0].drivers.iter().map(|d| d.equipment.len()).sum()).unwrap_or(0) };
        let before = count();
        let e = add(serde_json::json!({"project": p.0, "target": target, "driver": "SerieRTU", "name": "Variador2", "ip_address": "10.0.0.1"})).unwrap_err();
        assert_eq!(e.code(), "invalid_argument", "{e}");
        for (v, field) in [
            (serde_json::json!({"project": p.0, "target": target, "driver": "ModbusTCP", "name": "PLC 3"}), "name"),
            (serde_json::json!({"project": p.0, "target": target, "driver": "zzz-no-existe"}), "driver"),
            (serde_json::json!({"project": p.0, "target": target, "driver": "ModbusTCP", "name": "plc2"}), "name"),
            (serde_json::json!({"project": p.0, "target": target, "driver": "ModbusTCP", "ip_address": "300.1.1.1"}), "ip_address"),
        ] {
            let e = add(v).unwrap_err();
            assert!(e.to_string().contains(field), "{field}: {e}");
        }
        assert_eq!(count(), before, "an error left extra equipment behind");

        let dir = work_dir("equipment_add");
        let vdz = dir.join("McpEquipos.vdz");
        b.projects().unwrap().save(p, Some(&vdz), true).unwrap();
        b.projects().unwrap().close(p, false).unwrap();
        let cfg = b.config().unwrap().file_config(&vdz, None).unwrap();
        eprintln!("{:#?}", cfg.targets[0].drivers);
        let plc2 = cfg.targets[0].drivers.iter().flat_map(|d| &d.equipment).find(|e| e.name == "PLC2").expect("PLC2 in .vdz");
        assert_eq!((plc2.ip_address.as_deref(), plc2.unit_id), (Some("172.20.10.170"), Some(3)));
        assert!(cfg.targets[0].drivers.iter().any(|d| d.name == "SerieRTU" && d.equipment.iter().any(|e| e.name == "Variador1")));
        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("original: {:?}\ncopy: {:?}", base.messages, built.messages);
        assert_eq!(errs(&built.messages), errs(&base.messages));

        // New project: Modbus TCP from scratch (offered by New Driver because the target does not have it).
        let nuevo = dir.join("McpNuevoEquipos.vdz");
        let model: vijeo_core::ModelSelector = serde_json::from_value(serde_json::json!({"model": "HMIGTO5310"})).unwrap();
        let p2 = b.projects().unwrap().new_project("McpNuevoEquipos", &nuevo, true, "HMI1", &model).unwrap().id;
        let r = add(serde_json::json!({"project": p2.0, "target": "HMI1", "driver": "Modbus TCP", "driver_name": "Red", "name": "PLC1", "ip_address": "192.168.1.10", "unit_id": 1}));
        let r = r.unwrap();
        assert!(r.created_driver);
        let e = &r.driver.equipment[0];
        assert_eq!((r.driver.name.as_str(), e.name.as_str(), e.ip_address.as_deref(), e.unit_id), ("Red", "PLC1", Some("192.168.1.10"), Some(1)), "{:?}", r.driver);
        b.projects().unwrap().close(p2, true).unwrap();
        b.shutdown().unwrap();
    }

    /// vdz_copy, vdz_rename, and vdz_delete without Vijeo on the Modbus example; then Vijeo opens the renamed copy
    /// with its new name and builds it with the original's errors. Delete sends our test .vdz to the Recycle Bin.
    #[test]
    fn live_vdz_files() {
        let Some(src) = modbus() else { return };
        let b = backend();
        let errs = |m: &[vijeo_core::BuildMessage]| {
            let mut v: Vec<_> = m.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).map(|m| m.code).collect();
            v.sort();
            v
        };
        let base = b.build().unwrap().build_file(&src, None).unwrap();
        let dir = work_dir("vdz_files");
        let files = b.files().unwrap();
        let (a, c) = (dir.join("McpCopia.vdz"), dir.join("McpRenombrado.vdz"));
        let _ = std::fs::remove_file(&c);
        let r = files.copy_vdz(&src, &a, None, true).unwrap();
        eprintln!("{r:?}");
        assert_eq!(r.name, "McpCopia");
        let r = files.rename_vdz(&a, Some(&c), Some("McpProyecto2"), false).unwrap();
        eprintln!("{r:?}");
        assert!(r.name == "McpProyecto2" && !a.exists() && c.exists());
        let info = b.projects().unwrap().open(&c).unwrap();
        eprintln!("opened: {} {:?}", info.name, info.path);
        assert_eq!(info.name, "McpProyecto2");
        b.projects().unwrap().close(info.id, false).unwrap();
        let built = b.build().unwrap().build_file(&c, None).unwrap();
        assert_eq!(errs(&built.messages), errs(&base.messages));
        // Open in the MCP: neither rename nor delete is allowed.
        let info = b.projects().unwrap().open(&c).unwrap();
        assert_eq!(files.delete_vdz(&c).unwrap_err().code(), "refused");
        assert_eq!(files.rename_vdz(&c, None, Some("Otro"), false).unwrap_err().code(), "refused");
        b.projects().unwrap().close(info.id, false).unwrap();
        let gone = dir.join("McpBorrar.vdz");
        files.copy_vdz(&src, &gone, None, true).unwrap();
        let r = files.delete_vdz(&gone).unwrap();
        eprintln!("{r:?}");
        assert!(!gone.exists());
        b.shutdown().unwrap();
    }

    /// Variables of each target as exported by Vijeo in the open project's XML (reference for offline reads).
    fn xml_variables(b: &std::sync::Arc<dyn vijeo_core::Backend>, p: vijeo_core::ProjectId, dir: &std::path::Path) -> Vec<vijeo_core::VariableInfo> {
        let out = b.reports().unwrap().export_xml(p, &dir.join("xml"), true).unwrap();
        let text = vijeo_backend_vd63::reports::decode_text(&std::fs::read(&out.path).unwrap());
        let doc = vijeo_backend_vd63::vxml::parse(&text).unwrap();
        vijeo_backend_vd63::vxml::targets(&doc).into_iter().flat_map(vijeo_backend_vd63::vxml::variables).collect()
    }

    /// vdz_variable_edit on a copy of the Modbus example, without Vijeo: new folders and variables (internal and external
    /// of various types), edits (address, description, bytes), and a delete. Then Vijeo: the copy builds with the original's
    /// errors; when opened, its XML matches what was written; and what Vijeo saves re-reads identically offline.
    #[test]
    fn live_offline_variables() {
        use vijeo_core::{VariableInfo, VariablesEditRequest};
        let Some(src) = modbus() else { return };
        let b = backend();
        let errs = |m: &[vijeo_core::BuildMessage]| {
            let mut v: Vec<_> = m.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).map(|m| m.code).collect();
            v.sort();
            v
        };
        let base = b.build().unwrap().build_file(&src, None).unwrap();
        let dir = work_dir("offline_variables");
        let vdz = dir.join("McpVariables.vdz");
        let cfg = b.offline_variables().unwrap();
        let req: VariablesEditRequest = serde_json::from_value(serde_json::json!({
            "path": src, "save_as": vdz, "overwrite": true,
            "edits": [
                {"op": "add_folder", "path": "Mcp.Sub"},
                {"op": "add", "name": "Mcp.Contador", "data_type": "INT", "initial_value": -5, "description": "de prueba"},
                {"op": "add", "name": "Mcp.Sub.Marcha", "data_type": "BOOL", "source": "External", "address": "%M300"},
                {"op": "add", "name": "Mcp.Nivel", "data_type": "REAL", "initial_value": 1.5},
                {"op": "add", "name": "Mcp.Texto", "data_type": "STRING", "initial_value": "hola", "string_bytes": 16},
                {"op": "add", "name": "McpRaiz", "data_type": "DINT"},
                {"op": "add", "name": "Mcp.Largo", "data_type": "UDINT", "source": "External", "address": "%MD500"},
                {"op": "add", "name": "MyController.Energy.iNueva", "data_type": "UINT", "source": "External", "address": "%MW400"},
                {"op": "set", "name": "MyController.Energy.iTimeSec", "address": "%MW99", "description": "segundos"},
                {"op": "set", "name": "sRefStringForComErrCodes", "string_bytes": 30},
                {"op": "add", "name": "Mcp.Borrable", "data_type": "DINT"},
                {"op": "delete", "name": "Mcp.Borrable"}
            ]
        }))
        .unwrap();
        let t = std::time::Instant::now();
        let r = cfg.edit_file_variables(&req).unwrap();
        eprintln!("{:?} in {:?}\n{:#?}", r.changes, t.elapsed(), r.variables);
        assert!(r.written && r.variables.len() == 9, "{r:?}");
        // Deleting a variable used by screens is refused without force.
        let used: VariablesEditRequest =
            serde_json::from_value(serde_json::json!({"path": vdz, "dry_run": true, "edits": [{"op": "delete", "name": "MyController.Energy.reTotalEnergy"}]})).unwrap();
        let e = cfg.edit_file_variables(&used).unwrap_err();
        eprintln!("{e}");
        assert!(e.code() == "invalid_argument" && e.to_string().contains("Panel"), "{e}");

        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("original: {:?}\ncopy: {:?}", base.messages, built.messages);
        assert_eq!(errs(&built.messages), errs(&base.messages));

        let offline = cfg.file_variables(&vdz, None, true, false).unwrap();
        let info = b.projects().unwrap().open(&vdz).unwrap();
        let xml = xml_variables(&b, info.id, &dir);
        let by = |all: &[VariableInfo], n: &str| all.iter().find(|v| v.name == n).cloned();
        for n in ["Mcp.Contador", "Mcp.Sub.Marcha", "Mcp.Nivel", "Mcp.Texto", "McpRaiz", "Mcp.Largo", "MyController.Energy.iNueva", "MyController.Energy.iTimeSec", "sRefStringForComErrCodes"] {
            let (x, o) = (by(&xml, n), by(&offline, n));
            eprintln!("{n}\n  XML:     {x:?}\n  offline: {o:?}");
            let (x, o) = (x.unwrap_or_else(|| panic!("{n} not found in XML")), o.unwrap());
            assert_eq!((&x.data_type, &x.source, &x.address), (&o.data_type, &o.source, &o.address), "{n}");
            assert_eq!(x.description.as_deref().map(str::trim), o.description.as_deref().map(str::trim), "{n}");
            for k in ["ScanGroup", "InitialValue", "NoOfBytes"] {
                assert_eq!(x.extra.get(k), o.extra.get(k), "{n} {k}");
            }
        }
        assert!(by(&xml, "Mcp.Borrable").is_none() && by(&xml, "xRTCSyncDone").is_some());
        assert_eq!(xml.len(), cfg.file_variables(&vdz, None, false, false).unwrap().len());

        // What Vijeo saves re-reads identically offline.
        let resaved = dir.join("McpVariablesVijeo.vdz");
        b.projects().unwrap().save(info.id, Some(&resaved), true).unwrap();
        b.projects().unwrap().close(info.id, false).unwrap();
        let again = cfg.file_variables(&resaved, None, true, false).unwrap();
        let json = |v: &[VariableInfo]| serde_json::to_value(v).unwrap();
        assert_eq!(json(&again), json(&offline));
        b.shutdown().unwrap();
    }

    /// Offline alarms (`alarm` in add/set, `delete_alarm`) on a copy of the Modbus example: new alarms (external with
    /// group, When Low, and severity; internal default), message and severity changes, enabling the example's disabled
    /// alarm, disabling, removing, and deleting a variable with an alarm. The copy builds with the original's errors;
    /// in Vijeo's exported XML every alarm matches what the MCP reads, and what Vijeo saves re-reads identically.
    #[test]
    fn live_offline_alarms() {
        use vijeo_core::{VariableInfo, VariablesEditRequest};
        let Some(src) = modbus() else { return };
        let b = backend();
        let errs = |m: &[vijeo_core::BuildMessage]| {
            let mut v: Vec<_> = m.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).map(|m| m.code).collect();
            v.sort();
            v
        };
        let base = b.build().unwrap().build_file(&src, None).unwrap();
        let dir = work_dir("offline_alarms");
        let vdz = dir.join("McpAlarmasModbus.vdz");
        let cfg = b.offline_variables().unwrap();
        let a = "MyController.Alarms";
        let req: VariablesEditRequest = serde_json::from_value(serde_json::json!({
            "path": src, "save_as": vdz, "overwrite": true,
            "edits": [
                {"op": "add", "name": "Mcp.AlarmaExterna", "data_type": "BOOL", "source": "External", "address": "%M300",
                 "alarm": {"message": "Alarma MCP por bajo ñ", "trigger": "when low", "severity": 7, "group": "Motor1"}},
                {"op": "add", "name": "McpAlarmaInterna", "data_type": "BOOL", "alarm": {"message": "Alarma MCP interna"}},
                {"op": "set", "name": format!("{a}.xAlarmEStop_1"), "alarm": {"message": "Paro de emergencia (MCP)", "severity": 3}},
                {"op": "set", "name": format!("{a}.xAlarmMcbTripMotor_3"), "alarm": {"enabled": true}},
                {"op": "set", "name": format!("{a}.xAlarmEStop_2"), "description": "desactivada por el MCP", "alarm": {"enabled": false}},
                {"op": "set", "name": format!("{a}.xAlarmFeedbackMotor_1"), "alarm": {"group": "None", "trigger": "when low"}},
                {"op": "delete_alarm", "name": format!("{a}.xAlarmMcbMotor_1")},
                {"op": "add", "name": "Mcp.Borrable", "data_type": "BOOL", "alarm": {"message": "se borra"}},
                {"op": "delete", "name": "Mcp.Borrable"}
            ]
        }))
        .unwrap();
        let r = cfg.edit_file_variables(&req).unwrap();
        eprintln!("{:#?}\n{:#?}", r.changes, r.variables);
        assert!(r.written, "{r:?}");
        // BOOL only.
        let numeric: VariablesEditRequest = serde_json::from_value(serde_json::json!({"path": vdz, "dry_run": true, "edits": [{"op": "set", "name": "MyController.Energy.iTimeSec", "alarm": {"message": "x"}}]})).unwrap();
        assert!(cfg.edit_file_variables(&numeric).unwrap_err().to_string().contains("BOOL"));

        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("original: {:?}\ncopy: {:?}", base.messages, built.messages);
        assert_eq!(errs(&built.messages), errs(&base.messages));

        let offline = cfg.file_variables(&vdz, None, true, false).unwrap();
        let info = b.projects().unwrap().open(&vdz).unwrap();
        let xml = xml_variables(&b, info.id, &dir);
        let by = |all: &[VariableInfo], n: &str| all.iter().find(|v| v.name == n).cloned();
        let alarm = |v: &VariableInfo| v.extra.iter().filter(|(k, _)| k.starts_with("Alarm")).map(|(k, v)| (k.clone(), v.clone())).collect::<Vec<_>>();
        let mut alarms = 0;
        for o in &offline {
            let x = by(&xml, &o.name).unwrap_or_else(|| panic!("{} not found in XML", o.name));
            assert_eq!(alarm(&x), alarm(o), "{}", o.name);
            alarms += o.extra.contains_key("Alarm") as usize;
        }
        assert_eq!(xml.len(), cfg.file_variables(&vdz, None, false, false).unwrap().len());
        let get = |n: &str, k: &str| by(&xml, n).and_then(|v| v.extra.get(k).cloned());
        assert_eq!(get("Mcp.AlarmaExterna", "AlarmTriggerCondition").as_deref(), Some("When Low"));
        assert_eq!(get("Mcp.AlarmaExterna", "AlarmMessage").as_deref(), Some("Alarma MCP por bajo ñ"));
        assert_eq!(get(&format!("{a}.xAlarmEStop_1"), "AlarmSeverity").as_deref(), Some("3"));
        assert_eq!(get(&format!("{a}.xAlarmMcbTripMotor_3"), "Alarm").as_deref(), Some("Enabled"));
        assert_eq!(get(&format!("{a}.xAlarmEStop_2"), "Alarm").as_deref(), Some("Disabled"));
        assert_eq!(get(&format!("{a}.xAlarmMcbMotor_1"), "Alarm"), None);
        eprintln!("{alarms} matching alarms in XML");

        // What Vijeo saves re-reads identically offline.
        let resaved = dir.join("McpAlarmasVijeo.vdz");
        b.projects().unwrap().save(info.id, Some(&resaved), true).unwrap();
        b.projects().unwrap().close(info.id, false).unwrap();
        let again = cfg.file_variables(&resaved, None, true, false).unwrap();
        let json = |v: &[VariableInfo]| serde_json::to_value(v).unwrap();
        assert_eq!(json(&again), json(&offline));
        b.shutdown().unwrap();
    }

    /// Offline cross-references: on a copy of the Modbus example, force-deletes a variable used by a screen; the
    /// resulting broken links match what Vijeo flags when building.
    #[test]
    fn live_offline_broken_links() {
        use vijeo_core::VariablesEditRequest;
        let Some(src) = modbus() else { return };
        let b = backend();
        let cfg = b.offline_variables().unwrap();
        let dir = work_dir("offline_broken");
        let vdz = dir.join("McpRotas.vdz");
        std::fs::copy(&src, &vdz).unwrap();
        let before = cfg.file_usage(&vdz, None, false).unwrap();
        assert!(before.broken.is_empty(), "{:?}", before.broken);
        let gone = "MyController.Energy.reTotalEnergy";
        let at = before.references.iter().find(|r| r.variable == gone).unwrap().references.clone();
        eprintln!("{gone}: {at:?}");
        let req: VariablesEditRequest = serde_json::from_value(serde_json::json!({"path": vdz, "edits": [{"op": "delete", "name": gone, "force": true}]})).unwrap();
        cfg.edit_file_variables(&req).unwrap();
        let after = cfg.file_usage(&vdz, None, false).unwrap();
        eprintln!("broken: {:#?}", after.broken);
        let locations: Vec<&str> = after.broken.iter().map(|l| l.location.as_str()).collect();
        assert!(at.iter().all(|l| locations.contains(&l.as_str())), "{at:?} / {locations:?}");
        assert!(after.broken.iter().all(|l| l.name == "reTotalEnergy"));

        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        let errors: Vec<&vijeo_core::BuildMessage> = built.messages.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).collect();
        eprintln!("{errors:#?}");
        assert!(!errors.is_empty());
        assert!(errors.iter().any(|m| m.text.contains("reTotalEnergy") || m.text.contains("TotalEnergy")), "{errors:?}");
        b.shutdown().unwrap();
    }

    /// Offline variable rename (`vdz_variable_edit` with `rename`) on a copy of the Modbus example: one on a screen,
    /// one in a global action and its script, and the interlock variable (at root). The copy builds with the original's
    /// errors and, in Vijeo's exported XML, every new name appears in the exact same places as the old name; the script
    /// uses the new names. Renaming an indirect reference parameter is refused.
    #[test]
    fn live_offline_rename_variables() {
        use vijeo_core::VariablesEditRequest;
        let Some(src) = modbus() else { return };
        let b = backend();
        let cfg = b.offline_variables().unwrap();
        let dir = work_dir("offline_rename");
        let vdz = dir.join("McpRenombrar.vdz");
        std::fs::copy(&src, &vdz).unwrap();
        let errs = |m: &[vijeo_core::BuildMessage]| {
            let mut v: Vec<_> = m.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).map(|m| m.code).collect();
            v.sort();
            v
        };
        let base = b.build().unwrap().build_file(&src, None).unwrap();
        let pairs = [("MyController.Energy.reTotalEnergy", "reEnergiaTotal"), ("MyController.DateAndTime.iGetRTCSec", "iSegundosRTC"), ("xRTCSyncDone", "xSincronizado")];
        let edits: Vec<serde_json::Value> = pairs.iter().map(|(n, l)| serde_json::json!({"op": "rename", "name": n, "new_name": l})).collect();
        let req: VariablesEditRequest = serde_json::from_value(serde_json::json!({"path": vdz, "edits": edits})).unwrap();
        let r = cfg.edit_file_variables(&req).unwrap();
        eprintln!("{:#?}", r.changes);
        assert!(r.written && r.changes.len() == 3, "{r:?}");
        let indirect: VariablesEditRequest =
            serde_json::from_value(serde_json::json!({"path": vdz, "dry_run": true, "edits": [{"op": "rename", "name": "sRefStringForComErrCodes", "new_name": "sRef"}]})).unwrap();
        let e = cfg.edit_file_variables(&indirect).unwrap_err();
        assert!(e.to_string().contains("indirect reference"), "{e}");

        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("original: {:?}\nrenamed: {:?}", base.messages, built.messages);
        assert_eq!(errs(&built.messages), errs(&base.messages));

        let info = b.projects().unwrap().open(&vdz).unwrap();
        let out = b.reports().unwrap().export_xml(info.id, &dir.join("export"), true).unwrap();
        b.projects().unwrap().close(info.id, false).unwrap();
        let text = std::fs::read_to_string(&out.path).unwrap();
        let doc = vijeo_backend_vd63::vxml::parse(&text).unwrap();
        let xref = |doc: &roxmltree::Document, n: &str| -> Vec<String> {
            vijeo_backend_vd63::vxml::targets(doc).into_iter().flat_map(vijeo_backend_vd63::vxml::cross_references).filter(|r| r.variable == n).flat_map(|r| r.references).collect()
        };
        let orig_text = vijeo_backend_vd63::reports::decode_text(&std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/xml/Compact_Modbus SL_M221 Book.vxml")).unwrap());
        let orig = vijeo_backend_vd63::vxml::parse(&orig_text).unwrap();
        for (old, leaf) in pairs {
            let new = match old.rsplit_once('.') {
                Some((p, _)) => format!("{p}.{leaf}"),
                None => leaf.to_owned(),
            };
            let (was, now) = (xref(&orig, old), xref(&doc, &new));
            eprintln!("{old}: {was:?}\n{new}: {now:?}");
            assert!(!was.is_empty());
            assert_eq!(now, was, "{new}");
            assert!(xref(&doc, old).is_empty());
        }
        let scripts: Vec<String> = vijeo_backend_vd63::vxml::targets(&doc).into_iter().flat_map(vijeo_backend_vd63::vxml::scripts).map(|s| s.2).collect();
        assert!(scripts.iter().any(|s| s.contains("MyController.DateAndTime.iSegundosRTC")) && !scripts.iter().any(|s| s.contains("iGetRTCSec")), "{scripts:?}");
        b.shutdown().unwrap();
    }

    /// Offline variable folder rename (`rename_folder`) on a copy of the Modbus example: `MyController.Energy`
    /// (Energy screen) and `MyController.DateAndTime` (global action with script, smart objects). The copy builds with
    /// the original's errors and, in Vijeo's XML, every variable inside appears under its new path in the same places
    /// as in the original. With `MyController` (dry_run) it also updates the indirect templates of `wRefComErrorCode`.
    #[test]
    fn live_offline_rename_folders() {
        use vijeo_core::VariablesEditRequest;
        let Some(src) = modbus() else { return };
        let b = backend();
        let cfg = b.offline_variables().unwrap();
        let dir = work_dir("offline_rename_folders");
        let vdz = dir.join("McpCarpetasVar.vdz");
        std::fs::copy(&src, &vdz).unwrap();
        let errs = |m: &[vijeo_core::BuildMessage]| {
            let mut v: Vec<_> = m.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).map(|m| m.code).collect();
            v.sort();
            v
        };
        let base = b.build().unwrap().build_file(&src, None).unwrap();
        let pairs = [("MyController.Energy", "Energia"), ("MyController.DateAndTime", "FechaHora")];
        let edits: Vec<serde_json::Value> = pairs.iter().map(|(p, n)| serde_json::json!({"op": "rename_folder", "path": p, "new_name": n})).collect();
        let req: VariablesEditRequest = serde_json::from_value(serde_json::json!({"path": vdz, "edits": edits})).unwrap();
        let r = cfg.edit_file_variables(&req).unwrap();
        eprintln!("{:#?}", r.changes);
        assert!(r.written && r.changes.len() == 2, "{r:?}");
        let root: VariablesEditRequest =
            serde_json::from_value(serde_json::json!({"path": vdz, "dry_run": true, "edits": [{"op": "rename_folder", "path": "MyController", "new_name": "Ctl"}]})).unwrap();
        let r_root = cfg.edit_file_variables(&root).unwrap();
        assert!(
            !r_root.written && r_root.changes.iter().any(|c| c.contains("MyController → Ctl") && c.contains("indirect template(s) updated")),
            "{r_root:?}"
        );

        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        assert_eq!(errs(&built.messages), errs(&base.messages), "{:?}", built.messages);

        let info = b.projects().unwrap().open(&vdz).unwrap();
        let out = b.reports().unwrap().export_xml(info.id, &dir.join("export"), true).unwrap();
        b.projects().unwrap().close(info.id, false).unwrap();
        let text = std::fs::read_to_string(&out.path).unwrap();
        let doc = vijeo_backend_vd63::vxml::parse(&text).unwrap();
        let orig_text = vijeo_backend_vd63::reports::decode_text(&std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/xml/Compact_Modbus SL_M221 Book.vxml")).unwrap());
        let orig = vijeo_backend_vd63::vxml::parse(&orig_text).unwrap();
        let refs = |doc: &roxmltree::Document| -> std::collections::BTreeMap<String, Vec<String>> {
            vijeo_backend_vd63::vxml::targets(doc).into_iter().flat_map(vijeo_backend_vd63::vxml::cross_references).map(|r| (r.variable, r.references)).collect()
        };
        let (was, now) = (refs(&orig), refs(&doc));
        let mut checked = 0;
        for (old, leaf) in pairs {
            let new = format!("MyController.{leaf}");
            for (n, w) in was.iter().filter(|(n, _)| n.starts_with(&format!("{old}."))) {
                let moved = format!("{new}{}", &n[old.len()..]);
                assert_eq!(now.get(&moved), Some(w), "{n} → {moved}");
                assert!(!now.contains_key(n), "{n}");
                checked += usize::from(!w.is_empty());
            }
        }
        eprintln!("{checked} referenced variables verified");
        assert!(checked >= 10);
        let scripts: Vec<String> = vijeo_backend_vd63::vxml::targets(&doc).into_iter().flat_map(vijeo_backend_vd63::vxml::scripts).map(|s| s.2).collect();
        assert!(scripts.iter().any(|s| s.contains("MyController.FechaHora.iGetRTCHour")) && !scripts.iter().any(|s| s.contains("DateAndTime")), "{scripts:?}");
        b.shutdown().unwrap();
    }

    /// Offline variable move (`move`) on a copy of the Modbus example: between two folders (`reTotalEnergy`, Energy
    /// screen), from root to a new folder (`xRTCSyncDone`, global action interlock and bit), and from a folder to root
    /// (`iGetRTCSec`, action trigger and script, smart object). The copy builds with the original's errors and, in
    /// Vijeo's XML, every variable appears under its new name in the same places.
    #[test]
    fn live_offline_move_variables() {
        use vijeo_core::VariablesEditRequest;
        let Some(src) = modbus() else { return };
        let b = backend();
        let cfg = b.offline_variables().unwrap();
        let dir = work_dir("offline_move");
        let vdz = dir.join("McpMover.vdz");
        std::fs::copy(&src, &vdz).unwrap();
        let errs = |m: &[vijeo_core::BuildMessage]| {
            let mut v: Vec<_> = m.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).map(|m| m.code).collect();
            v.sort();
            v
        };
        let base = b.build().unwrap().build_file(&src, None).unwrap();
        let moves = [
            ("MyController.Energy.reTotalEnergy", "MyController.DateAndTime", "MyController.DateAndTime.reTotalEnergy"),
            ("xRTCSyncDone", "Mcp.Sub", "Mcp.Sub.xRTCSyncDone"),
            ("MyController.DateAndTime.iGetRTCSec", "", "iGetRTCSec"),
            // On the Start screen this appears as a placeholder `${F,…}.{F,…}$.{T,…}`.
            ("MyController.System.xStatManMode", "MyController.Energy", "MyController.Energy.xStatManMode"),
        ];
        let edits: Vec<serde_json::Value> = moves.iter().map(|(n, to, _)| serde_json::json!({"op": "move", "name": n, "to": to})).collect();
        let req: VariablesEditRequest = serde_json::from_value(serde_json::json!({"path": vdz, "edits": edits})).unwrap();
        let r = cfg.edit_file_variables(&req).unwrap();
        eprintln!("{:#?}", r.changes);
        assert!(r.written && r.changes.len() == 4, "{r:?}");

        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        assert_eq!(errs(&built.messages), errs(&base.messages), "{:?}", built.messages);

        let info = b.projects().unwrap().open(&vdz).unwrap();
        let out = b.reports().unwrap().export_xml(info.id, &dir.join("export"), true).unwrap();
        b.projects().unwrap().close(info.id, false).unwrap();
        let text = std::fs::read_to_string(&out.path).unwrap();
        let doc = vijeo_backend_vd63::vxml::parse(&text).unwrap();
        let orig_text = vijeo_backend_vd63::reports::decode_text(&std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/xml/Compact_Modbus SL_M221 Book.vxml")).unwrap());
        let orig = vijeo_backend_vd63::vxml::parse(&orig_text).unwrap();
        let xref = |doc: &roxmltree::Document, n: &str| -> Option<Vec<String>> {
            vijeo_backend_vd63::vxml::targets(doc).into_iter().flat_map(vijeo_backend_vd63::vxml::cross_references).find(|r| r.variable == n).map(|r| r.references)
        };
        for (old, _, new) in moves {
            let (was, now) = (xref(&orig, old).unwrap(), xref(&doc, new));
            eprintln!("{old}: {was:?}\n{new}: {now:?}");
            assert!(!was.is_empty());
            assert_eq!(now.as_ref(), Some(&was), "{new}");
            assert!(xref(&doc, old).is_none(), "{old} no longer exists");
        }
        let scripts: Vec<String> = vijeo_backend_vd63::vxml::targets(&doc).into_iter().flat_map(vijeo_backend_vd63::vxml::scripts).map(|s| s.2).collect();
        assert!(scripts.iter().any(|s| s.contains("iGetRTCSec.getIntValue()")) && !scripts.iter().any(|s| s.contains("DateAndTime.iGetRTCSec")), "{scripts:?}");
        b.shutdown().unwrap();
    }

    /// Offline variable folder move (`move_folder`) on a copy of the Modbus example: `MyController.Energy` into
    /// `MyController.DateAndTime`, that folder (with the former inside) to root, and `MyController.System` into a new folder.
    /// The copy builds with the original's errors and, in Vijeo's XML, every variable inside appears under its new path
    /// in the same places as in the original.
    #[test]
    fn live_offline_move_folders() {
        use vijeo_core::VariablesEditRequest;
        let Some(src) = modbus() else { return };
        let b = backend();
        let cfg = b.offline_variables().unwrap();
        let dir = work_dir("offline_move_folders");
        let vdz = dir.join("McpMoverCarpetas.vdz");
        std::fs::copy(&src, &vdz).unwrap();
        let errs = |m: &[vijeo_core::BuildMessage]| {
            let mut v: Vec<_> = m.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).map(|m| m.code).collect();
            v.sort();
            v
        };
        let base = b.build().unwrap().build_file(&src, None).unwrap();
        let moves = [("MyController.Energy", "MyController.DateAndTime"), ("MyController.DateAndTime", ""), ("MyController.System", "Mcp.Sub")];
        let edits: Vec<serde_json::Value> = moves.iter().map(|(p, to)| serde_json::json!({"op": "move_folder", "path": p, "to": to})).collect();
        let req: VariablesEditRequest = serde_json::from_value(serde_json::json!({"path": vdz, "edits": edits})).unwrap();
        let r = cfg.edit_file_variables(&req).unwrap();
        eprintln!("{:#?}", r.changes);
        assert!(r.written && r.changes.len() == 3, "{r:?}");

        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        assert_eq!(errs(&built.messages), errs(&base.messages), "{:?}", built.messages);

        let info = b.projects().unwrap().open(&vdz).unwrap();
        let out = b.reports().unwrap().export_xml(info.id, &dir.join("export"), true).unwrap();
        b.projects().unwrap().close(info.id, false).unwrap();
        let text = std::fs::read_to_string(&out.path).unwrap();
        let doc = vijeo_backend_vd63::vxml::parse(&text).unwrap();
        let orig_text = vijeo_backend_vd63::reports::decode_text(&std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/xml/Compact_Modbus SL_M221 Book.vxml")).unwrap());
        let orig = vijeo_backend_vd63::vxml::parse(&orig_text).unwrap();
        let refs = |doc: &roxmltree::Document| -> std::collections::BTreeMap<String, Vec<String>> {
            vijeo_backend_vd63::vxml::targets(doc).into_iter().flat_map(vijeo_backend_vd63::vxml::cross_references).map(|r| (r.variable, r.references)).collect()
        };
        let (was, now) = (refs(&orig), refs(&doc));
        // Final path of each variable in the moved folders.
        let final_name = |n: &str| -> Option<String> {
            [("MyController.Energy.", "DateAndTime.Energy."), ("MyController.DateAndTime.", "DateAndTime."), ("MyController.System.", "Mcp.Sub.System.")]
                .iter()
                .find_map(|(o, f)| n.strip_prefix(o).map(|rest| format!("{f}{rest}")))
        };
        let mut checked = 0;
        for (n, w) in &was {
            let Some(moved) = final_name(n) else { continue };
            assert_eq!(now.get(&moved), Some(w), "{n} → {moved}");
            assert!(!now.contains_key(n), "{n}");
            checked += usize::from(!w.is_empty());
        }
        eprintln!("{checked} referenced variables verified");
        assert!(checked >= 15);
        let scripts: Vec<String> = vijeo_backend_vd63::vxml::targets(&doc).into_iter().flat_map(vijeo_backend_vd63::vxml::scripts).map(|s| s.2).collect();
        assert!(scripts.iter().any(|s| s.contains("Sys.setTime(DateAndTime.iGetRTCHour")) && !scripts.iter().any(|s| s.contains("MyController.DateAndTime")), "{scripts:?}");
        b.shutdown().unwrap();
    }

    /// Offline variables on a two-target project (`McpDosTargets.vdz` in `docs/`, created with Vijeo: `Comun` in
    /// both targets with different types): edits both targets in a copy, the copy builds with no errors, its XML
    /// matches what was written (also when read from the open project), and what Vijeo saves re-reads identically.
    #[test]
    fn live_offline_variables_two_targets() {
        use vijeo_core::{VariableInfo, VariablesEditRequest};
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpDosTargets.vdz");
        if !src.is_file() {
            return;
        }
        let b = backend();
        let cfg = b.offline_variables().unwrap();
        let dir = work_dir("offline_two_targets");
        let vdz = dir.join("McpDosTargetsEdit.vdz");
        std::fs::copy(&src, &vdz).unwrap();
        // Without target it refuses (listing available targets).
        let no_target: VariablesEditRequest = serde_json::from_value(serde_json::json!({"path": vdz, "dry_run": true, "edits": [{"op": "add", "name": "X", "data_type": "INT"}]})).unwrap();
        let e = cfg.edit_file_variables(&no_target).unwrap_err();
        assert!(e.to_string().contains("Primero") && e.to_string().contains("Segundo"), "{e}");
        for (target, extra) in [("Segundo", "Dos"), ("Primero", "Uno")] {
            let req: VariablesEditRequest = serde_json::from_value(serde_json::json!({
                "path": vdz, "target": target,
                "edits": [
                    {"op": "add_folder", "path": format!("Mcp{extra}.Sub")},
                    {"op": "add", "name": format!("Mcp{extra}.Sub.Marcha"), "data_type": "BOOL"},
                    {"op": "add", "name": format!("Mcp{extra}.Nivel"), "data_type": "REAL", "initial_value": 1.5, "description": "de prueba"},
                    {"op": "add", "name": "McpComun", "data_type": "DINT", "initial_value": 7},
                    {"op": "set", "name": "Comun", "description": format!("comun de {target}")}
                ]
            }))
            .unwrap();
            let r = cfg.edit_file_variables(&req).unwrap();
            eprintln!("{target}: {:?}", r.changes);
            assert!(r.written && r.variables.iter().all(|v| v.target == target), "{r:?}");
        }
        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("build: {:?}", built.messages);
        assert_eq!(built.errors, 0, "{:?}", built.messages);

        let offline = cfg.file_variables(&vdz, None, true, false).unwrap();
        eprintln!("{offline:#?}");
        assert_eq!(offline.len(), 2 * (3 + 3));
        let info = b.projects().unwrap().open(&vdz).unwrap();
        let xml = xml_variables(&b, info.id, &dir);
        let key = |v: &VariableInfo| (v.target.clone(), v.name.clone());
        let row = |v: &VariableInfo| (key(v), v.data_type.clone(), v.source.clone(), v.description.as_deref().map(str::trim).map(str::to_owned), v.extra.get("InitialValue").cloned());
        let sorted = |all: &[VariableInfo]| {
            let mut v: Vec<_> = all.iter().map(row).collect();
            v.sort();
            v
        };
        assert_eq!(sorted(&xml), sorted(&offline));
        // With the project open: same result, and only one target when specified.
        let open = cfg.project_variables(info.id, None, true, false).unwrap();
        assert_eq!(sorted(&open), sorted(&offline));
        let second = cfg.project_variables(info.id, Some("segundo"), true, false).unwrap();
        assert!(second.len() == 6 && second.iter().all(|v| v.target == "Segundo"), "{second:?}");

        let resaved = dir.join("McpDosTargetsVijeo.vdz");
        b.projects().unwrap().save(info.id, Some(&resaved), true).unwrap();
        b.projects().unwrap().close(info.id, false).unwrap();
        let json = |v: &[VariableInfo]| serde_json::to_value(v).unwrap();
        assert_eq!(json(&cfg.file_variables(&resaved, None, true, false).unwrap()), json(&offline));
        b.shutdown().unwrap();
    }

    /// project_new/project_save report where the .vdz was saved, and project_show_in_vijeo refuses (without launching
    /// Vijeo) when the project name collides with one in Vijeo's list ("Samples", shipped in Vijeo-Manager).
    #[test]
    fn live_show_in_vijeo_refuses_existing_name() {
        let Some(src) = sample() else { return };
        let b = backend();
        let projects = b.projects().unwrap();
        let info = projects.open(&src).unwrap();
        projects.rename(info.id, "Samples").unwrap();
        let vdz = work_dir("show_in_vijeo").join("McpSamples.vdz");
        let saved = projects.save(info.id, Some(&vdz), true).unwrap();
        eprintln!("{:?}", saved.notes);
        assert!(saved.notes.iter().any(|n| n.contains("McpSamples.vdz") && n.contains("project_show_in_vijeo")), "{:?}", saved.notes);
        let e = projects.show_in_vijeo(None, Some(info.id)).unwrap_err();
        eprintln!("{e}");
        assert!(e.code() == "refused" && e.to_string().contains("\"Samples\""), "{e}");
        let e = projects.show_in_vijeo(Some(&vdz), None).unwrap_err();
        assert_eq!(e.code(), "refused", "{e}");
        projects.close(info.id, false).unwrap();
        b.shutdown().unwrap();
    }

    /// panel_create on the Hardwired example (base panels 1-4, 11, 12, 21, 51-54, 61): unnamed (Panel5), named,
    /// duplicate name (nothing created), and edge-case names (either created with that name or no stray panel left).
    /// Then populates "Motores" (with a button back to Start) and verifies the copy builds like the original.
    #[test]
    fn live_panel_create() {
        use vijeo_core::PanelInsertRequest;
        let Some(src) = sample() else { return };
        let b = backend();
        let base = b.build().unwrap().build_file(&src, None).unwrap();
        let errs = |m: &[vijeo_core::BuildMessage]| {
            let mut v: Vec<_> = m.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).map(|m| m.code).collect();
            v.sort();
            v
        };
        let info = b.projects().unwrap().open(&src).unwrap();
        let (p, target) = (info.id, info.targets[0].name.clone());
        let tops = b.targets().unwrap();
        let cfg = b.offline_panels().unwrap();
        let names = || -> Vec<String> { base_refs(cfg, p, &target) };
        let start = names();

        let c1 = tops.create_panel(p, &target, vijeo_core::PanelKind::Base, None).unwrap();
        eprintln!("{c1:?}");
        assert_eq!((c1.name.as_str(), c1.panel_id, c1.path.as_str()), ("Panel5", 5, "BP:\\Panel5"));
        let c2 = tops.create_panel(p, &target, vijeo_core::PanelKind::Base, Some("Motores")).unwrap();
        eprintln!("{c2:?}");
        assert_eq!((c2.name.as_str(), c2.panel_id, c2.path.as_str()), ("Motores", 6, "BP:\\Motores"));
        let dup = tops.create_panel(p, &target, vijeo_core::PanelKind::Base, Some("start")).unwrap_err();
        assert_eq!(dup.code(), "invalid_argument", "{dup}");
        let mut now = names();
        assert!(now.contains(&c1.path) && now.contains(&c2.path), "{now:?}");
        assert_eq!(now.len(), start.len() + 2, "{now:?}");
        // The first three used to be rejected by Vijeo (error 2003) and rolled back; now rejected by pre-validation.
        // "_Motor" was also rejected by Vijeo (2003, panel deleted): now also rejected by pre-validation.
        for weird in ["Mot ores", "1Motor", "Motor-2", "Válvula", "_Motor"] {
            let r = tops.create_panel(p, &target, vijeo_core::PanelKind::Base, Some(weird));
            eprintln!("\"{weird}\": {r:?}");
            let after = names();
            match r {
                Ok(c) => {
                    assert_eq!(c.name, weird);
                    assert_eq!(after.len(), now.len() + 1, "{after:?}");
                }
                Err(e) => assert_eq!(after.len(), now.len(), "\"{weird}\" was not created yet an extra panel remained: {e} / {after:?}"),
            }
            now = after;
        }

        let ins: PanelInsertRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "Motores",
            "items": [
                {"create": {"type": "text", "text": "Motores", "font": "large"}, "x": 20, "y": 10},
                {"create": {"type": "switch", "label": "Inicio", "on_touch": [{"op": "change_panel", "panel": "Start"}]}, "x": 20, "y": 60}
            ]
        }))
        .unwrap();
        let r = panels_insert(&b, &ins);
        assert_eq!(r.objects.len(), 2, "{:?}", r.objects);

        let dir = work_dir("panel_create");
        let x = b.reports().unwrap().export_xml(p, &dir.join("xml"), true).unwrap();
        let xml = std::fs::read_to_string(&x.path).unwrap();
        assert!(xml.contains("Name=\"Motores\"") && xml.contains("ID=\"P6\""), "Motores (P6) not found in XML");
        let vdz = dir.join("McpPanelNuevo.vdz");
        b.projects().unwrap().save(p, Some(&vdz), true).unwrap();
        b.projects().unwrap().close(p, false).unwrap();
        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("original: {:?}\ncopy: {:?}", base.messages, built.messages);
        assert_eq!(errs(&built.messages), errs(&base.messages));
        // Empty panels (Panel5 and, if accepted by Vijeo, _Motor) each produce a "Panel is empty" warning.
        let empty = built.messages.iter().filter(|m| m.text.contains("Panel is empty")).count() as i32;
        assert!(empty >= 1, "{:?}", built.messages);
        assert_eq!(built.warnings, base.warnings + empty, "{:?}", built.messages);
        b.shutdown().unwrap();
    }

    /// panel_create with kind popup on the Modbus example (which has window `1: ComErrorCodes`): one with Vijeo's
    /// default name (`Window1`, WindowID 2) and another named "Avisos"; duplicate or invalid names create nothing.
    /// A new button opens it with open_popup; the XML contains the windows with their panels and the copy builds
    /// with the original's errors.
    #[test]
    fn live_popup_create() {
        use vijeo_core::{PanelInsertRequest, PanelKind};
        let Some(src) = modbus() else { return };
        let b = backend();
        let errs = |m: &[vijeo_core::BuildMessage]| {
            let mut v: Vec<_> = m.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).map(|m| m.code).collect();
            v.sort();
            v
        };
        let base = b.build().unwrap().build_file(&src, None).unwrap();
        let info = b.projects().unwrap().open(&src).unwrap();
        let (p, target) = (info.id, info.targets[0].name.clone());
        let tops = b.targets().unwrap();
        let w1 = tops.create_panel(p, &target, PanelKind::Popup, None).unwrap();
        eprintln!("{w1:?}");
        assert_eq!((w1.name.as_str(), w1.panel_id, w1.path.as_str()), ("Window1", 2, "Window1"));
        let w2 = tops.create_panel(p, &target, PanelKind::Popup, Some("Avisos")).unwrap();
        eprintln!("{w2:?}");
        assert_eq!((w2.name.as_str(), w2.panel_id), ("Avisos", 3));
        for bad in ["comerrorcodes", "Mal nombre"] {
            let e = tops.create_panel(p, &target, PanelKind::Popup, Some(bad)).unwrap_err();
            eprintln!("{bad}: {e}");
            assert_eq!(e.code(), "invalid_argument", "{e}");
        }
        let ins: PanelInsertRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "Alarms",
            "items": [{"create": {"type": "switch", "label": "Avisos", "on_touch": [{"op": "open_popup", "popup": "Avisos"}]}, "x": 10, "y": 10, "name": "McpAbreAvisos"}]
        }))
        .unwrap();
        panels_insert(&b, &ins);
        let dir = work_dir("popup_create");
        let x = b.reports().unwrap().export_xml(p, &dir.join("xml"), true).unwrap();
        let xml = std::fs::read_to_string(&x.path).unwrap();
        for want in [r#"<Window Name="Window1" WindowID="W2""#, r#"<Window Name="Avisos" WindowID="W3""#] {
            assert!(xml.contains(want), "missing {want}");
        }
        let ids = b.reports().unwrap().panels(p, Some(&target)).unwrap();
        let pops: Vec<&str> = ids.iter().filter(|r| r.group == "Popup Windows").map(|r| r.path.as_str()).collect();
        eprintln!("popups: {pops:?}");
        assert_eq!(pops, ["ComErrorCodes", "Window1", "Avisos"]);
        let vdz = dir.join("McpPopupNuevo.vdz");
        b.projects().unwrap().save(p, Some(&vdz), true).unwrap();
        b.projects().unwrap().close(p, false).unwrap();
        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("original: {:?}\ncopy: {:?}", base.messages, built.messages);
        assert_eq!(errs(&built.messages), errs(&base.messages));
        b.shutdown().unwrap();
    }

    /// panel_rename and panel_delete on the Modbus example (base panels `21: RFID_1`… and popup window
    /// `1: ComErrorCodes` with its panel `10001: Panel1`): rename base and popup, errors leave state untouched,
    /// delete an unused panel, refuse deleting one referenced by a button, and force-delete it; verify XML and build.
    #[test]
    fn live_panel_rename_delete() {
        use vijeo_core::{PanelInsertRequest, PanelKind};
        let Some(src) = modbus() else { return };
        let b = backend();
        let base = b.build().unwrap().build_file(&src, None).unwrap();
        let errs = |m: &[vijeo_core::BuildMessage]| {
            let mut v: Vec<_> = m.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).map(|m| m.code).collect();
            v.sort();
            v
        };
        let info = b.projects().unwrap().open(&src).unwrap();
        let (p, target) = (info.id, info.targets[0].name.clone());
        let tops = b.targets().unwrap();
        let cfg = b.offline_panels().unwrap();
        let names = || -> Vec<String> { base_refs(cfg, p, &target) };
        let has = |n: &str| names().iter().any(|x| x == n);

        let r = tops.rename_panel(p, &target, PanelKind::Base, "RFID_1", "Rfid_Uno").unwrap();
        eprintln!("{r:?}");
        assert_eq!((r.old_path.as_str(), r.path.as_str(), r.id), (r"BP:\RFID_1", r"BP:\Rfid_Uno", 21));
        assert!(has(r"BP:\Rfid_Uno") && !has(r"BP:\RFID_1"));
        let r = tops.rename_panel(p, &target, PanelKind::Popup, "ComErrorCodes", "ErroresCom").unwrap();
        eprintln!("{r:?}");
        assert_eq!((r.path.as_str(), r.id), ("ErroresCom", 1));
        let before = names();
        for (kind, panel, new) in [
            (PanelKind::Base, "Rfid_Uno", "RFID_2"),
            (PanelKind::Base, "NoExiste", "Otro"),
            (PanelKind::Base, "Rfid_Uno", "Mal nombre"),
            (PanelKind::Base, "Rfid_Uno", "Rfid_Uno"),
            (PanelKind::Popup, "NoExiste", "Otro"),
        ] {
            let e = tops.rename_panel(p, &target, kind, panel, new).unwrap_err();
            eprintln!("{panel} → {new}: {e}");
            assert_eq!(e.code(), "invalid_argument", "{e}");
        }
        assert_eq!(names(), before);

        tops.create_panel(p, &target, vijeo_core::PanelKind::Base, Some("Libre")).unwrap();
        tops.create_panel(p, &target, vijeo_core::PanelKind::Base, Some("Usado")).unwrap();
        let ins: PanelInsertRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "Rfid_Uno",
            "items": [{"create": {"type": "switch", "label": "Usado", "on_touch": [{"op": "change_panel", "panel": "Usado"}]}, "x": 10, "y": 10, "name": "McpIrUsado"}]
        }))
        .unwrap();
        panels_insert(&b, &ins);
        let d = tops.delete_panel(p, &target, PanelKind::Base, "Libre", false).unwrap();
        eprintln!("{d:?}");
        assert!(d.dangling_references.is_empty(), "{d:?}");
        assert!(!has(r"BP:\Libre"));
        let e = tops.delete_panel(p, &target, PanelKind::Base, "Usado", false).unwrap_err();
        eprintln!("{e}");
        assert!(e.code() == "invalid_argument" && e.to_string().contains("McpIrUsado"), "{e}");
        assert!(has(r"BP:\Usado"));
        let d = tops.delete_panel(p, &target, PanelKind::Base, "Usado", true).unwrap();
        eprintln!("{d:?}");
        assert!(d.dangling_references.len() == 1 && d.dangling_references[0].contains("McpIrUsado"), "{d:?}");
        assert!(!has(r"BP:\Usado"));
        let popup = tops.delete_panel(p, &target, PanelKind::Popup, "ErroresCom", false);
        eprintln!("popup without force: {popup:?}");
        let popup = match popup {
            Ok(d) => d,
            Err(_) => tops.delete_panel(p, &target, PanelKind::Popup, "ErroresCom", true).unwrap(),
        };
        eprintln!("{popup:?}");
        assert!(tops.delete_panel(p, &target, PanelKind::Popup, "ErroresCom", true).is_err());

        let dir = work_dir("panel_rename_delete");
        let x = b.reports().unwrap().export_xml(p, &dir.join("xml"), true).unwrap();
        let xml = std::fs::read_to_string(&x.path).unwrap();
        assert!(xml.contains(r#"Name="Rfid_Uno" ID="P21""#), "Rfid_Uno (P21) not found in XML");
        // `RFID_1` and `ComErrorCodes` are also names of other objects in the example: match as screen elements.
        for gone in [r#"Name="RFID_1" ID="P21""#, r#"Name="Libre""#, r#"Name="Usado""#, r#"Name="ErroresCom""#, r#"Name="ComErrorCodes" WindowID"#] {
            assert!(!xml.contains(gone), "{gone} still present in XML");
        }
        let vdz = dir.join("McpPantallas.vdz");
        b.projects().unwrap().save(p, Some(&vdz), true).unwrap();
        b.projects().unwrap().close(p, false).unwrap();
        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("original: {:?}\ncopy: {:?}", base.messages, built.messages);
        let (eb, ec) = (errs(&base.messages), errs(&built.messages));
        eprintln!("errors original {eb:?} copy {ec:?}");
        // Each dangling reference produces error 2010 "[Switch] [McpIrUsado] [When Touch] invalid selection.".
        let dangling = d.dangling_references.len() + popup.dangling_references.len();
        let mut want = eb.clone();
        want.extend(std::iter::repeat_n(Some(2010), dangling));
        want.sort();
        assert_eq!(ec, want);
        assert_eq!(built.warnings, base.warnings, "{:?}", built.messages);
        b.shutdown().unwrap();
    }

    /// project_goto (Navigator + Enter) and script_lint on the Hardwired example, which has panels in folders
    /// and scripts. `VIJEO_MCP_LIVE_LINT` = optional extra .vdz whose scripts are also linted (read-only).
    #[test]
    fn live_goto_and_lint() {
        use vijeo_core::{ProjectOps, ReportOps, TargetOps};
        let Some(src) = sample() else { return };
        let inst = installation().expect("Vijeo 6.3");
        let cfg = BackendConfig { cache_dir: Some(std::env::temp_dir().join("vijeo-mcp-live").join("no-cache")), ..Default::default() };
        let b = vijeo_backend_vd63::Vd63Backend::new(&inst, Support::Exact, &cfg).unwrap();
        let info = ProjectOps::open(&b, &src).unwrap();
        let p = info.id;
        let target = info.targets[0].name.clone();
        let outline = b.navigator_outline(p, &target, 3);
        if let Err(e) = &outline {
            eprintln!("Navigator: {e}");
        }
        for l in outline.unwrap() {
            eprintln!("{l}");
        }
        let panels = base_refs(&b, p, &target);
        eprintln!("{panels:?}");
        let first = TargetOps::open_panel(&b, p, &target, &panels[0]).unwrap();
        assert_eq!(first.path, panels[0]);
        // Another panel by bare name: the first one may already be open when the project loads.
        let other = TargetOps::open_panel(&b, p, &target, "cabinet").unwrap();
        assert_eq!(other.path, "BP:\\Cabinet");
        let back = TargetOps::open_panel(&b, p, &target, "BP:\\Start").unwrap();
        assert_eq!(back.path, "BP:\\Start");
        if let Some(nested) = panels.iter().find(|r| r.matches('\\').count() > 1) {
            let name = nested.rsplit('\\').next().unwrap().to_lowercase();
            let opened = TargetOps::open_panel(&b, p, &target, &name);
            eprintln!("by name ({name}): {opened:?}");
            if let Ok(o) = opened {
                assert_eq!(&o.path, nested);
            }
        }
        assert_eq!(TargetOps::open_panel(&b, p, &target, "NoExiste").unwrap_err().code(), "invalid_argument");

        let lints = ReportOps::lint_scripts(&b, p, None, None).unwrap();
        let issues: Vec<_> = lints.iter().filter(|l| !l.issues.is_empty()).collect();
        eprintln!("{} scripts, {} with issues", lints.len(), issues.len());
        for l in &issues {
            eprintln!("{} [{:?}]: {:?}", l.location, l.script_type, l.issues);
        }
        // With Vijeo's compiler: all scripts in the example compile.
        assert!(!lints.is_empty());
        for l in &lints {
            assert_eq!(l.compiles, Some(true), "{} {:?} {:?}", l.location, l.compiler_note, l.issues);
        }
        let one = ReportOps::lint_scripts(&b, p, None, Some("int a = 0;\nNoExiste_Var.write(a);")).unwrap();
        assert_eq!(one.len(), 1);
        // The undefined variable is caught by static lint; the compiler also fails without duplicating the error.
        assert_eq!(one[0].issues.len(), 1, "{:?}", one[0].issues);
        assert_eq!(one[0].compiles, Some(false));
        // A syntax error only caught by the compiler (missing semicolon), with its line number.
        let syntax = ReportOps::lint_scripts(&b, p, None, Some("int a = 0\nint b = a + 1;")).unwrap();
        assert_eq!(syntax[0].compiles, Some(false));
        assert!(syntax[0].issues.iter().any(|i| i.message.contains("Vijeo compiler") && i.line == 2), "{:?}", syntax[0].issues);
        ProjectOps::close(&b, p, true).unwrap();

        if let Some(extra) = std::env::var_os("VIJEO_MCP_LIVE_LINT").map(PathBuf::from) {
            let info = ProjectOps::open(&b, &extra).unwrap();
            let lints = ReportOps::lint_scripts(&b, info.id, None, None).unwrap();
            eprintln!("{}: {} scripts", extra.display(), lints.len());
            for l in lints.iter().filter(|l| !l.issues.is_empty()) {
                eprintln!("{} [{:?}]: {:?}", l.location, l.script_type, l.issues);
            }
            ProjectOps::close(&b, info.id, true).unwrap();
        }
        vijeo_core::Backend::shutdown(&b).unwrap();
    }

    /// panel_objects, panel_edit (dry_run and real), and panel_insert (Toolchest and another panel) on a copy of the
    /// example; then saves and builds a separate copy.
    #[test]
    fn live_panel_objects_edit_insert() {
        use vijeo_core::{PanelEditRequest, PanelInsertRequest, PanelObject};
        let Some(src) = sample() else { return };
        fn find<'a>(objs: &'a [PanelObject], name: &str) -> Option<&'a PanelObject> {
            objs.iter().find_map(|o| if o.name == name { Some(o) } else { find(&o.children, name) })
        }
        let b = backend();
        let clip_before = vijeo_ui::clipboard::get_text();
        let info = b.projects().unwrap().open(&src).unwrap();
        let (p, target) = (info.id, info.targets[0].name.clone());
        let panels = b.panels().unwrap();

        let objs = panels.objects(p, &target, "DateAndTime").unwrap();
        eprintln!("{}", serde_json::to_string_pretty(&objs).unwrap());
        assert_eq!(objs.objects.len(), 1);
        assert_eq!(objs.objects[0].children.len(), 11);
        let t7 = find(&objs.objects, "Text07").unwrap();
        assert_eq!(t7.path, "GroupObject01/Text07");
        assert!(t7.strings.iter().any(|s| s == "Date and Time"), "{:?}", t7.strings);
        let sw = find(&objs.objects, "SetRTCPLC").unwrap();
        assert!(sw.variables.iter().any(|v| v.ends_with("xSetRTC")), "{:?}", sw.variables);

        let req = |dry_run: bool| -> PanelEditRequest {
            serde_json::from_value(serde_json::json!({
                "project": p.0, "target": target, "panel": "DateAndTime", "dry_run": dry_run,
                "operations": [
                    {"op": "rename", "object": "Text07", "new_name": "Titulo"},
                    {"op": "set_text", "object": "Titulo", "old": "Date and Time", "new": "Fecha y hora"},
                    {"op": "set_text", "object": "SetRTCPLC", "old": "set\nRTC PLC", "new": "SET\nRELOJ"}
                ]
            }))
            .unwrap()
        };
        let dry = panels.edit(&req(true)).unwrap();
        assert!(!dry.applied);
        assert!(find(&dry.objects, "Titulo").is_some());
        assert!(find(&panels.objects(p, &target, "DateAndTime").unwrap().objects, "Text07").is_some(), "dry_run does not modify the panel");

        let done = panels.edit(&req(false)).unwrap();
        eprintln!("{:?} {:?}", done.changes, done.warnings);
        assert!(done.applied && done.warnings.is_empty(), "{:?}", done.warnings);
        let titulo = find(&done.objects, "Titulo").unwrap();
        assert!(titulo.strings.iter().any(|s| s == "Fecha y hora"));
        assert_eq!((titulo.left, titulo.top), (t7.left, t7.top));
        assert!(find(&done.objects, "SetRTCPLC").unwrap().strings.iter().any(|s| s == "SET\nRELOJ"));

        let ins: PanelInsertRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "DateAndTime",
            "items": [
                {"toolchest": "DateTime\\Date_Display_01", "x": 120, "y": 200, "name": "McpDate1"},
                {"from_panel": "Cabinet", "object": "Home", "x": 5, "y": 200, "name": "McpHome"}
            ]
        }))
        .unwrap();
        let r = panels.insert(&ins).unwrap();
        eprintln!("{:?} {:?}", r.changes, r.warnings);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        let d = find(&r.objects, "McpDate1").unwrap();
        assert_eq!((d.kind.as_str(), d.left, d.top, d.width, d.height), ("SmartObject", 120, 200, 100, 20));
        let h = find(&r.objects, "McpHome").unwrap();
        assert_eq!((h.kind.as_str(), h.left, h.top), ("Switch", 5, 200));
        assert_eq!(vijeo_ui::clipboard::get_text(), clip_before, "clipboard text is restored");

        let vdz = work_dir("panels").join("McpPanels.vdz");
        b.projects().unwrap().save(p, Some(&vdz), true).unwrap();
        b.projects().unwrap().close(p, false).unwrap();
        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("{:?}", built.messages);
        // Only what the example already had (4230) and the unconfigured part's variables (4336 McpDate1).
        for m in built.messages.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error) {
            let ok = m.code == Some(4230) || (m.code == Some(4336) && m.text.contains("McpDate1"));
            assert!(ok, "unexpected error: {m:?}");
        }
        b.shutdown().unwrap();
    }

    /// panel_insert with `create` (one object of each kind, with animations) and panel_edit of animations, actions, and
    /// colors; then exports XML to inspect how Vijeo sees it, saves, and builds the copy.
    #[test]
    fn live_panel_create_objects() {
        use vijeo_core::{PanelEditRequest, PanelInsertRequest, PanelObject};
        let Some(src) = sample() else { return };
        fn find<'a>(objs: &'a [PanelObject], name: &str) -> Option<&'a PanelObject> {
            objs.iter().find_map(|o| if o.name == name { Some(o) } else { find(&o.children, name) })
        }
        let b = backend();
        let info = b.projects().unwrap().open(&src).unwrap();
        let (p, target) = (info.id, info.targets[0].name.clone());
        let panels = b.panels().unwrap();
        let a = "MyController.ATV12";
        let ins: PanelInsertRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "Alarms",
            "items": [
                {"create": {"type": "switch", "label": "Marcha", "on_touch": [{"op": "set", "variable": format!("{a}.xCmdFwd")}],
                    "on_release": [{"op": "word_add", "variable": format!("{a}.iVeloSetpointManMode"), "value": "10"}],
                    "lamp": format!("{a}.xStatCmdFwd"), "on_color": "FF0000", "font": "medium", "bold": true},
                 "x": 10, "y": 40, "name": "McpMarcha", "visibility": format!("{a}.xStatManMode")},
                {"create": {"type": "switch", "label": "Armario", "on_touch": [{"op": "change_panel", "panel": "Cabinet"}]}, "x": 80, "y": 40},
                {"create": {"type": "lamp", "variable": format!("{a}.xStatDriveRun"), "on_label": "RUN", "off_label": "STOP"}, "x": 150, "y": 40, "name": "McpLamp"},
                {"create": {"type": "lamp", "variable": format!("{a}.xStatMCB"), "shape": "round"}, "x": 200, "y": 40, "width": 20, "height": 20},
                {"create": {"type": "numeric_display", "variable": format!("{a}.iVeloSetpointAutoMode"), "input": true, "min": "0", "max": "500"},
                 "x": 10, "y": 70, "name": "McpVelo"},
                {"create": {"type": "numeric_display", "variable": "MyController.Energy.reTotalEnergy", "float": true, "digits": 6, "decimals": 1},
                 "x": 80, "y": 70, "name": "McpEnergia"},
                {"create": {"type": "text", "text": "Prueba MCP\ncreado desde cero", "font": "medium", "color": "0000FF", "background": "FFFF00"},
                 "x": 10, "y": 100, "name": "McpTexto", "animations": [{"type": "blink", "variable": format!("{a}.xStatDrive")}]},
                {"create": {"type": "rectangle", "fill": "00FF00", "line": "000000", "corner": 0}, "x": 180, "y": 100, "width": 40, "height": 30,
                 "name": "McpRect", "animations": [{"type": "fill", "variable": format!("{a}.iVeloSetpointManMode"), "min": 0, "max": 500}]},
                {"create": {"type": "ellipse", "fill": "808080"}, "x": 230, "y": 100, "name": "McpLed",
                 "animations": [{"type": "color", "variable": format!("{a}.xStatDriveRun"), "on_color": "00FF00", "off_color": "FF0000"}]},
                {"create": {"type": "line", "end_x": 300, "end_y": 140, "color": "FF0000", "arrows": "end"}, "x": 230, "y": 140, "name": "McpLinea",
                 "animations": [{"type": "position", "variable": format!("{a}.iVeloSetpointManMode"), "min": 0, "max": 100, "dx": 0, "dy": 30}]}
            ]
        }))
        .unwrap();
        let r = panels.insert(&ins).unwrap();
        eprintln!("{:#?}\n{:?}\n{:?}", r.changes, r.warnings, r.notes);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        let want = [
            ("McpMarcha", "Switch", 10, 40),
            ("Switch01", "Switch", 80, 40),
            ("McpLamp", "Lamp", 150, 40),
            ("Lamp01", "Lamp", 200, 40),
            ("McpVelo", "DataDisplay", 10, 70),
            ("McpEnergia", "DataDisplay", 80, 70),
            ("McpTexto", "Text", 10, 100),
            ("McpRect", "Rectangle", 180, 100),
            ("McpLed", "Circle", 230, 100),
            ("McpLinea", "Line", 230, 140),
        ];
        for (name, kind, x, y) in want {
            let o = find(&r.objects, name).unwrap_or_else(|| panic!("missing {name}"));
            assert_eq!((o.kind.as_str(), o.left, o.top), (kind, x, y), "{name}");
        }

        // panel_edit: animations, actions, and colors on the newly created objects.
        let ed: PanelEditRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "Alarms",
            "operations": [
                {"op": "animate", "object": "McpRect", "animations": [{"type": "visibility", "variable": format!("{a}.xStatAutoMode"), "invert": true}]},
                {"op": "remove_animations", "object": "McpTexto"},
                {"op": "set_actions", "object": "Switch01", "on_touch": [{"op": "toggle", "variable": format!("{a}.xSelManMode")}]},
                {"op": "set_colors", "object": "McpLamp", "on": "0000FF", "text": "FFFFFF"},
                {"op": "set_colors", "object": "McpTexto", "text": "FF0000", "fill": "none"},
                {"op": "move", "object": "McpLinea", "dx": -20, "dy": 0}
            ]
        }))
        .unwrap();
        let e = panels.edit(&ed).unwrap();
        eprintln!("{:#?}\n{:?}", e.changes, e.warnings);
        assert!(e.applied && e.warnings.is_empty(), "{:?}", e.warnings);
        assert_eq!(find(&e.objects, "McpLinea").unwrap().left, 210);

        // How Vijeo sees it: its own XML.
        let dir = work_dir("create");
        let x = b.reports().unwrap().export_xml(p, &dir.join("xml"), true).unwrap();
        let xml = std::fs::read_to_string(&x.path).unwrap();
        let obj = |name: &str| -> String {
            let at = xml.find(&format!("Name=\"{name}\"")).unwrap_or_else(|| panic!("{name} not found in XML"));
            let start = xml[..at].rfind('<').unwrap();
            let tag: String = xml[start + 1..].chars().take_while(|c| c.is_alphanumeric()).collect();
            let end = xml[start..].find(&format!("</{tag}>")).map(|e| start + e + tag.len() + 3).unwrap_or(start + 2000);
            xml[start..end.min(xml.len())].to_owned()
        };
        for n in ["McpMarcha", "Switch01", "McpLamp", "Lamp01", "McpVelo", "McpEnergia", "McpTexto", "McpRect", "McpLed", "McpLinea"] {
            eprintln!("---- {n}\n{}", obj(n));
        }
        let m = obj("McpMarcha");
        assert!(m.contains("xCmdFwd") && m.contains("xStatCmdFwd") && m.contains("iVeloSetpointManMode") && m.contains("xStatManMode"), "{m}");
        assert!(obj("Switch01").contains("xSelManMode"));
        assert!(obj("McpLed").contains("xStatDriveRun"));
        assert!(obj("McpRect").contains("xStatAutoMode"));
        assert!(!obj("McpTexto").contains("xStatDrive"));

        let vdz = dir.join("McpCrear.vdz");
        b.projects().unwrap().save(p, Some(&vdz), true).unwrap();
        b.projects().unwrap().close(p, false).unwrap();
        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("{:?}", built.messages);
        for m in built.messages.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error) {
            assert!(m.code == Some(4230), "unexpected error: {m:?}");
        }
        b.shutdown().unwrap();
    }

    /// String display (`string_display`) bound to the STRING variable `sRefStringForComErrCodes` in the Modbus
    /// example: one read-only and one with input enabled. Checks Vijeo's XML export and verifies the saved copy
    /// builds with the same errors as the original (2 errors, 2 warnings).
    #[test]
    fn live_string_display() {
        use vijeo_core::{PanelInsertRequest, PanelObject};
        let Some(src) = modbus() else { return };
        fn find<'a>(objs: &'a [PanelObject], name: &str) -> Option<&'a PanelObject> {
            objs.iter().find_map(|o| if o.name == name { Some(o) } else { find(&o.children, name) })
        }
        let b = backend();
        let base = b.build().unwrap().build_file(&src, None).unwrap();
        let errs = |m: &[vijeo_core::BuildMessage]| {
            let mut v: Vec<_> = m.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).map(|m| m.code).collect();
            v.sort();
            v
        };
        let info = b.projects().unwrap().open(&src).unwrap();
        let (p, target) = (info.id, info.targets[0].name.clone());
        let v = "sRefStringForComErrCodes";
        let ins: PanelInsertRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "Alarms",
            "items": [
                {"create": {"type": "string_display", "variable": v}, "x": 10, "y": 40, "name": "McpTxtRO"},
                {"create": {"type": "string_display", "variable": v, "length": 20, "input": true, "plate_color": "FFFF00",
                    "text_color": "0000FF", "font": "medium", "bold": true, "align": "left"},
                 "x": 10, "y": 70, "width": 160, "height": 24, "name": "McpTxtIn"}
            ]
        }))
        .unwrap();
        let r = panels_insert(&b, &ins);
        for (name, x, y, w, h) in [("McpTxtRO", 10, 40, 100, 20), ("McpTxtIn", 10, 70, 160, 24)] {
            let o = find(&r.objects, name).unwrap_or_else(|| panic!("missing {name}"));
            assert_eq!((o.kind.as_str(), o.left, o.top, o.width, o.height), ("DataDisplay", x, y, w, h), "{name}: {o:?}");
            assert!(o.variables.iter().any(|x| x.contains(v)), "{name}: {o:?}");
        }

        let dir = work_dir("string_display");
        let x = b.reports().unwrap().export_xml(p, &dir.join("xml"), true).unwrap();
        let xml = std::fs::read_to_string(&x.path).unwrap();
        let obj = |name: &str| -> String {
            let at = xml.find(&format!("Name=\"{name}\"")).unwrap_or_else(|| panic!("{name} not found in XML"));
            let start = xml[..at].rfind('<').unwrap();
            let tag: String = xml[start + 1..].chars().take_while(|c| c.is_alphanumeric()).collect();
            let end = xml[start..].find(&format!("</{tag}>")).map(|e| start + e + tag.len() + 3).unwrap_or(start + 3000);
            xml[start..end.min(xml.len())].to_owned()
        };
        let (ro, inp) = (obj("McpTxtRO"), obj("McpTxtIn"));
        eprintln!("---- McpTxtRO\n{ro}\n---- McpTxtIn\n{inp}");
        assert!(ro.starts_with("<StringDisplay") && ro.contains(&format!("Variable=\"{v}\"")), "{ro}");
        assert!(ro.contains("DisplayLength=\"10\"") && ro.contains("HAlign=\"Center\"") && !ro.contains("<InputMode"), "{ro}");
        assert!(inp.starts_with("<StringDisplay") && inp.contains(&format!("Variable=\"{v}\"")), "{inp}");
        // XML writes COLORREF hex (0x00BBGGRR without leading zeros): yellow → FFFF, blue → FF0000.
        for want in ["DisplayLength=\"20\"", "PlateColor=\"FFFF\"", "TextColor=\"FF0000\"", "HAlign=\"Left\"", "FontStyle=\"Bold\"",
            "FontFace=\"GPFontModern8x13\"", "KeypadFormat=\"StringKeypad\""] {
            assert!(inp.contains(want), "missing {want}: {inp}");
        }

        let vdz = dir.join("McpTexto.vdz");
        b.projects().unwrap().save(p, Some(&vdz), true).unwrap();
        b.projects().unwrap().close(p, false).unwrap();
        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("original: {:?}\ncopy: {:?}", base.messages, built.messages);
        assert_eq!(errs(&built.messages), errs(&base.messages));
        assert_eq!(built.warnings, base.warnings, "{:?}", built.messages);
        b.shutdown().unwrap();
    }

    /// Popup actions on new buttons, using the Modbus example (window ComErrorCodes, panel Panel1 = P10001):
    /// open at position, open centered, and close. Checks what Vijeo saves after pasting (re-copied clipboard),
    /// its XML, and that the copy builds like the original.
    #[test]
    fn live_popup_actions() {
        use vijeo_backend_vd63::objects::Clip;
        use vijeo_backend_vd63::widgets::{action::Op, switch::Switch};
        use vijeo_core::{Backend, PanelInsertRequest, PanelOps};
        let Some(src) = modbus() else { return };
        let inst = installation().expect("Vijeo 6.3");
        let cfg = BackendConfig { cache_dir: Some(std::env::temp_dir().join("vijeo-mcp-live").join("no-cache")), ..Default::default() };
        let b = vijeo_backend_vd63::Vd63Backend::new(&inst, Support::Exact, &cfg).unwrap();
        let errs = |m: &[vijeo_core::BuildMessage]| {
            let mut v: Vec<_> = m.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).map(|m| m.code).collect();
            v.sort();
            v
        };
        let base = b.build().unwrap().build_file(&src, None).unwrap();
        let info = b.projects().unwrap().open(&src).unwrap();
        let (p, target) = (info.id, info.targets[0].name.clone());
        // The example's popup is window ComErrorCodes with one panel, Panel1 (P10001): either name or the full path works.
        let ins: PanelInsertRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "Alarms",
            "items": [
                {"create": {"type": "switch", "label": "PopXY", "on_touch": [{"op": "open_popup", "popup": "Panel1", "x": 30, "y": 25}]}, "x": 10, "y": 40, "name": "McpPopXY"},
                {"create": {"type": "switch", "label": "PopCen", "on_touch": [{"op": "open_popup", "popup": "ComErrorCodes"}]}, "x": 80, "y": 40, "name": "McpPopCen"},
                {"create": {"type": "switch", "label": "Cerrar", "on_release": [{"op": "close_popup", "popup": r"ComErrorCodes\Panel1"}]}, "x": 150, "y": 40, "name": "McpPopClose"}
            ]
        }))
        .unwrap();
        let r = PanelOps::insert(&b, &ins).unwrap();
        eprintln!("{:#?}\n{:?}", r.changes, r.warnings);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        let bad: PanelInsertRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "Alarms",
            "items": [{"create": {"type": "switch", "label": "X", "on_touch": [{"op": "open_popup", "popup": "NoExiste"}]}, "x": 0, "y": 0}]
        }))
        .unwrap();
        let e = PanelOps::insert(&b, &bad).unwrap_err().to_string();
        assert!(e.contains("ComErrorCodes\\Panel1"), "{e}");

        // What Vijeo saves after pasting.
        let raw = b.copy_panel_raw(p, &target, "Alarms").unwrap().unwrap();
        let clip = Clip::from_bytes(&raw).unwrap();
        let ops = |name: &str| -> Vec<Op> {
            let path = clip.resolve(name).unwrap_or_else(|e| panic!("missing {name}: {e}"));
            let s = Switch::parse(clip.node(&path).class_data()).unwrap();
            s.on_touch.iter().chain(&s.on_release).map(|a| a.op.clone()).collect()
        };
        match &ops("McpPopXY")[..] {
            [Op::PopupOpen { x, y, target }] => assert_eq!((x.raw.as_str(), y.raw.as_str(), target.as_str()), ("30", "25", "10001")),
            o => panic!("{o:?}"),
        }
        assert_eq!(ops("McpPopCen"), [Op::PopupOpenCentered("10001".into())]);
        assert_eq!(ops("McpPopClose"), [Op::PopupClose("10001".into())]);

        let dir = work_dir("popup_actions");
        let x = b.reports().unwrap().export_xml(p, &dir.join("xml"), true).unwrap();
        let xml = std::fs::read_to_string(&x.path).unwrap();
        let obj = |name: &str| -> String {
            let at = xml.find(&format!("Name=\"{name}\"")).unwrap_or_else(|| panic!("{name} not found in XML"));
            let start = xml[..at].rfind('<').unwrap();
            let end = xml[start..].find("</Switch>").map(|e| start + e + 9).unwrap_or(start + 3000);
            xml[start..end.min(xml.len())].to_owned()
        };
        for n in ["McpPopXY", "McpPopCen", "McpPopClose"] {
            eprintln!("---- {n}\n{}", obj(n));
        }
        let vdz = dir.join("McpPopup.vdz");
        b.projects().unwrap().save(p, Some(&vdz), true).unwrap();
        b.projects().unwrap().close(p, false).unwrap();
        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("original: {:?}\ncopy: {:?}", base.messages, built.messages);
        assert!(obj("McpPopXY").contains(r#"PopupPanelAction="Open" PopupPanelID="P10001" PopupPanelPosition="AtPosition" PopupPanelPosX="30" PopupPanelPosY="25""#));
        assert!(obj("McpPopCen").contains(r#"PopupPanelAction="Open" PopupPanelID="P10001" PopupPanelPosition="Centered""#));
        assert!(obj("McpPopClose").contains(r#"<WhenRelease>"#) && obj("McpPopClose").contains(r#"PopupPanelAction="Close" PopupPanelID="P10001""#));
        assert_eq!(errs(&built.messages), errs(&base.messages));
        assert_eq!(built.warnings, base.warnings, "{:?}", built.messages);
        b.shutdown().unwrap();
    }

    /// Script action on new buttons (Hardwired example): the DateAndTime script from the examples, which must
    /// produce the exact same compiled Java that Vijeo saved, plus another with a local variable, `if`, `write`,
    /// and `Math`. A script that fails to compile is rejected with its position without touching the panel.
    /// Verifies what Vijeo saves, its XML, and that it builds.
    #[test]
    fn live_script_actions() {
        use vijeo_backend_vd63::objects::Clip;
        use vijeo_backend_vd63::widgets::{action::Op, switch::Switch};
        use vijeo_core::{Backend, PanelInsertRequest, PanelOps};
        let Some(src) = sample() else { return };
        let inst = installation().expect("Vijeo 6.3");
        let cfg = BackendConfig { cache_dir: Some(std::env::temp_dir().join("vijeo-mcp-live").join("no-cache")), ..Default::default() };
        let b = vijeo_backend_vd63::Vd63Backend::new(&inst, Support::Exact, &cfg).unwrap();
        let errs = |m: &[vijeo_core::BuildMessage]| {
            let mut v: Vec<_> = m.iter().filter(|m| m.severity == vijeo_core::MessageSeverity::Error).map(|m| m.code).collect();
            v.sort();
            v
        };
        let base = b.build().unwrap().build_file(&src, None).unwrap();
        let info = b.projects().unwrap().open(&src).unwrap();
        let (p, target) = (info.id, info.targets[0].name.clone());
        let date_time = "//-------------------------------------\r\n//Script Created: Oct 16, 2013\r\n//\r\n// Description:\r\n//\r\n//-------------------------------------\r\nSys.setTime(MyController.DateAndTime.iGetRTCHour.getIntValue(),\r\n\t\tMyController.DateAndTime.iGetRTCMin.getIntValue(),\r\n\t\tMyController.DateAndTime.iGetRTCSec.getIntValue());\r\nSys.setDate(MyController.DateAndTime.iGetRTCYear.getIntValue(),\r\n\t\tMyController.DateAndTime.iGetRTCMonth.getIntValue(),\r\n\t\tMyController.DateAndTime.iGetRTCDay.getIntValue());\r\n";
        let java = "end:{//-------------------------------------\r\n//Script Created: Oct 16, 2013\r\n//\r\n// Description:\r\n//\r\n//-------------------------------------\r\nCgpSystem.setTime(TagDB.MyController.DateAndTime.iGetRTCHour.getIntValue(0),\r\nTagDB.MyController.DateAndTime.iGetRTCMin.getIntValue(0),\r\nTagDB.MyController.DateAndTime.iGetRTCSec.getIntValue(0));\r\nCgpSystem.setDate(TagDB.MyController.DateAndTime.iGetRTCYear.getIntValue(0),\r\nTagDB.MyController.DateAndTime.iGetRTCMonth.getIntValue(0),\r\nTagDB.MyController.DateAndTime.iGetRTCDay.getIntValue(0));\r\n\r\n}";
        let own = "int h = MyController.DateAndTime.iGetRTCHour.getIntValue();\nif (h > 12) { h = h - 12; }\nMyController.DateAndTime.iSetRTCHour.write(h);\nMyController.Energy.reTotalEnergy.write((float)Math.sqrt(2.0));";

        // One that fails to compile: error with its position, panel untouched.
        let bad: PanelInsertRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "Alarms",
            "items": [{"create": {"type": "switch", "label": "Mal", "on_touch": [{"op": "script", "script": "MyController.NoExiste.write(1);"}]}, "x": 0, "y": 0, "name": "McpMal"}]
        }))
        .unwrap();
        let e = PanelOps::insert(&b, &bad).unwrap_err().to_string();
        assert!(e.contains("line 1") && e.contains("NoExiste"), "{e}");

        let ins: PanelInsertRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "Alarms",
            "items": [
                {"create": {"type": "switch", "label": "Sync", "on_touch": [{"op": "script", "script": date_time}]}, "x": 10, "y": 40, "name": "McpScript1"},
                {"create": {"type": "switch", "label": "Own", "on_release": [{"op": "script", "script": own}]}, "x": 80, "y": 40, "name": "McpScript2"}
            ]
        }))
        .unwrap();
        let r = PanelOps::insert(&b, &ins).unwrap();
        eprintln!("{:#?}\n{:?}", r.changes, r.warnings);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        assert!(!r.objects.iter().any(|o| o.name == "McpMal"));
        // panel_edit: a new on_touch script on McpScript2 (keeping the on_release one).
        let ed: vijeo_core::PanelEditRequest = serde_json::from_value(serde_json::json!({
            "project": p.0, "target": target, "panel": "Alarms",
            "operations": [{"op": "set_actions", "object": "McpScript2", "on_touch": [{"op": "script", "script": "Sys.beep();"}]}]
        }))
        .unwrap();
        let e = PanelOps::edit(&b, &ed).unwrap();
        assert!(e.applied && e.warnings.is_empty(), "{:?}", e.warnings);

        // What Vijeo saves after pasting: source returns with bound tokens ({F,2:…}) and Java intact.
        let raw = b.copy_panel_raw(p, &target, "Alarms").unwrap().unwrap();
        let clip = Clip::from_bytes(&raw).unwrap();
        let ops = |name: &str| -> Vec<Op> {
            let path = clip.resolve(name).unwrap_or_else(|e| panic!("missing {name}: {e}"));
            let s = Switch::parse(clip.node(&path).class_data()).unwrap();
            s.on_touch.iter().chain(&s.on_release).map(|a| a.op.clone()).collect()
        };
        match &ops("McpScript1")[..] {
            [Op::Script { source, compiled }] => {
                eprintln!("saved source: {source:?}");
                assert_eq!(compiled, java);
                assert!(source.contains("Sys.setTime(") && source.contains("iGetRTCHour}.getIntValue()"), "{source}");
            }
            o => panic!("{o:?}"),
        }
        match &ops("McpScript2")[..] {
            [Op::Script { compiled: beep, .. }, Op::Script { compiled, .. }] => {
                assert_eq!(beep, "end:{CgpSystem.beep();\r\n}");
                eprintln!("{compiled}");
                assert!(compiled.starts_with("end:{int h =TagDB.MyController.DateAndTime.iGetRTCHour.getIntValue(0);"), "{compiled}");
                assert!(compiled.contains("TagDB.MyController.DateAndTime.iSetRTCHour.write(h);"), "{compiled}");
                assert!(compiled.contains("TagDB.MyController.Energy.reTotalEnergy.write((float)Math.sqrt(2.0));"), "{compiled}");
            }
            o => panic!("{o:?}"),
        }

        let dir = work_dir("script_actions");
        let x = b.reports().unwrap().export_xml(p, &dir.join("xml"), true).unwrap();
        let xml = std::fs::read_to_string(&x.path).unwrap();
        let obj = |name: &str| -> String {
            let at = xml.find(&format!("Name=\"{name}\"")).unwrap_or_else(|| panic!("{name} not found in XML"));
            let start = xml[..at].rfind('<').unwrap();
            let end = xml[start..].find("</Switch>").map(|e| start + e + 9).unwrap_or(start + 4000);
            xml[start..end.min(xml.len())].to_owned()
        };
        let (s1, s2) = (obj("McpScript1"), obj("McpScript2"));
        eprintln!("---- McpScript1\n{s1}\n---- McpScript2\n{s2}");
        assert!(s1.contains("<Script ScriptType=\"NativeScript\"") && s1.contains("Sys.setTime(MyController.DateAndTime.iGetRTCHour.getIntValue()"), "{s1}");
        assert!(s2.contains("<WhenRelease>") && s2.contains("iSetRTCHour.write(h)"), "{s2}");

        let vdz = dir.join("McpScripts.vdz");
        b.projects().unwrap().save(p, Some(&vdz), true).unwrap();
        b.projects().unwrap().close(p, false).unwrap();
        let built = b.build().unwrap().build_file(&vdz, None).unwrap();
        eprintln!("original: {:?}\ncopy: {:?}", base.messages, built.messages);
        assert_eq!(errs(&built.messages), errs(&base.messages));
        assert_eq!(built.warnings, base.warnings, "{:?}", built.messages);
        b.shutdown().unwrap();
    }

    /// Real E2E (Wave 5/6): applies all offline writes (REAL numeric alarm with LoLo/Lo/Hi/HiHi+deadband,
    /// offline panel create/insert/edit/render with Text/Arc/Polyline/Polygon/BarGraph/Meter, periodic global action
    /// with compiled Java script + panel OnOpen, Modbus TCP I/O equipment+scangroup, and security user),
    /// validates with `validate_vdz`, and builds with real Vijeo-Designer 6.3 `Build All` (`errors == 0`).
    #[test]
    fn live_offline_writes_build_cleanly() {
        use std::io::Write;
        use vijeo_core::{
            PanelRenderOptions, ValidateOptions, VariablesEditRequest, VdzActionEditRequest, VdzEquipmentAddRequest,
            VdzPanelCreateRequest, VdzPanelEditRequest, VdzPanelInsertRequest, VdzScanGroupEditRequest,
            VdzSecurityUserEditRequest,
        };

        let corpus = |rel: &str| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join(r"..\..\docs\reference\vd-6.3\corpus")
                .join(rel)
        };
        let alarmas_src = corpus("McpAlarmas.vdz");
        assert!(alarmas_src.is_file(), "missing corpus {}", alarmas_src.display());
        let carpetas_src = corpus("McpCarpetas.vdz");
        assert!(carpetas_src.is_file(), "missing corpus {}", carpetas_src.display());
        let cosas_swx = corpus(r"cosas\cosas.SwxCF");
        assert!(cosas_swx.is_file(), "missing corpus {}", cosas_swx.display());

        let b = backend();
        let cfg = b.config().unwrap(); let vars_ops = b.offline_variables().unwrap(); let panels_ops = b.offline_panels().unwrap(); let io_ops = b.offline_io().unwrap(); let subs_ops = b.offline_subsystems().unwrap(); let analysis_ops = b.offline_analysis().unwrap();
        let build = b.build().unwrap();
        let dir = work_dir("offline_writes_e2e");

        // ── 1. Copy of McpAlarmas.vdz: numeric alarm, panel + widgets + edit + render, actions ──
        let vdz = dir.join("McpOfflineE2e.vdz");
        std::fs::copy(&alarmas_src, &vdz).unwrap();

        // 1a. REAL numeric alarm (LoLo/Lo/Hi/HiHi + deadband) + BOOL flag for OnOpen.
        let var_req: VariablesEditRequest = serde_json::from_value(serde_json::json!({
            "path": vdz,
            "edits": [
                {
                    "op": "add",
                    "name": "McpE2e.TempC",
                    "data_type": "REAL",
                    "source": "Internal",
                    "initial_value": "25.0",
                    "alarm": {
                        "enabled": true,
                        "alarm_type": "limit",
                        "deadband": 1.5,
                        "lolo": 10.0,
                        "lo": 20.0,
                        "hi": 80.0,
                        "hihi": 90.0,
                        "severity": 2,
                        "message": "Temperatura fuera de rango"
                    }
                },
                {
                    "op": "add",
                    "name": "McpE2e.PanelOpened",
                    "data_type": "BOOL",
                    "source": "Internal",
                    "initial_value": "0"
                }
            ]
        }))
        .unwrap();
        let var_res = vars_ops.edit_file_variables(&var_req).unwrap();
        assert!(var_res.written, "edit_file_variables did not write: {var_res:#?}");
        eprintln!("numeric alarm changes: {:?}", var_res.changes);

        // 1b. Create panel offline.
        let create_req: VdzPanelCreateRequest = serde_json::from_value(serde_json::json!({
            "path": vdz,
            "name": "McpOfflinePanel"
        }))
        .unwrap();
        let created = panels_ops.vdz_panel_create(&create_req).unwrap();
        assert!(created.written);
        eprintln!("panel created: {} (id={})", created.panel_path, created.id);

        // 1c. Insert widgets: Text, Arc, Polyline, Polygon, BarGraph, Meter.
        let ins_req: VdzPanelInsertRequest = serde_json::from_value(serde_json::json!({
            "path": vdz,
            "panel": "McpOfflinePanel",
            "items": [
                {
                    "create": {"type": "text", "text": "Panel Offline E2E", "color": "FFFFFF", "font": "medium", "bold": true},
                    "x": 10, "y": 10, "name": "LblTitulo"
                },
                {
                    "create": {"type": "arc", "start_angle": 0.0, "end_angle": 180.0, "line_color": "00FF00", "line_width": 2.0},
                    "x": 20, "y": 50, "width": 80, "height": 80, "name": "Arco1"
                },
                {
                    "create": {"type": "polyline", "points": [[120.0, 60.0], [160.0, 90.0], [200.0, 60.0]], "line_color": "FFFF00", "line_width": 2.0},
                    "x": 120, "y": 60, "name": "Polilinea1"
                },
                {
                    "create": {"type": "polygon", "points": [[220.0, 60.0], [270.0, 60.0], [245.0, 110.0]], "fill_color": "336699", "line_color": "FFFFFF", "line_width": 2.0},
                    "x": 220, "y": 60, "name": "Poligono1"
                },
                {
                    "create": {"type": "bar_graph", "variable": "McpE2e.TempC", "float": true, "min": "0", "max": "100", "direction": "up"},
                    "x": 20, "y": 150, "width": 60, "height": 140, "name": "BarraTemp"
                },
                {
                    "create": {"type": "meter", "variable": "McpE2e.TempC", "float": true, "min": "0", "max": "100"},
                    "x": 110, "y": 150, "width": 140, "height": 140, "name": "MedidorTemp"
                }
            ]
        }))
        .unwrap();
        let ins_res = panels_ops.vdz_panel_insert(&ins_req).unwrap();
        assert!(ins_res.written && ins_res.applied, "vdz_panel_insert: {ins_res:#?}");
        assert!(ins_res.warnings.is_empty(), "warnings on insert: {:?}", ins_res.warnings);
        assert_eq!(ins_res.objects.len(), 6);
        eprintln!("panel insert changes: {:?}", ins_res.changes);

        // 1d. Edit a widget on the offline panel.
        let edit_req: VdzPanelEditRequest = serde_json::from_value(serde_json::json!({
            "path": vdz,
            "panel": "McpOfflinePanel",
            "operations": [
                {"op": "set_text", "object": "LblTitulo", "old": "Panel Offline E2E", "new": "Panel Offline Editado"},
                {"op": "move", "object": "LblTitulo", "dx": 5, "dy": 5}
            ]
        }))
        .unwrap();
        let edit_res = panels_ops.vdz_panel_edit(&edit_req).unwrap();
        assert!(edit_res.written && edit_res.applied, "vdz_panel_edit: {edit_res:#?}");
        assert!(edit_res.warnings.is_empty(), "warnings on edit: {:?}", edit_res.warnings);
        eprintln!("panel edit changes: {:?}", edit_res.changes);

        // 1e. Render the offline panel to SVG.
        let svg_path = dir.join("McpOfflinePanel.svg");
        let render_opts = PanelRenderOptions {
            target: None,
            group: None,
            panel: "McpOfflinePanel".into(),
            width: None,
            height: None,
            show_labels: true,
            show_variables: true,
            show_grid: false,
            highlight_issues: true,
            save_svg: Some(svg_path.clone()),
            save_png: None,
            overwrite: true,
            include_svg: Some(true),
            include_image: false,
        };
        let rendered = panels_ops.render_file_panel(&vdz, &render_opts).unwrap();
        assert_eq!(rendered.object_count, 6);
        assert!(rendered.svg_bytes > 200);
        assert!(svg_path.is_file());
        assert!(rendered.svg.as_deref().unwrap_or_default().contains("<svg"));
        eprintln!("rendered SVG: {} bytes, {} objects, issues={}", rendered.svg_bytes, rendered.object_count, rendered.layout_issues.len());

        // 1f. Offline actions: periodic global with compiled Java script + panel OnOpen.
        let act_req: VdzActionEditRequest = serde_json::from_value(serde_json::json!({
            "path": vdz,
            "operations": [
                {
                    "op": "add_global",
                    "trigger": {"kind": "periodic", "frequency": 2.0, "scheduling": "Normal"},
                    "description": "Global periodic E2E",
                    "operations": [
                        {
                            "op": "script",
                            "script": "float t = McpE2e.TempC.getFloatValue();\nif (t > 100.0f) { McpE2e.TempC.write(100.0f); }"
                        }
                    ]
                },
                {
                    "op": "add_panel_action",
                    "panel": "McpOfflinePanel",
                    "trigger": {"kind": "event", "event": "OnOpen"},
                    "description": "Panel OnOpen E2E",
                    "operations": [
                        {"op": "set", "variable": "McpE2e.PanelOpened"}
                    ]
                }
            ]
        }))
        .unwrap();
        let act_res = subs_ops.vdz_action_edit(&act_req).unwrap();
        assert!(act_res.written, "vdz_action_edit: {act_res:#?}");
        assert!(act_res.warnings.is_empty(), "action warnings: {:?}", act_res.warnings);
        eprintln!("action changes: {:?}", act_res.changes);

        // 1g. If McpAlarmas.vdz has a Modbus TCP driver, test I/O on the same .vdz; also test on McpCarpetas.vdz.
        let alarmas_cfg = cfg.file_config(&vdz, None).unwrap();
        if let Some(drv) = alarmas_cfg.targets[0]
            .drivers
            .iter()
            .find(|d| d.driver_id.as_deref() == Some("Schneider_Modbus_PDL_TCP"))
        {
            let eq_req: VdzEquipmentAddRequest = serde_json::from_value(serde_json::json!({
                "path": vdz,
                "driver": drv.name,
                "name": "PlcE2e",
                "ip_address": "192.168.10.50",
                "port": 502,
                "unit_id": 1,
                "scan_group_name": "PlcE2eSG",
                "scan_rate_ms": 5000
            }))
            .unwrap();
            let eq_res = io_ops.vdz_equipment_add(&eq_req).unwrap();
            assert!(eq_res.written);
            let sg_req: VdzScanGroupEditRequest = serde_json::from_value(serde_json::json!({
                "path": vdz,
                "driver": drv.name,
                "equipment": "PlcE2e",
                "scan_group": "PlcE2eSG",
                "scan_rate_ms": 250
            }))
            .unwrap();
            let sg_res = io_ops.vdz_scangroup_edit(&sg_req).unwrap();
            assert!(sg_res.written);
            assert_eq!(sg_res.scan_group.scan_rate_ms, Some(250));
            eprintln!("I/O on McpAlarmas: eq={}, sg rate=250ms", eq_res.equipment.name);
        }

        // 1h. Offline static validation (`validate_vdz`) + real Vijeo 6.3 Build All.
        let val = analysis_ops.validate_vdz(&vdz, &ValidateOptions::default()).unwrap();
        eprintln!("validate_vdz (McpOfflineE2e): valid={}, errors={}, warnings={}, diagnostics={:#?}", val.valid, val.errors, val.warnings, val.diagnostics);
        assert!(val.valid && val.errors == 0, "validate_vdz failed: {val:#?}");

        let built = build.build_file(&vdz, None).unwrap();
        eprintln!(
            "Build All (McpOfflineE2e): errors={}, warnings={}, duration_ms={}, messages={:#?}",
            built.errors, built.warnings, built.duration_ms, built.messages
        );
        assert_eq!(built.errors, 0, "Vijeo Build All reported errors on McpOfflineE2e: {:#?}", built.messages);

        // ── 2. Offline I/O on McpCarpetas.vdz (ModbusTCP driver) ──
        let io_vdz = dir.join("McpCarpetasIo.vdz");
        std::fs::copy(&carpetas_src, &io_vdz).unwrap();
        let io_val_base = analysis_ops.validate_vdz(&io_vdz, &ValidateOptions::default()).unwrap();
        let io_base = build.build_file(&io_vdz, None).unwrap();
        eprintln!(
            "Baseline (McpCarpetas): validate_errors={}, build_errors={}, build_warnings={}, duration_ms={}",
            io_val_base.errors, io_base.errors, io_base.warnings, io_base.duration_ms
        );

        let eq_req: VdzEquipmentAddRequest = serde_json::from_value(serde_json::json!({
            "path": io_vdz,
            "driver": "ModbusTCP",
            "name": "PlcE2e",
            "ip_address": "192.168.10.50",
            "port": 502,
            "unit_id": 1,
            "scan_group_name": "PlcE2eSG",
            "scan_rate_ms": 5000
        }))
        .unwrap();
        let eq_res = io_ops.vdz_equipment_add(&eq_req).unwrap();
        assert!(eq_res.written);
        eprintln!("vdz_equipment_add (McpCarpetas): eq={}, sg={:?}", eq_res.equipment.name, eq_res.scan_group);

        let sg_req: VdzScanGroupEditRequest = serde_json::from_value(serde_json::json!({
            "path": io_vdz,
            "driver": "ModbusTCP",
            "equipment": "PlcE2e",
            "scan_group": "PlcE2eSG",
            "scan_rate_ms": 250
        }))
        .unwrap();
        let sg_res = io_ops.vdz_scangroup_edit(&sg_req).unwrap();
        assert!(sg_res.written);
        assert_eq!(sg_res.scan_group.scan_rate_ms, Some(250));
        eprintln!("vdz_scangroup_edit (McpCarpetas): {:?}", sg_res.changes);

        let io_val = analysis_ops.validate_vdz(&io_vdz, &ValidateOptions::default()).unwrap();
        eprintln!("validate_vdz (McpCarpetasIo): valid={}, errors={}, warnings={}", io_val.valid, io_val.errors, io_val.warnings);
        assert_eq!(
            io_val.errors, io_val_base.errors,
            "offline I/O introduced validate_vdz errors (base={}, after={}): {io_val:#?}",
            io_val_base.errors, io_val.errors
        );

        let io_built = build.build_file(&io_vdz, None).unwrap();
        eprintln!(
            "Build All (McpCarpetasIo): errors={}, warnings={}, duration_ms={}, messages={:#?}",
            io_built.errors, io_built.warnings, io_built.duration_ms, io_built.messages
        );
        assert_eq!(
            io_built.errors, io_base.errors,
            "offline I/O introduced Build All errors (base={}, after={}): {:#?}",
            io_base.errors, io_built.errors, io_built.messages
        );

        // ── 3. Offline security user on cosas.SwxCF packaged as .vdz ──
        let sec_vdz = dir.join("McpCosasSec.vdz");
        {
            let swx_bytes = std::fs::read(&cosas_swx).unwrap();
            let mut zw = zip::ZipWriter::new(std::fs::File::create(&sec_vdz).unwrap());
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .compression_level(Some(1));
            zw.start_file("cosas.SwxCF", opts).unwrap();
            zw.write_all(&swx_bytes).unwrap();
            zw.add_directory("DataFilesBackup/", opts).unwrap();
            zw.add_directory("SymbolTables/", opts).unwrap();
            zw.finish().unwrap();
        }
        let sec_base = build.build_file(&sec_vdz, None).unwrap();
        assert!(
            sec_base.messages.iter().any(|m| m.code == Some(2120) && m.text.contains("user2")),
            "baseline cosas should have Error 2120 on user2: {:#?}",
            sec_base.messages
        );
        eprintln!(
            "Baseline (McpCosasSec): errors={}, warnings={}, duration_ms={}",
            sec_base.errors, sec_base.warnings, sec_base.duration_ms
        );

        let sec_req: VdzSecurityUserEditRequest = serde_json::from_value(serde_json::json!({
            "path": sec_vdz,
            "operations": [
                {
                    "op": "add",
                    "name": "McpOperator",
                    "password": "McpPass123",
                    "description": "Added offline E2E",
                    "group": "SecurityGroup01"
                },
                {
                    "op": "set",
                    "name": "user2",
                    "password": "User2Pass123"
                }
            ]
        }))
        .unwrap();
        let sec_res = subs_ops.vdz_security_user_edit(&sec_req).unwrap();
        assert!(sec_res.written);
        assert_eq!(sec_res.users.len(), 4);
        eprintln!("vdz_security_user_edit (cosas): {:?}", sec_res.changes);

        let sec_val = analysis_ops.validate_vdz(&sec_vdz, &ValidateOptions::default()).unwrap();
        eprintln!("validate_vdz (McpCosasSec): valid={}, errors={}, warnings={}", sec_val.valid, sec_val.errors, sec_val.warnings);
        assert!(sec_val.valid && sec_val.errors == 0, "validate_vdz failed on McpCosasSec: {sec_val:#?}");

        let sec_built = build.build_file(&sec_vdz, None).unwrap();
        eprintln!(
            "Build All (McpCosasSec): errors={}, warnings={}, duration_ms={}, messages={:#?}",
            sec_built.errors, sec_built.warnings, sec_built.duration_ms, sec_built.messages
        );
        // Setting a password on user2 clears Error 2120 and McpOperator introduces no security errors.
        assert!(
            !sec_built.messages.iter().any(|m| m.code == Some(2120) || m.text.contains("McpOperator") || m.text.contains("user2")),
            "unexpected security errors on McpCosasSec: {:#?}",
            sec_built.messages
        );
        assert_eq!(
            sec_built.errors,
            sec_base.errors - 1,
            "Build All on McpCosasSec should reduce errors by 1 (Error 2120 resolved): base={}, after={}",
            sec_base.errors,
            sec_built.errors
        );

        b.shutdown().unwrap();
    }

    fn panels_insert(b: &std::sync::Arc<dyn vijeo_core::Backend>, ins: &vijeo_core::PanelInsertRequest) -> vijeo_core::PanelChangeResult {
        let r = b.panels().unwrap().insert(ins).unwrap();
        eprintln!("{:#?}\n{:?}\n{:?}", r.changes, r.warnings, r.notes);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        r
    }
}

/// Reads all Toolchest parts from the installation (without launching Vijeo): every part without the
/// legacy header (version 2) must parse and round-trip byte-for-byte.
#[test]
fn real_toolchest_parts() {
    let Some(inst) = installation() else {
        eprintln!("Vijeo 6.3 not found: skipping");
        return;
    };
    use vijeo_backend_vd63::objects::{Clip, LEGACY, PANEL};
    use vijeo_backend_vd63::toolchest;
    let t = std::time::Instant::now();
    let libs = toolchest::libraries(&inst.frame_dir);
    assert!(libs.len() > 100, "{} libraries", libs.len());
    let (mut ok, mut legacy, mut panels, mut failed, mut clips) = (0, 0, 0, Vec::new(), Vec::new());
    for lib in &libs {
        for (p, r) in toolchest::read_all(lib) {
            match r {
                Ok(c) => {
                    assert!(!c.objects.is_empty());
                    ok += 1;
                    clips.push((format!("{}/{p}", lib.name), c));
                }
                Err(e) if e == LEGACY => legacy += 1,
                Err(e) if e == PANEL => panels += 1,
                Err(e) => failed.push(format!("{}/{p}: {e}", lib.name)),
            }
        }
    }
    eprintln!("parts: {ok} read, {legacy} with legacy header, {panels} whole panels, {} ms", t.elapsed().as_millis());
    for (id, c) in &clips {
        let back = Clip::from_bytes(&c.to_cfb().unwrap()).unwrap();
        assert_eq!(back.stream(), c.stream(), "{id}");
    }
    assert!(failed.is_empty(), "{failed:?}");
    assert!(ok >= 800, "{ok}");
    // Smart objects (v4, v7, and v8 groups): tail and SmartObject animation round-trip identically.
    use vijeo_backend_vd63::objects::Node;
    use vijeo_backend_vd63::widgets::smartobj;
    fn smart<'a>(n: &'a Node, out: &mut Vec<&'a Node>) {
        if n.kind() == "SmartObject" {
            out.push(n);
        }
        n.children().iter().for_each(|(_, c)| smart(c, out));
    }
    let (mut so, mut so_bad) = (0, Vec::new());
    for (id, c) in &clips {
        let mut nodes = Vec::new();
        c.objects.iter().for_each(|n| smart(n, &mut nodes));
        for n in nodes {
            so += 1;
            let Node::Group { tail, .. } = n else { unreachable!() };
            match smartobj::read(n).unwrap() {
                Ok(t) if t.write() == *tail && smartobj::item_id(n).is_some() => {}
                Ok(_) => so_bad.push(format!("{id} {}: differs or missing typed animation", n.name())),
                Err(e) => so_bad.push(format!("{id} {}: {e}", n.name())),
            }
        }
    }
    eprintln!("smart objects: {so}, with issues: {}", so_bad.len());
    assert!(so_bad.is_empty(), "{so_bad:#?}");
    assert!(so >= 400, "{so}");
    let (d, c) = toolchest::find(&libs, r"DateTime\Date_Display_01").unwrap();
    assert_eq!((d.kinds[0].as_str(), d.width, d.height), ("SmartObject", 100, 20));
    assert_eq!(c.objects[0].children().len(), 2);
}
