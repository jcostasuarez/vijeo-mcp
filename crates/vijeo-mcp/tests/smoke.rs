//! MCP smoke tests: spawns the binary and speaks JSON-RPC over stdio.
//! `smoke_*` tests do not launch Vijeo; `live_*` tests (feature `live-vijeo`) do, on temporary files.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next: u64,
    notifications: Vec<Value>,
}

impl Client {
    fn start() -> Self {
        Self::start_with_args(&[])
    }

    fn start_with_args(extra_args: &[&str]) -> Self {
        // Without the user's --probe-models cache: the catalog follows the creatable rule.
        let no_cache = std::env::temp_dir().join("vijeo-mcp-smoke-no-cache");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vijeo-mcp"));
        cmd.arg("--cache-dir").arg(&no_cache);
        for a in extra_args {
            cmd.arg(a);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut c = Client { child, stdin, stdout, next: 1, notifications: Vec::new() };
        let init = c.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "smoke", "version": "0"}}),
        );
        assert_eq!(init["result"]["serverInfo"]["name"], "vijeo-mcp", "{init}");
        c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        c
    }

    fn send(&mut self, v: Value) {
        writeln!(self.stdin, "{v}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let mut line = String::new();
            assert!(self.stdout.read_line(&mut line).unwrap() > 0, "server closed stdout");
            let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("not valid JSON ({e}): {line}"));
            if v["id"] == id {
                return v;
            }
            if v.get("id").is_none() && v.get("method").is_some() {
                self.notifications.push(v);
            }
        }
    }

    /// Returns (is_error, structuredContent or text).
    fn call(&mut self, tool: &str, args: Value) -> (bool, Value) {
        let r = self.request("tools/call", json!({"name": tool, "arguments": args}));
        let res = &r["result"];
        assert!(!res.is_null(), "{r}");
        let is_error = res["isError"].as_bool().unwrap_or(false);
        let body = if res["structuredContent"].is_null() { res["content"][0]["text"].clone() } else { res["structuredContent"].clone() };
        (is_error, body)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // Closing stdin terminates the server, which closes its Vijeo instances (Close + Exit).
        let (_, w) = std::io::pipe().unwrap();
        drop(std::mem::replace(&mut self.stdin, ChildStdin::from(std::os::windows::io::OwnedHandle::from(w))));
        let t = std::time::Instant::now();
        while t.elapsed() < std::time::Duration::from_secs(60) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        eprintln!("server did not exit after closing stdin; killing it");
        let _ = self.child.kill();
    }
}

fn selected_version(inst: &Value) -> vijeo_core::Version {
    let selected = inst["installations"].as_array().unwrap().iter().find(|i| i["selected"] == true).unwrap();
    serde_json::from_value(selected["product_version"].clone()).unwrap()
}

fn protected_workspace_file(inst: &Value, file: &str) -> String {
    let short = inst["installations"]
        .as_array()
        .and_then(|a| a.iter().find(|i| i["selected"] == true))
        .and_then(|i| serde_json::from_value::<vijeo_core::Version>(i["product_version"].clone()).ok())
        .map(|v| v.short())
        .unwrap_or_else(|| "6.3".to_owned());
    format!(r"C:\Users\Public\Documents\Vijeo-Designer {short}\Vijeo-Manager\{file}")
}

#[test]
fn smoke_list_and_catalog() {
    let mut c = Client::start_with_args(&["--profile", "full"]);
    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"vijeo_installations"));

    let (err, inst) = c.call("vijeo_installations", json!({}));
    assert!(!err, "{inst}");
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("no Vijeo installation: only testing global tools");
        return;
    }
    assert_eq!(names.len(), 93, "expected 93 MCP tools in --profile full, got {}: {names:?}", names.len());
    // With 6.3 installed: unsupported capabilities are not listed.
    for t in ["vdz_project_new", "project_open", "target_add", "variable_lookup", "catalog_list_models"] {
        assert!(names.contains(&t), "missing {t}");
    }
    assert!(names.contains(&"variables_import"));
    for removed in [
        "panel_report",
        "action_list",
        "panel_objects",
        "vdz_panel_create",
        "vdz_panel_rename",
        "vdz_panel_delete",
        "vdz_panel_edit",
        "vdz_panel_insert",
        "vdz_variables_import",
    ] {
        assert!(!names.contains(&removed), "duplicate tool {removed} should have been removed");
    }
    assert!(!names.iter().any(|n| n.starts_with("panel_export") || n.contains("download") || (n.contains("import") && *n != "variables_import" && *n != "vdz_panel_import")));

    // MCP resources (reference guides).
    let res_list = c.request("resources/list", json!({}));
    let res_uris: Vec<&str> = res_list["result"]["resources"].as_array().unwrap().iter().map(|r| r["uri"].as_str().unwrap()).collect();
    assert!(res_uris.contains(&"vijeo://guide/offline-tools"), "{res_list}");
    assert!(res_uris.contains(&"vijeo://guide/variables-and-scripts"), "{res_list}");
    let res_read = c.request("resources/read", json!({"uri": "vijeo://guide/offline-tools"}));
    assert!(res_read["result"]["contents"][0]["text"].as_str().unwrap().contains("vdz_validate"), "{res_read}");

    let (err, models) = c.call("catalog_list_models", json!({"creatable": true}));
    assert!(!err, "{models}");
    let ver = selected_version(&inst);
    if ver.minor == 3 {
        // The 6.3.1 catalog adds a P6 Atom model and one driver.
        let has_atom = ver.patch == 1;
        assert_eq!(models["count"], if has_atom { 57 } else { 56 });
        assert_eq!(models["models"].as_array().unwrap().iter().any(|m| m["internal_name"] == "TARGET_HMI_P6_ATOM"), has_atom);
    } else {
        assert!(models["count"].as_u64().unwrap_or(0) >= 50, "expected >=50 creatable models on {ver}: {models}");
    }

    let (err, drivers) = c.call("catalog_list_drivers", json!({}));
    assert!(!err, "{drivers}");
    if ver.minor == 3 {
        let has_atom = ver.patch == 1;
        assert_eq!(drivers["count"], if has_atom { 65 } else { 64 });
    } else {
        assert!(drivers["count"].as_u64().unwrap_or(0) >= 50, "expected >=50 drivers on {ver}: {drivers}");
    }
    let (err, modbus) = c.call("catalog_list_drivers", json!({"manufacturer": "schneider", "transport": "ethernet", "text": "modbus"}));
    assert!(!err, "{modbus}");
    assert!(modbus["drivers"].as_array().unwrap().iter().any(|d| d["id"] == "Schneider_Modbus_TCP"), "{modbus}");

    // .vdz file tools (vdz_copy / vdz_rename / vdz_delete). Real deletion (Recycle Bin) is not tested here to avoid cluttering it.
    assert!(["vdz_copy", "vdz_rename", "vdz_delete"].iter().all(|t| names.contains(t)));
    let (err, msg) = c.call("vdz_delete", json!({"path": r"C:\no-existe-mcp\x.vdz"}));
    assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");
    let (err, msg) = c.call("vdz_rename", json!({"path": r"C:\no-existe-mcp\x.vdz", "name": "B"}));
    assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");
    let example = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz";
    if std::path::Path::new(example).is_file() {
        let dir = std::env::temp_dir().join("vijeo-mcp-smoke-vdz");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("SmokeA.vdz"), dir.join("SmokeB.vdz"));
        let (err, r) = c.call("vdz_copy", json!({"path": example, "dest": a}));
        assert!(!err && r["name"] == "SmokeA", "{r}");
        let (err, msg) = c.call("vdz_copy", json!({"path": example, "dest": a}));
        assert!(err && msg.as_str().unwrap().contains("already exists"), "{msg}");
        let (err, r) = c.call("vdz_copy", json!({"path": example, "dest": a, "name": "Con espacio", "overwrite": true}));
        assert!(!err && r["name"] == "Con espacio", "{r}");
        let (err, r) = c.call("vdz_rename", json!({"path": a, "dest": b}));
        assert!(!err && r["name"] == "SmokeB" && !a.exists() && b.exists(), "{r}");
        let (err, r) = c.call("vdz_rename", json!({"path": b, "name": "Otro"}));
        assert!(!err && r["name"] == "Otro", "{r}");
        let (err, msg) = c.call("vdz_rename", json!({"path": b, "name": "Otro"}));
        assert!(err && msg.as_str().unwrap().contains("already named"), "{msg}");
        let protected_x = protected_workspace_file(&inst, "x.vdz");
        for bad in [json!({"path": example, "dest": protected_x}), json!({"path": example, "dest": dir.join("x.txt")}), json!({"path": example, "dest": dir.join("y.vdz"), "name": "a.b"})] {
            let (err, msg) = c.call("vdz_copy", bad);
            let m = msg.as_str().unwrap();
            assert!(err && (m.contains("[invalid_argument]") || m.contains("[refused]")), "{m}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Offline variables without Vijeo (vdz_variable_list / vdz_variable_edit).
    assert!(names.contains(&"vdz_variable_list") && names.contains(&"vdz_variable_edit"));
    // variable_list (from Vijeo XML) was removed: vdz_variable_list does the same without Vijeo, including with `project`.
    assert!(!names.contains(&"variable_list"));
    let (err, msg) = c.call("vdz_variable_list", json!({}));
    assert!(err && msg.as_str().unwrap().contains("project/path"), "{msg}");
    let (err, msg) = c.call("vdz_variable_edit", json!({"path": r"C:\no-existe-mcp\x.vdz", "edits": [{"op": "add_folder", "path": "A"}]}));
    assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");
    let modbus = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz";
    if std::path::Path::new(modbus).is_file() {
        let (err, vars) = c.call("vdz_variable_list", json!({"path": modbus}));
        assert!(!err, "{vars}");
        assert_eq!(vars["count"], 183);
        let (err, ext) = c.call("vdz_variable_list", json!({"path": modbus, "text": "reTotalEnergy"}));
        assert!(!err && ext["variables"][0]["address"] == "%MF16", "{ext}");
        let out = std::env::temp_dir().join("vijeo-mcp-smoke-vars.vdz");
        let (err, r) = c.call(
            "vdz_variable_edit",
            json!({"path": modbus, "save_as": out, "overwrite": true, "dry_run": true, "edits": [
                {"op": "add", "name": "Smoke.Nivel", "data_type": "REAL", "initial_value": 2.5},
                {"op": "set", "name": "MyController.Energy.iTimeSec", "description": "s"}
            ]}),
        );
        assert!(!err && r["written"] == false && r["variables"].as_array().unwrap().len() == 2, "{r}");
        assert!(!out.exists(), "dry_run must not write");
        for edits in [json!([]), json!([{"op": "add", "name": "Mal Nombre", "data_type": "INT"}]), json!([{"op": "add", "name": "X", "data_type": "WORD"}]), json!([{"op": "delete", "name": "MyController.Energy.reTotalEnergy"}])] {
            let (err, msg) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": edits}));
            assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");
        }
        // Renaming also updates usages (dry_run here) and refuses an already-used name or folder separators.
        let (err, r) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "rename", "name": "MyController.Energy.reTotalEnergy", "new_name": "reEnergia"}]}));
        assert!(!err && r["variables"][0]["name"] == "MyController.Energy.reEnergia", "{r}");
        assert!(r["changes"][0].as_str().unwrap().contains("Panel «Energy» › DataDisplay «TotalEnergy»"), "{r}");
        for new_name in ["iTimeSec", "A.b", "mal nombre"] {
            let (err, msg) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "rename", "name": "MyController.Energy.reTotalEnergy", "new_name": new_name}]}));
            assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{new_name}: {msg}");
        }
        // Moving to another folder (created automatically) also updates usages.
        let (err, r) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "move", "name": "xRTCSyncDone", "to": "Mcp.Sub"}]}));
        assert!(!err && r["variables"][0]["name"] == "Mcp.Sub.xRTCSyncDone" && r["changes"][0].as_str().unwrap().contains("Actions"), "{r}");
        // Moving a folder with all its contents; a placeholder ($) that would be left without folders is refused.
        let (err, r) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "move_folder", "path": "MyController.System", "to": "Mcp"}]}));
        assert!(!err && r["variables"].as_array().unwrap().iter().any(|v| v["name"] == "Mcp.System.xStatManMode"), "{r}");
        let (err, msg) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "move", "name": "MyController.System.xStatManMode", "to": ""}]}));
        assert!(err && msg.as_str().unwrap().contains("placeholder"), "{msg}");
        // Folders too; renaming `MyController` updates indirect variable templates (`wRefComErrorCode`).
        let (err, r) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "rename_folder", "path": "MyController.Energy", "new_name": "Energia"}]}));
        assert!(!err && r["variables"].as_array().unwrap().iter().any(|v| v["name"] == "MyController.Energia.reTotalEnergy"), "{r}");
        let (err, r) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "rename_folder", "path": "MyController", "new_name": "Ctl"}]}));
        assert!(!err && r["changes"].as_array().unwrap().iter().any(|c| c.as_str().unwrap().contains("indirect template(s)")), "{r}");
        // Deletion is refused with details on where the variable is used (screen and object).
        let (_, msg) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "delete", "name": "MyController.Energy.reTotalEnergy"}]}));
        assert!(msg.as_str().unwrap().contains("Panel «Energy» › DataDisplay «TotalEnergy»"), "{msg}");

        // Pagination and filters for vdz_variable_list.
        let (err, page) = c.call("vdz_variable_list", json!({"path": modbus, "limit": 5, "offset": 2}));
        assert!(!err && page["total"] == 183 && page["returned"] == 5 && page["count"] == 5 && page["truncated"] == true, "{page}");
        let (err, by_folder) = c.call("vdz_variable_list", json!({"path": modbus, "folder": "MyController.Energy", "data_type": "REAL"}));
        assert!(!err && by_folder["count"].as_u64().unwrap() >= 1 && by_folder["variables"].as_array().unwrap().iter().all(|v| v["data_type"] == "REAL"), "{by_folder}");

        let (err, x) = c.call("vdz_cross_references", json!({"path": modbus, "variable": "reTotalEnergy"}));
        assert!(!err && x["count"] == 1 && x["broken"].as_array().unwrap().is_empty(), "{x}");
        assert!(x["references"][0]["references"].as_array().unwrap().iter().any(|l| l == "Panel «Energy» › DataDisplay «TotalEnergy»"), "{x}");
        let (err, all) = c.call("vdz_cross_references", json!({"path": modbus}));
        assert!(!err && all["count"].as_u64().unwrap() > 100 && !all["unused"].as_array().unwrap().is_empty(), "{all}");
        let (err, only_u) = c.call("vdz_cross_references", json!({"path": modbus, "only_unused": true, "limit": 3}));
        assert!(!err && only_u["references"].as_array().unwrap().is_empty() && only_u["unused"].as_array().unwrap().len() == 3 && only_u["truncated"] == true, "{only_u}");

        // Offline tools: vdz_panel_objects, vdz_action_list, vdz_panel_report, vdz_validate, script_lint(path), variable_lookup(path).
        let (err, objs) = c.call("vdz_panel_objects", json!({"path": modbus, "panel": "Energy"}));
        assert!(!err && objs["count"].as_u64().unwrap() > 0, "{objs}");
        let (err, acts) = c.call("vdz_action_list", json!({"path": modbus}));
        assert!(!err && acts["actions"].is_array(), "{acts}");
        let (err, prep) = c.call("vdz_panel_report", json!({"path": modbus}));
        assert!(!err && prep["count"].as_u64().unwrap() > 0, "{prep}");
        let (err, val) = c.call("vdz_validate", json!({"path": modbus, "include_scripts": false}));
        assert!(!err && !val["targets_checked"].as_array().unwrap().is_empty(), "{val}");
        let (err, lint) = c.call("script_lint", json!({"path": modbus, "script": "int x = 1;"}));
        assert!(!err && lint["scripts_checked"] == 1 && lint["errors"] == 0, "{lint}");
        let (err, lk) = c.call("variable_lookup", json!({"path": modbus, "name": "MyController.Energy.reTotalEnergy"}));
        assert!(!err && lk["exists"] == true && lk["data_type"] == "REAL", "{lk}");
        let (err, lk_miss) = c.call("variable_lookup", json!({"path": modbus, "name": "NoExisteVar"}));
        assert!(!err && lk_miss["exists"] == false, "{lk_miss}");

        // Unified offline panel lifecycle and editing (dry_run).
        let (err, pc) = c.call("panel_create", json!({"path": modbus, "name": "SmokePanel", "dry_run": true}));
        assert!(!err && pc["written"] == false && pc["name"] == "SmokePanel" && pc["group"] == "Base Panels", "{pc}");
        let (err, pcp) = c.call("panel_create", json!({"path": modbus, "kind": "popup", "name": "SmokePopup", "dry_run": true}));
        assert!(!err && pcp["written"] == false && pcp["name"] == "SmokePopup" && pcp["group"] == "Popup Windows" && pcp["path"] == "SmokePopup\\Panel1" && pcp["panel_id"].as_u64().unwrap() >= 10001, "{pcp}");
        let (err, pcp_bad) = c.call("panel_create", json!({"path": modbus, "kind": "popup", "name": "SmokePopup", "folder": "F1", "dry_run": true}));
        assert!(err && pcp_bad.as_str().unwrap().contains("[invalid_argument]"), "{pcp_bad}");
        let (err, pcl) = c.call("vdz_panel_clone", json!({"path": modbus, "source_panel": "Energy", "new_name": "EnergyCopy", "dry_run": true}));
        assert!(!err && pcl["written"] == false && pcl["name"] == "EnergyCopy", "{pcl}");
        let (err, pr) = c.call("panel_rename", json!({"path": modbus, "panel": "Energy", "new_name": "EnergiaPanel", "dry_run": true}));
        assert!(!err && pr["written"] == false && pr["name"] == "EnergiaPanel", "{pr}");
        let (err, pd) = c.call("panel_delete", json!({"path": modbus, "panel": "Energy", "force": true, "dry_run": true}));
        assert!(!err && pd["written"] == false, "{pd}");
        let (err, pf) = c.call("vdz_panel_folder_create", json!({"path": modbus, "folder": "SmokeFolder", "dry_run": true}));
        assert!(!err && pf["written"] == false && pf["name"] == "SmokeFolder", "{pf}");
        assert!(names.contains(&"vdz_panel_folder_rename"), "missing vdz_panel_folder_rename");
        let carpetas = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(r"..\..\docs\reference\vd-6.3\corpus\McpCarpetas.vdz");
        if carpetas.is_file() {
            let (err, pfr) = c.call("vdz_panel_folder_rename", json!({"path": carpetas, "group": "base", "folder": "Folder0", "new_name": "SmokeRenamed", "dry_run": true}));
            assert!(!err && pfr["written"] == false && pfr["name"] == "SmokeRenamed" && pfr["folder"] == "SmokeRenamed", "{pfr}");
        }
        let (err, pfr_miss) = c.call("vdz_panel_folder_rename", json!({"path": modbus, "folder": "NoExisteCarpeta", "new_name": "X", "dry_run": true}));
        assert!(err && pfr_miss.as_str().unwrap().contains("[invalid_argument]"), "{pfr_miss}");
        let (err, pe) = c.call("panel_edit", json!({"path": modbus, "panel": "Energy", "dry_run": true, "return_objects": false, "operations": [{"op": "move", "object": "TotalEnergy", "dx": 5, "dy": 0}]}));
        assert!(!err && pe["written"] == false && pe["objects"].as_array().is_none_or(Vec::is_empty) && !pe["changes"].as_array().unwrap().is_empty(), "{pe}");
        let (err, pi) = c.call("panel_insert", json!({"path": modbus, "panel": "Energy", "dry_run": true, "return_objects": false, "items": [{"create": {"type": "text", "text": "Hola"}, "x": 10, "y": 10}]}));
        assert!(!err && pi["written"] == false && pi["objects"].as_array().is_none_or(Vec::is_empty) && !pi["changes"].as_array().unwrap().is_empty(), "{pi}");
        let (err, vi) = c.call("variables_import", json!({"path": modbus, "dry_run": true, "variables": [{"name": "SmokeImp.Test1", "data_type": "INT", "initial_value": "7"}]}));
        assert!(!err && vi["written"] == false && vi["added"] == 1, "{vi}");
    }
    // panel_list (from Vijeo XML) was removed: vdz_panel_list does the same without Vijeo, with folders, masters, and popups.
    if std::path::Path::new(modbus).is_file() {
        let (err, s) = c.call("vdz_panel_list", json!({"path": modbus}));
        assert!(!err && s["count"] == 18, "{s}");
        let all = s["panels"].as_array().unwrap();
        assert!(all.iter().any(|x| x["panel_ref"] == r"BP:\Energy" && x["number"] == 3), "{s}");
        assert!(all.iter().any(|x| x["window"] == "ComErrorCodes" && x["window_number"] == 1 && x["number"] == 10001), "{s}");
        let (err, s) = c.call("vdz_panel_list", json!({"path": modbus, "group": "master"}));
        assert!(!err && s["count"] == 2, "{s}");
    }
    assert!(names.contains(&"vdz_panel_list") && !names.contains(&"panel_list"));
    let (err, msg) = c.call("vdz_panel_list", json!({}));
    assert!(err && msg.as_str().unwrap().contains("project/path"), "{msg}");
    // project_cross_references (from Vijeo XML) was removed: vdz_cross_references does the same without Vijeo.
    assert!(names.contains(&"vdz_cross_references") && !names.contains(&"project_cross_references"));
    let (err, msg) = c.call("vdz_cross_references", json!({}));
    assert!(err && msg.as_str().unwrap().contains("project/path"), "{msg}");

    // project_show_in_vijeo: errors are caught before launching Vijeo (none of these launch it).
    assert!(names.contains(&"project_show_in_vijeo"));
    for args in [json!({}), json!({"path": r"C:\no\existe.vdz", "project": 1}), json!({"path": r"C:\no-existe-mcp\x.vdz"}), json!({"path": r"C:\x.txt"})] {
        let (err, msg) = c.call("project_show_in_vijeo", args);
        assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");
    }
    let (err, msg) = c.call("project_show_in_vijeo", json!({"project": 99}));
    assert!(err && msg.as_str().unwrap().contains("[project_not_found]"), "{msg}");

    // Name validation before touching Vijeo.
    let (err, msg) = c.call("project_rename", json!({"project": 99, "name": "a.b"}));
    assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");
    assert!(names.contains(&"panel_create"));
    let (err, msg) = c.call("panel_create", json!({"project": 99, "target": "HMI1", "name": "a.b"}));
    assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");
    let (err, msg) = c.call("panel_create", json!({"project": 99, "target": "HMI1"}));
    assert!(err && msg.as_str().unwrap().contains("[project_not_found]"), "{msg}");
    let (err, msg) = c.call("panel_create", json!({"project": 99, "target": "HMI1", "kind": "popup", "name": "Avisos"}));
    assert!(err && msg.as_str().unwrap().contains("[project_not_found]"), "{msg}");
    let (err, msg) = c.call("panel_create", json!({"project": 99, "target": "HMI1", "kind": "popup", "name": "Mal nombre"}));
    assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");
    let (err, _) = c.call("panel_create", json!({"project": 99, "target": "HMI1", "kind": "master"}));
    assert!(err, "unknown kind");
    assert!(names.contains(&"equipment_add"));
    for args in [
        json!({"project": 99, "target": "HMI1", "driver": "Modbus TCP", "name": "PLC 1"}),
        json!({"project": 99, "target": "HMI1", "driver": "Modbus TCP", "ip_address": "192.168.1"}),
        json!({"project": 99, "target": "HMI1", "driver": " "}),
    ] {
        let (err, msg) = c.call("equipment_add", args);
        assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");
    }
    let (err, msg) = c.call("equipment_add", json!({"project": 99, "target": "HMI1", "driver": "Modbus TCP"}));
    assert!(err && msg.as_str().unwrap().contains("[project_not_found]"), "{msg}");
    assert!(names.contains(&"panel_rename") && names.contains(&"panel_delete"));
    let (err, msg) = c.call("panel_rename", json!({"project": 99, "target": "HMI1", "panel": "Start", "new_name": "Inicio 2"}));
    assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");
    let (err, msg) = c.call("panel_rename", json!({"project": 99, "target": "HMI1", "kind": "popup", "panel": "Pop", "new_name": "Avisos"}));
    assert!(err && msg.as_str().unwrap().contains("[project_not_found]"), "{msg}");
    let (err, _) = c.call("panel_rename", json!({"project": 99, "target": "HMI1", "kind": "master", "panel": "Std", "new_name": "X"}));
    assert!(err, "unknown kind");
    let (err, msg) = c.call("panel_delete", json!({"project": 99, "target": "HMI1", "panel": "Start"}));
    assert!(err && msg.as_str().unwrap().contains("[project_not_found]"), "{msg}");

    let (err, status) = c.call("vijeo_status", json!({}));
    assert!(!err, "{status}");
    assert_eq!(status["capabilities"]["build"]["state"], "supported");
    assert!(status["capabilities"].get("xml_import").is_none() && status["capabilities"].get("panel_object").is_none());

    // Validation errors: do not launch Vijeo.
    let (err, msg) = c.call("project_open", json!({"path": "C:\\x\\proyecto.SwxCF"}));
    assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");
    let (err, msg) = c.call(
        "project_open",
        json!({"path": protected_workspace_file(&inst, "x.vdz")}),
    );
    assert!(err && msg.as_str().unwrap().contains("[refused]"), "{msg}");
    let (err, msg) = c.call("project_info", json!({"project": 99}));
    assert!(err && msg.as_str().unwrap().contains("[project_not_found]"), "{msg}");
    let parsed_err: Value = serde_json::from_str(msg.as_str().unwrap()).expect("structured JSON error");
    assert_eq!(parsed_err["code"], "project_not_found");
    assert!(parsed_err["hint"].as_str().is_some(), "{parsed_err}");
    let (err, msg) = c.call("variables_import", json!({"project": 99, "csv": "C:\\x\\v.csv"}));
    assert!(err && msg.as_str().unwrap().contains("[project_not_found]"), "{msg}");
}

/// Tools that do not open Vijeo: variables CSV, XSD validation (System.Xml), and DataConverter.
#[test]
fn smoke_file_tools() {
    let mut c = Client::start();
    let (_, inst) = c.call("vijeo_installations", json!({}));
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("no Vijeo installation: skipping");
        return;
    }
    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-files");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let csv = dir.join("vars.csv");
    let vars = json!([
        {"name": "Planta.Marcha", "data_type": "BOOL", "address": "%M1", "scan_group": "PLC", "alarm": {"message": "Motor en marcha"}},
        {"name": "Contador", "data_type": "int", "initial_value": "5", "description": "Año"}
    ]);
    let (err, r) = c.call("variables_generate_csv", json!({"path": csv, "language": "Español", "variables": vars}));
    assert!(!err && r["variables"] == 2 && r["folders"] == 1, "{r}");
    let bytes = std::fs::read(&csv).unwrap();
    let v = selected_version(&inst);
    let header = format!("'5.1.0, Vijeo-Designer {}.{}.{} CSV output\r\nType,Name,", v.major, v.minor, v.patch);
    assert!(bytes.starts_with(header.as_bytes()), "{:?}", bytes.get(..60));
    assert!(bytes.windows(14).any(|w| w == b"Folder,Planta,"));
    let (err, msg) = c.call("variables_generate_csv", json!({"path": csv, "variables": vars}));
    assert!(err && msg.as_str().unwrap().contains("already exists"), "{msg}");
    let (err, msg) = c.call("variables_generate_csv", json!({"path": dir.join("b.csv"), "variables": [{"name": "X", "data_type": "WORD"}]}));
    assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");

    let xml = dir.join("p.vxml");
    std::fs::write(&xml, "<?xml version=\"1.0\"?>\n<Project Name=\"P\"><Desconocido/></Project>").unwrap();
    let (err, v) = c.call("xml_validate", json!({"path": xml}));
    assert!(!err && v["valid"] == false && v["errors"].as_u64().unwrap() > 0 && v["fatal"].is_null(), "{v}");
    assert!(!v["summary"].as_array().unwrap().is_empty() && v["issues"][0]["line"].as_u64() > Some(0), "{v}");
    std::fs::write(&xml, "<Project><Target></Project>").unwrap();
    let (err, v) = c.call("xml_validate", json!({"path": xml}));
    assert!(!err && v["valid"] == false && v["fatal"].is_string(), "{v}");

    let input = dir.join("in");
    std::fs::create_dir_all(&input).unwrap();
    let (err, d) = c.call("data_convert", json!({"input": input.join("nada.dat"), "output": dir.join("out"), "mode": "to_csv"}));
    assert!(err, "nonexistent input: {d}");
    std::fs::write(input.join("roto.dat"), b"not a valid log").unwrap();
    let (err, d) = c.call("data_convert", json!({"input": input.join("roto.dat"), "output": dir.join("out"), "mode": "to_csv", "headers": true}));
    // DataConverter exits with 0 and leaves an empty CSV: `ok` marks it failed based on its output.
    assert!(!err && d["ok"] == false && d["exit_code"] == 0, "{d}");
    assert!(d["errors"][0].as_str().unwrap().contains("Not a valid DAT file"), "{d}");
    let (err, msg) = c.call("data_convert", json!({"input": input, "output": dir.join("out"), "mode": "csv_to_rcp"}));
    assert!(err && msg.as_str().unwrap().contains("recipe_dir"), "{msg}");
}

/// Offline I/O tools: `target_config` with `scan_group_details`, `vdz_equipment_add`, `vdz_scangroup_edit`, and `vdz_equipment_remove`.
#[test]
fn smoke_offline_io_tools() {
    let mut c = Client::start();
    let (_, inst) = c.call("vijeo_installations", json!({}));
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("no Vijeo installation: skipping");
        return;
    }

    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for t in ["vdz_equipment_add", "vdz_equipment_remove", "vdz_scangroup_edit"] {
        assert!(names.contains(&t), "missing {t}");
    }

    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
    if !corpus.is_file() {
        eprintln!("missing corpus McpCarpetas.vdz: skipping");
        return;
    }

    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-offline-io");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let work = dir.join("McpCarpetas_io.vdz");
    std::fs::copy(&corpus, &work).unwrap();

    // 1. target_config returns populated scan_group_details (and keeps scan_groups for compatibility).
    let (err, cfg) = c.call("target_config", json!({"path": work}));
    assert!(!err, "{cfg}");
    let eq0 = &cfg["targets"][0]["drivers"][0]["equipment"][0];
    assert_eq!(eq0["scan_groups"], json!(["ScanGroup1"]), "{eq0}");
    assert_eq!(eq0["scan_group_details"][0]["name"], "ModbusEquipment01SG01", "{eq0}");
    assert_eq!(eq0["scan_group_details"][0]["storage"], "ScanGroup1", "{eq0}");
    assert_eq!(eq0["scan_group_details"][0]["scan_mode"], "medium", "{eq0}");
    assert_eq!(eq0["scan_group_details"][0]["scan_rate_display"], "Medium (250 ms)", "{eq0}");
    assert_eq!(eq0["scan_group_details"][0]["scan_rate_ms"], 250, "{eq0}");
    assert_eq!(eq0["scan_group_details"][0]["data_sharing"], 0, "{eq0}");

    // 2. vdz_equipment_add (dry_run) does not write; invalid scan_rate_ms (500) is rejected cleanly.
    let (err, bad_rate) = c.call(
        "vdz_equipment_add",
        json!({
            "path": work,
            "driver": "ModbusTCP",
            "name": "PLC_BadRate",
            "ip_address": "10.0.0.76",
            "scan_rate_ms": 500,
            "dry_run": true
        }),
    );
    assert!(err, "expected 500 ms to be rejected, got: {bad_rate}");

    let (err, dry) = c.call(
        "vdz_equipment_add",
        json!({
            "path": work,
            "driver": "ModbusTCP",
            "name": "PLC_Smoke2",
            "ip_address": "10.0.0.77",
            "port": 5020,
            "unit_id": 3,
            "scan_group_name": "PLC_Smoke2_SG",
            "scan_mode": "user_defined",
            "scan_interval": "00:05",
            "dry_run": true
        }),
    );
    assert!(!err && dry["written"] == false && dry["equipment"]["name"] == "PLC_Smoke2", "{dry}");
    let (err, cfg_dry) = c.call("target_config", json!({"path": work}));
    assert!(!err && cfg_dry["targets"][0]["drivers"][0]["equipment"].as_array().unwrap().len() == 1, "{cfg_dry}");

    // 3. vdz_equipment_add (real write) adds the equipment and its scan group (UserDefined 00:05 = 5000 ms).
    let (err, added) = c.call(
        "vdz_equipment_add",
        json!({
            "path": work,
            "driver": "ModbusTCP",
            "name": "PLC_Smoke2",
            "ip_address": "10.0.0.77",
            "port": 5020,
            "unit_id": 3,
            "scan_group_name": "PLC_Smoke2_SG",
            "scan_mode": "user_defined",
            "scan_interval": "00:05"
        }),
    );
    assert!(
        !err && added["written"] == true
            && added["equipment"]["ip_address"] == "10.0.0.77"
            && added["scan_group"]["scan_rate_ms"] == 5000
            && added["scan_group"]["scan_mode"] == "user_defined"
            && added["scan_group"]["scan_interval"] == "00:05",
        "{added}"
    );

    let (err, cfg_added) = c.call("target_config", json!({"path": work}));
    assert!(!err, "{cfg_added}");
    let eqs = cfg_added["targets"][0]["drivers"][0]["equipment"].as_array().unwrap();
    assert_eq!(eqs.len(), 2, "{cfg_added}");
    let eq2 = eqs.iter().find(|e| e["name"] == "PLC_Smoke2").expect("PLC_Smoke2 in target_config");
    assert_eq!(eq2["scan_group_details"][0]["name"], "PLC_Smoke2_SG", "{eq2}");
    assert_eq!(eq2["scan_group_details"][0]["scan_rate_ms"], 5000, "{eq2}");
    assert_eq!(eq2["scan_group_details"][0]["scan_interval"], "00:05", "{eq2}");

    // 4. vdz_scangroup_edit (rename + change to Fast = 50 ms).
    let (err, edited) = c.call(
        "vdz_scangroup_edit",
        json!({
            "path": work,
            "scan_group": "PLC_Smoke2_SG",
            "new_name": "PLC_Smoke2_Fast",
            "scan_mode": "fast"
        }),
    );
    assert!(
        !err && edited["written"] == true
            && edited["changes"].as_array().unwrap().len() == 2
            && edited["scan_group"]["name"] == "PLC_Smoke2_Fast"
            && edited["scan_group"]["scan_mode"] == "fast"
            && edited["scan_group"]["scan_rate_ms"] == 50,
        "{edited}"
    );
    // 4b. vdz_scangroup_edit targeting by equipment alone (omitting scan_group) -> Slow (1000 ms).
    let (err, edited_eq) = c.call(
        "vdz_scangroup_edit",
        json!({
            "path": work,
            "equipment": "PLC_Smoke2",
            "scan_mode": "slow"
        }),
    );
    assert!(
        !err && edited_eq["written"] == true
            && edited_eq["scan_group"]["scan_mode"] == "slow"
            && edited_eq["scan_group"]["scan_rate_ms"] == 1000,
        "{edited_eq}"
    );
    let (err, cfg_edited) = c.call("target_config", json!({"path": work}));
    assert!(!err, "{cfg_edited}");
    let eq2 = cfg_edited["targets"][0]["drivers"][0]["equipment"].as_array().unwrap().iter().find(|e| e["name"] == "PLC_Smoke2").unwrap();
    assert_eq!(eq2["scan_group_details"][0]["name"], "PLC_Smoke2_Fast", "{eq2}");
    assert_eq!(eq2["scan_group_details"][0]["scan_rate_ms"], 1000, "{eq2}");
    assert_eq!(eq2["scan_group_details"][0]["scan_mode"], "slow", "{eq2}");

    // 5. vdz_equipment_remove (dry_run and real write).
    let (err, rem_dry) = c.call(
        "vdz_equipment_remove",
        json!({"path": work, "driver": "ModbusTCP", "equipment": "PLC_Smoke2", "dry_run": true}),
    );
    assert!(!err && rem_dry["written"] == false && rem_dry["removed_scan_groups"] == json!(["PLC_Smoke2_Fast"]), "{rem_dry}");
    let (err, rem) = c.call(
        "vdz_equipment_remove",
        json!({"path": work, "driver": "ModbusTCP", "equipment": "PLC_Smoke2"}),
    );
    assert!(!err && rem["written"] == true && rem["removed_scan_groups"] == json!(["PLC_Smoke2_Fast"]), "{rem}");

    let (err, cfg_final) = c.call("target_config", json!({"path": work}));
    assert!(!err, "{cfg_final}");
    let eqs_final = cfg_final["targets"][0]["drivers"][0]["equipment"].as_array().unwrap();
    assert_eq!(eqs_final.len(), 1, "{cfg_final}");
    assert_eq!(eqs_final[0]["name"], "M221_Controller", "{cfg_final}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// Numeric (analog) alarms via `vdz_variable_edit`: `add`, `set` (update and clear a limit with `null`), and `delete_alarm`.
#[test]
fn smoke_numeric_alarms() {
    let mut c = Client::start();
    let (_, inst) = c.call("vijeo_installations", json!({}));
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("no Vijeo installation: skipping");
        return;
    }

    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
    if !corpus.is_file() {
        eprintln!("missing corpus McpCarpetas.vdz: skipping");
        return;
    }

    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-num-alarms");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let work = dir.join("McpCarpetas_num_alarm.vdz");
    std::fs::copy(&corpus, &work).unwrap();

    // 1. Create a REAL variable with a limit-based numeric alarm.
    let (err, r) = c.call(
        "vdz_variable_edit",
        json!({
            "path": work,
            "edits": [{
                "op": "add",
                "name": "TempReactor",
                "data_type": "REAL",
                "alarm": {
                    "enabled": true,
                    "message": "Temperature out of range",
                    "alarm_type": "limit",
                    "deadband": 1.5,
                    "lo": 10.0,
                    "hi": 80.0,
                    "hihi": 95.0,
                    "severity": 5
                }
            }]
        }),
    );
    assert!(!err && r["written"] == true, "{r}");
    let v = &r["variables"][0];
    assert_eq!(v["name"], "TempReactor", "{v}");
    assert_eq!(v["extra"]["AlarmLo"], "10", "{v}");
    assert_eq!(v["extra"]["AlarmHi"], "80", "{v}");
    assert_eq!(v["extra"]["AlarmHiHi"], "95", "{v}");
    assert_eq!(v["extra"]["AlarmDeadband"], "1.5", "{v}");

    // 2. Modify limits (disable hihi with null and raise hi to 85.0).
    let (err, r2) = c.call(
        "vdz_variable_edit",
        json!({
            "path": work,
            "edits": [{
                "op": "set",
                "name": "TempReactor",
                "alarm": {
                    "hi": 85.0,
                    "hihi": null
                }
            }]
        }),
    );
    assert!(!err && r2["written"] == true, "{r2}");
    let v2 = &r2["variables"][0];
    assert_eq!(v2["extra"]["AlarmHi"], "85", "{v2}");
    assert!(v2["extra"].get("AlarmHiHi").is_none(), "hihi should have been disabled: {v2}");

    // 3. Delete the alarm with delete_alarm.
    let (err, r3) = c.call(
        "vdz_variable_edit",
        json!({
            "path": work,
            "edits": [{"op": "delete_alarm", "name": "TempReactor"}]
        }),
    );
    assert!(!err && r3["written"] == true, "{r3}");
    let v3 = &r3["variables"][0];
    assert!(v3["extra"].get("Alarm").is_none() && v3["extra"].get("AlarmHi").is_none(), "{v3}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// Wave 6 offline tools: `vdz_panel_render`, `vdz_diff`, `vdz_doc_export`, `vdz_action_edit`, `vdz_subsystems`, and `vdz_security_user_edit`.
#[test]
fn smoke_wave6_offline_tools() {
    let mut c = Client::start();
    let (_, inst) = c.call("vijeo_installations", json!({}));
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("no Vijeo installation: skipping");
        return;
    }

    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 78, "expected 78 MCP tools in default offline-build profile, got {}: {names:?}", names.len());
    for t in [
        "vdz_project_new",
        "project_build",
        "project_show_in_vijeo",
        "vdz_panel_folder_rename",
        "vdz_popup_window_edit",
        "target_migrate",
        "vdz_panel_render",
        "vdz_diff",
        "vdz_doc_export",
        "vdz_action_edit",
        "vdz_scripts",
        "vdz_subsystems",
        "vdz_resource_edit",
        "vdz_toolchest",
        "vdz_data_files",
        "vdz_function_keys",
        "vdz_peripherals",
        "vdz_alarm_group_edit",
        "vdz_security_user_edit",
        "vdz_recipes_edit",
        "vdz_datalogging_edit",
        "vdz_driver_edit",
        "vdz_plc_dialog_table",
        "vdz_variable_export_csv",
        "vdz_target_lifecycle",
        "vdz_batch",
    ] {
        assert!(names.contains(&t), "missing {t}");
    }

    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-wave6");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 1. vdz_panel_render + vdz_doc_export on Compact_Modbus SL_M221_Book.vdz
    let modbus = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz";
    if std::path::Path::new(modbus).is_file() {
        let (err, r) = c.call("vdz_panel_render", json!({"path": modbus, "panel": "Energy", "show_grid": true}));
        assert!(!err, "{r}");
        assert!(r["width"].as_u64().unwrap() > 0 && r["object_count"].as_u64().unwrap() > 0, "{r}");
        assert!(r["svg"].as_str().unwrap().contains("<svg"), "{r}");

        let svg_out = dir.join("energy.svg");
        let (err, r_file) = c.call(
            "vdz_panel_render",
            json!({"path": modbus, "panel": "Energy", "save_svg": svg_out, "include_svg": false}),
        );
        assert!(!err, "{r_file}");
        assert!(r_file.get("svg").is_none(), "include_svg=false must not return svg: {r_file}");
        assert_eq!(r_file["saved_path"].as_str().unwrap(), svg_out.to_string_lossy());
        assert!(std::fs::read_to_string(&svg_out).unwrap().contains("<svg"));

        // Protected path rejected for save_svg and save_png.
        let (_, inst_info) = c.call("vijeo_installations", json!({}));
        let (err, msg) = c.call(
            "vdz_panel_render",
            json!({"path": modbus, "panel": "Energy", "save_svg": protected_workspace_file(&inst_info, "bad.svg")}),
        );
        assert!(err && msg.as_str().unwrap().contains("[refused]"), "{msg}");

        let (err, msg) = c.call(
            "vdz_panel_render",
            json!({"path": modbus, "panel": "Energy", "save_png": protected_workspace_file(&inst_info, "bad.png")}),
        );
        assert!(err && msg.as_str().unwrap().contains("[refused]"), "{msg}");

        // save_png + include_image: returns image/png block and saves a valid PNG.
        let png_out = dir.join("energy.png");
        let raw_png = c.request(
            "tools/call",
            json!({"name": "vdz_panel_render", "arguments": {"path": modbus, "panel": "Energy", "save_png": png_out, "include_image": true}}),
        );
        let res_png = &raw_png["result"];
        assert!(!res_png["isError"].as_bool().unwrap_or(false), "{raw_png}");
        assert_eq!(res_png["structuredContent"]["png_path"].as_str().unwrap(), png_out.to_string_lossy());
        assert!(res_png["structuredContent"].get("svg").is_none(), "save_png/include_image omits svg by default: {res_png}");
        assert!(res_png["structuredContent"].get("png_base64").is_none(), "png_base64 must not be duplicated in JSON: {res_png}");
        let png_bytes = std::fs::read(&png_out).unwrap();
        assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "invalid PNG on disk");
        let content_blocks = res_png["content"].as_array().unwrap();
        assert_eq!(content_blocks.len(), 2, "must return text + image: {res_png}");
        assert_eq!(content_blocks[1]["type"].as_str(), Some("image"));
        assert_eq!(content_blocks[1]["mimeType"].as_str(), Some("image/png"));
        assert!(!content_blocks[1]["data"].as_str().unwrap_or("").is_empty());

        // vdz_doc_export inline and to file.
        let (err, doc) = c.call("vdz_doc_export", json!({"path": modbus, "include_scripts": true, "include_xrefs": true}));
        assert!(!err, "{doc}");
        assert!(doc["variable_count"].as_u64().unwrap() > 100 && doc["screen_count"].as_u64().unwrap() > 0, "{doc}");
        assert!(doc["markdown"].as_str().unwrap().starts_with('#'), "{doc}");

        let md_out = dir.join("modbus_docs.md");
        let (err, doc_file) = c.call("vdz_doc_export", json!({"path": modbus, "save_to": md_out}));
        assert!(!err, "{doc_file}");
        assert!(doc_file.get("markdown").is_none(), "save_to must not dump markdown inline by default: {doc_file}");
        assert!(std::fs::read_to_string(&md_out).unwrap().starts_with('#'));

        // vdz_diff identical against itself.
        let (err, same) = c.call("vdz_diff", json!({"path_a": modbus, "path_b": modbus}));
        assert!(!err && same["identical"] == true, "{same}");
    }

    // 2. vdz_action_edit, vdz_diff with changes, and vdz_security_user_edit on a copy of McpCarpetas.vdz
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
    if corpus.is_file() {
        let base_copy = dir.join("McpCarpetas_base.vdz");
        let work = dir.join("McpCarpetas_w6.vdz");
        std::fs::copy(&corpus, &base_copy).unwrap();
        std::fs::copy(&corpus, &work).unwrap();

        // vdz_action_edit (dry_run + real write with compiled script + delete).
        let (err, act_dry) = c.call(
            "vdz_action_edit",
            json!({
                "path": work,
                "dry_run": true,
                "operations": [{
                    "op": "add_global",
                    "trigger": {"kind": "periodic", "frequency": 2.0},
                    "description": "SmokeGlobalAct",
                    "operations": [{"op": "script", "script": "int x = 1;"}]
                }]
            }),
        );
        assert!(!err && act_dry["written"] == false && act_dry["global_count"].as_u64().unwrap() >= 1, "{act_dry}");

        let (err, act_write) = c.call(
            "vdz_action_edit",
            json!({
                "path": work,
                "operations": [{
                    "op": "add_global",
                    "trigger": {"kind": "periodic", "frequency": 2.0},
                    "description": "SmokeGlobalAct",
                    "operations": [{"op": "script", "script": "int x = 1;"}]
                }]
            }),
        );
        assert!(!err && act_write["written"] == true, "{act_write}");
        let (err, acts) = c.call("vdz_action_list", json!({"path": work}));
        assert!(!err && acts["count"].as_u64().unwrap() >= 1, "{acts}");

        // vdz_diff detects the added action against the original copy.
        let (err, diff) = c.call("vdz_diff", json!({"path_a": base_copy, "path_b": work}));
        assert!(!err && diff["identical"] == false && diff["summary"]["actions_added"].as_u64().unwrap() >= 1, "{diff}");

        // Delete the added action.
        let added_idx = acts["actions"].as_array().unwrap().last().unwrap()["index"].as_u64().unwrap();
        let (err, act_del) = c.call(
            "vdz_action_edit",
            json!({"path": work, "operations": [{"op": "delete_global", "index": added_idx}]}),
        );
        assert!(!err && act_del["written"] == true, "{act_del}");

        // vdz_security_user_edit: dry_run, add, set, read with vdz_subsystems, remove.
        let (err, sec_dry) = c.call(
            "vdz_security_user_edit",
            json!({
                "path": work,
                "dry_run": true,
                "operations": [{"op": "add", "name": "OperSmoke", "password": "pw1", "description": "Test"}]
            }),
        );
        assert!(!err && sec_dry["written"] == false, "{sec_dry}");

        let (err, sec_add) = c.call(
            "vdz_security_user_edit",
            json!({
                "path": work,
                "operations": [{"op": "add", "name": "OperSmoke", "password": "pw1", "description": "Inicial"}]
            }),
        );
        assert!(!err && sec_add["written"] == true, "{sec_add}");
        assert!(sec_add["users"].as_array().unwrap().iter().any(|u| u["name"] == "OperSmoke" && u["has_password"] == true), "{sec_add}");

        let (err, sec_set) = c.call(
            "vdz_security_user_edit",
            json!({
                "path": work,
                "operations": [{"op": "set", "name": "OperSmoke", "description": "Actualizado"}]
            }),
        );
        assert!(!err && sec_set["written"] == true, "{sec_set}");
        assert!(sec_set["users"].as_array().unwrap().iter().any(|u| u["name"] == "OperSmoke" && u["description"] == "Actualizado"), "{sec_set}");

        let (err, sub) = c.call("vdz_subsystems", json!({"path": work, "section": "security"}));
        assert!(!err && sub["security"]["users"].as_array().unwrap().iter().any(|u| u["name"] == "OperSmoke"), "{sub}");

        let (err, sec_rem) = c.call(
            "vdz_security_user_edit",
            json!({"path": work, "operations": [{"op": "remove", "name": "OperSmoke"}]}),
        );
        assert!(!err && sec_rem["written"] == true, "{sec_rem}");
        assert!(!sec_rem["users"].as_array().unwrap().iter().any(|u| u["name"] == "OperSmoke"), "{sec_rem}");
    }

    // 3. vdz_subsystems on cosas.SwxCF (if present in the local corpus).
    let cosas = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/cosas/cosas.SwxCF");
    if cosas.is_file() {
        let (err, all) = c.call("vdz_subsystems", json!({"path": cosas, "section": "all"}));
        assert!(!err, "{all}");
        assert!(!all["security"]["users"].as_array().unwrap().is_empty(), "{all}");
        assert!(!all["recipes"]["groups"].as_array().unwrap().is_empty(), "{all}");
        assert!(!all["data_logging"]["groups"].as_array().unwrap().is_empty(), "{all}");

        let (err, rec) = c.call("vdz_subsystems", json!({"path": cosas, "section": "recipes"}));
        assert!(!err && rec.get("security").is_none() && rec.get("recipes").is_some(), "{rec}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// Packs a standalone `.SwxCF` into an uncompressed `.vdz` (ZIP) to test offline write tools.
fn pack_swx_as_vdz(swx_path: &std::path::Path, vdz_path: &std::path::Path) {
    let data = std::fs::read(swx_path).unwrap();
    let entry_name = swx_path.file_name().unwrap().to_string_lossy();
    let name_bytes = entry_name.as_bytes();
    let crc = crc32_ieee(&data);
    let size = data.len() as u32;
    let name_len = name_bytes.len() as u16;

    let mut out = Vec::with_capacity(data.len() + 256);
    // Local file header
    out.extend_from_slice(&0x04034b50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // method = store
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(name_bytes);
    out.extend_from_slice(&data);

    let cd_offset = out.len() as u32;
    // Central directory header
    out.extend_from_slice(&0x02014b50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(name_bytes);
    let cd_size = (out.len() as u32) - cd_offset;

    // End of central directory
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    std::fs::write(vdz_path, out).unwrap();
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// `--offline-only` mode: hides all tools that require the Vijeo-Frame UI.
#[test]
fn smoke_offline_only_mode() {
    let mut c = Client::start_with_args(&["--offline-only"]);
    let (_, inst) = c.call("vijeo_installations", json!({}));
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("no Vijeo installation: skipping");
        return;
    }
    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 76, "expected 76 tools with --offline-only, got {}: {names:?}", names.len());
    for hidden in [
        "project_new",
        "project_open",
        "project_info",
        "project_save",
        "project_close",
        "project_rename",
        "project_show_in_vijeo",
        "project_build",
        "target_build",
        "project_messages",
        "project_export_xml",
        "project_goto",
        "target_list",
        "target_add",
        "target_rename",
        "target_delete",
        "equipment_add",
    ] {
        assert!(!names.contains(&hidden), "--offline-only must not expose {hidden}");
    }
    for kept in [
        "vdz_project_new",
        "vdz_batch",
        "vdz_validate",
        "project_validate_offline",
        "project_validate_diff",
        "project_diagnose",
        "project_unused_audit",
        "target_migrate_check",
        "variable_type_impact",
        "variable_rename_preview",
        "vdz_recipes_edit",
        "vdz_datalogging_edit",
        "vdz_alarm_group_edit",
        "vdz_driver_edit",
        "vdz_plc_dialog_table",
        "vdz_variable_export_csv",
        "vdz_target_lifecycle",
        "panel_create",
        "panel_edit",
        "panel_insert",
        "variables_import",
    ] {
        assert!(names.contains(&kept), "--offline-only must keep {kept}");
    }
}

/// Offline validation/diagnostics tools in `--offline-only`, `target_config_set` with `validate: true`,
/// and headless CI subcommand `vijeo-mcp check <path.vdz> [--format vijeo|json|sarif] [--fail-on-warnings]`.
#[test]
fn smoke_validator_agent_tools_and_check_cli() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
    if !corpus.is_file() {
        eprintln!("missing corpus McpCarpetas.vdz: skipping");
        return;
    }

    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-validator-tools");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let work = dir.join("McpCarpetas_val.vdz");
    std::fs::copy(&corpus, &work).unwrap();

    // 1. All 6 new tools work in --offline-only.
    let mut c = Client::start_with_args(&["--offline-only"]);
    let (err, diff_same) = c.call("project_validate_diff", json!({"before_path": corpus, "after_path": work}));
    assert!(!err && diff_same["regression"] == false && diff_same["added"].as_array().unwrap().is_empty(), "{diff_same}");

    let (err, diag) = c.call("project_diagnose", json!({"path": work}));
    assert!(!err && diag["errors"].is_u64() && diag["warnings"].is_u64() && diag["suggestions"].is_array(), "{diag}");

    let (err, audit) = c.call("project_unused_audit", json!({"path": work}));
    assert!(!err && audit["total_variables"].is_u64() && audit["unused_variables"].is_array() && audit["cross_references"].is_object(), "{audit}");

    let (err, cfg0) = c.call("target_config", json!({"path": work}));
    assert!(!err, "{cfg0}");
    let target_name = cfg0["targets"][0]["name"].as_str().unwrap().to_owned();

    let (err, mig) = c.call("target_migrate_check", json!({"path": work, "target": target_name, "new_model": "Model_HMIGTO6310"}));
    assert!(!err && mig["new_model"] == "Model_HMIGTO6310" && mig["capability_changes"].is_array(), "{mig}");

    let (err, vars) = c.call("vdz_variable_list", json!({"path": work, "limit": 1}));
    assert!(!err, "{vars}");
    if let Some(first_var) = vars["variables"].as_array().and_then(|a| a.first()).and_then(|v| v["name"].as_str()) {
        let (err, impact) = c.call("variable_type_impact", json!({"path": work, "variable": first_var, "new_type": "STRING"}));
        assert!(!err && impact["variable"] == first_var && impact["new_type"] == "STRING", "{impact}");

        let (err, ren) = c.call("variable_rename_preview", json!({"path": work, "old_name": first_var, "new_name": "SmokeRenamedVar"}));
        assert!(!err && ren["valid_new_name"] == true && ren["collision"] == false, "{ren}");
    }

    // 2. target_config_set, vdz_variable_edit, and panel_insert with validate: true return validation_diff.
    let (err, cfg_set) = c.call(
        "target_config_set",
        json!({
            "path": work,
            "validate": true,
            "download": { "ip_address": "192.168.55.10" }
        }),
    );
    assert!(!err && cfg_set["written"] == true && cfg_set["validation_diff"].is_object(), "{cfg_set}");
    assert!(cfg_set["validation_diff"]["before_errors"].is_u64() && cfg_set["validation_diff"]["after_errors"].is_u64(), "{cfg_set}");

    let (err, v_ed) = c.call(
        "vdz_variable_edit",
        json!({
            "path": work,
            "validate": true,
            "edits": [{"op": "add", "name": "SmokeValDiffVar", "data_type": "INT", "initial_value": "42"}]
        }),
    );
    assert!(!err && v_ed["written"] == true && v_ed["validation_diff"].is_object(), "{v_ed}");
    assert_eq!(v_ed["validation_diff"]["regression"], false, "{v_ed}");

    let (err, p_ins) = c.call(
        "panel_insert",
        json!({
            "path": work,
            "panel": "Energy",
            "validate": true,
            "return_objects": false,
            "items": [{"create": {"type": "text", "text": "ValDiff"}, "x": 5, "y": 5}]
        }),
    );
    assert!(!err && p_ins["written"] == true && p_ins["validation_diff"].is_object(), "{p_ins}");
    assert_eq!(p_ins["validation_diff"]["regression"], false, "{p_ins}");
    drop(c);

    // 2b. project_build with preflight: true on McpCarpetas.vdz fails fast offline without launching Vijeo-Frame.
    let mut c_full = Client::start();
    let (_, inst) = c_full.call("vijeo_installations", json!({}));
    if !inst["installations"].as_array().unwrap().is_empty() {
        let t0 = std::time::Instant::now();
        let (err, pre_build) = c_full.call("project_build", json!({"path": corpus, "preflight": true}));
        assert!(!err && pre_build["errors"] == 2, "{pre_build}");
        assert!(t0.elapsed().as_secs() < 5, "preflight took too long: {:?}", t0.elapsed());
        assert!(
            pre_build["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap_or("").contains("preflight")),
            "{pre_build}"
        );
    }
    drop(c_full);

    // 3. Headless CLI: `vijeo-mcp check` (vijeo, json, sarif, and exit code 2 on CLI/IO error).
    let bin = env!("CARGO_BIN_EXE_vijeo-mcp");

    let out_vijeo = Command::new(bin).args(["check"]).arg(&corpus).output().unwrap();
    let stdout_vijeo = String::from_utf8_lossy(&out_vijeo.stdout);
    assert!(
        out_vijeo.status.code() == Some(0) || out_vijeo.status.code() == Some(1),
        "unexpected exit code: {:?}\nstderr: {}",
        out_vijeo.status.code(),
        String::from_utf8_lossy(&out_vijeo.stderr)
    );
    assert!(stdout_vijeo.contains("Validating Services"), "{stdout_vijeo}");

    let out_json = Command::new(bin).args(["check"]).arg(&corpus).args(["--format", "json"]).output().unwrap();
    let parsed_json: Value = serde_json::from_slice(&out_json.stdout).expect("valid JSON from check --format json");
    assert!(parsed_json["errors"].is_i64() && parsed_json["warnings"].is_i64(), "{parsed_json}");

    let out_sarif = Command::new(bin).args(["check"]).arg(&corpus).args(["--format", "sarif"]).output().unwrap();
    let sarif: Value = serde_json::from_slice(&out_sarif.stdout).expect("valid SARIF from check --format sarif");
    assert_eq!(sarif["version"], "2.1.0", "{sarif}");
    assert_eq!(sarif["runs"][0]["tool"]["driver"]["name"], "vijeo-mcp", "{sarif}");
    assert!(sarif["runs"][0]["results"].is_array(), "{sarif}");

    let out_bad_arg = Command::new(bin).args(["check", "--format", "bogus"]).arg(&corpus).output().unwrap();
    assert_eq!(out_bad_arg.status.code(), Some(2));

    let out_missing = Command::new(bin).args(["check", r"C:\no-existe-mcp\inexistente.vdz"]).output().unwrap();
    assert_eq!(out_missing.status.code(), Some(2));

    let _ = std::fs::remove_dir_all(&dir);
}

/// Multi-step transactional batch `vdz_batch` (variables + panel_create + panel_insert + actions + validate_after)
/// plus `vdz_recipes_edit` and `vdz_datalogging_edit` on `cosas.SwxCF` packed as `.vdz`.
#[test]
fn smoke_vdz_batch_and_subsystems_crud() {
    let mut c = Client::start();
    let (_, inst) = c.call("vijeo_installations", json!({}));
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("no Vijeo installation: skipping");
        return;
    }

    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-wave7a");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 1. Multi-step atomic vdz_batch on McpCarpetas.vdz
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
    if corpus.is_file() {
        let work = dir.join("McpCarpetas_batch.vdz");
        std::fs::copy(&corpus, &work).unwrap();

        let (err, res) = c.call(
            "vdz_batch",
            json!({
                "path": work,
                "validate_after": true,
                "fail_on_validation_errors": true,
                "steps": [
                    {
                        "step": "variables",
                        "operations": [
                            {"op": "add", "name": "BatchTest.MotorRun", "data_type": "BOOL"},
                            {"op": "add", "name": "BatchTest.Speed", "data_type": "INT", "initial_value": "50"}
                        ]
                    },
                    {
                        "step": "panel_create",
                        "name": "BatchPanel"
                    },
                    {
                        "step": "panel_insert",
                        "panel": "BatchPanel",
                        "items": [
                            {"create": {"type": "text", "text": "Batch OK"}, "x": 10, "y": 10},
                            {"create": {"type": "lamp", "variable": "BatchTest.MotorRun", "label": "RUN"}, "x": 20, "y": 50}
                        ]
                    },
                    {
                        "step": "actions",
                        "operations": [{
                            "op": "add_global",
                            "trigger": {"kind": "periodic", "frequency": 1.0},
                            "description": "BatchGlobalAct",
                            "operations": [{"op": "script", "script": "int v = BatchTest.Speed.getIntValue();"}]
                        }]
                    }
                ]
            }),
        );
        assert!(!err, "vdz_batch failed: {res}");
        assert_eq!(res["written"], true, "{res}");
        assert_eq!(res["steps_executed"], 4, "{res}");
        assert_eq!(res["step_summaries"].as_array().unwrap().len(), 4, "{res}");
        assert!(res["validation"].is_object(), "{res}");

        // Verify all changes persisted in the single write.
        let (err, vars) = c.call("vdz_variable_list", json!({"path": work, "folder": "BatchTest"}));
        assert!(!err && vars["count"] == 2, "{vars}");
        let (err, objs) = c.call("vdz_panel_objects", json!({"path": work, "panel": "BatchPanel"}));
        assert!(!err && objs["count"].as_u64().unwrap() >= 2, "{objs}");
        let (err, acts) = c.call("vdz_action_list", json!({"path": work}));
        assert!(!err && acts["actions"].as_array().unwrap().iter().any(|a| a["description"] == "BatchGlobalAct"), "{acts}");

        // Atomic rollback: if step 2 fails, step 1 is not written to disk.
        let (err, fail_res) = c.call(
            "vdz_batch",
            json!({
                "path": work,
                "steps": [
                    {"step": "variables", "operations": [{"op": "add", "name": "BatchTest.ShouldNotExist", "data_type": "BOOL"}]},
                    {"step": "panel_delete", "panel": "NoExisteEstePanel"}
                ]
            }),
        );
        assert!(err, "step 2 should have failed: {fail_res}");
        let (err, lk) = c.call("variable_lookup", json!({"path": work, "name": "BatchTest.ShouldNotExist"}));
        assert!(!err && lk["exists"] == false, "rollback must not write BatchTest.ShouldNotExist: {lk}");
    }

    // 2. vdz_recipes_edit and vdz_datalogging_edit (and batch steps) on cosas.SwxCF packed as .vdz
    let cosas = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/cosas/cosas.SwxCF");
    if cosas.is_file() {
        let cosas_vdz = dir.join("cosas.vdz");
        pack_swx_as_vdz(&cosas, &cosas_vdz);

        let (err, sub0) = c.call("vdz_subsystems", json!({"path": cosas_vdz, "section": "all"}));
        assert!(!err, "{sub0}");
        let group_name = sub0["recipes"]["groups"][0]["name"].as_str().unwrap().to_owned();
        let ing_count = sub0["recipes"]["groups"][0]["ingredients"].as_array().unwrap().len();
        let vals: Vec<String> = (0..ing_count).map(|i| (i + 1).to_string()).collect();

        // vdz_recipes_edit: add_recipe + set_recipe + delete_recipe
        let (err, r_add) = c.call(
            "vdz_recipes_edit",
            json!({
                "path": cosas_vdz,
                "operations": [
                    {"op": "add_recipe", "group": group_name, "name": "RecetaSmoke", "label": "Smoke", "values": vals}
                ]
            }),
        );
        assert!(!err && r_add["written"] == true, "{r_add}");
        let (err, r_del) = c.call(
            "vdz_recipes_edit",
            json!({
                "path": cosas_vdz,
                "operations": [
                    {"op": "delete_recipe", "group": group_name, "name": "RecetaSmoke"}
                ]
            }),
        );
        assert!(!err && r_del["written"] == true, "{r_del}");

        // vdz_datalogging_edit: add_group + set_schedule + delete_group
        let (err, dl_add) = c.call(
            "vdz_datalogging_edit",
            json!({
                "path": cosas_vdz,
                "operations": [
                    {"op": "add_group", "name": "LogSmoke", "interval_sec": 5},
                    {"op": "set_schedule", "flush_time": "02:30"}
                ]
            }),
        );
        assert!(!err && dl_add["written"] == true, "{dl_add}");
        assert!(dl_add["data_logging"]["groups"].as_array().unwrap().iter().any(|g| g["name"] == "LogSmoke"), "{dl_add}");

        // Also via vdz_batch (recipes + data_logging in a single atomic step).
        let (err, b_sub) = c.call(
            "vdz_batch",
            json!({
                "path": cosas_vdz,
                "validate_after": false,
                "steps": [
                    {"step": "data_logging", "operations": [{"op": "delete_group", "name": "LogSmoke"}]}
                ]
            }),
        );
        assert!(!err && b_sub["written"] == true && b_sub["steps_executed"] == 1, "{b_sub}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// v1.1.0 tests: `vdz_equipment_add` + external variable in the new scan group, `VariableEdit::Clone`,
/// `vdz_panel_clone` (base with `panel_id`/`master_panel_id`, popup, and master), `target_config_set` `initial_panel_id`,
/// and `PanelEditOp::RemapPanelIds`.
#[test]
fn smoke_v110_features() {
    let mut c = Client::start();
    let (_, inst) = c.call("vijeo_installations", json!({}));
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("no Vijeo installation: skipping");
        return;
    }

    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
    if !corpus.is_file() {
        eprintln!("missing corpus McpCarpetas.vdz: skipping");
        return;
    }

    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-v110");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let work = dir.join("McpCarpetas_v110.vdz");
    std::fs::copy(&corpus, &work).unwrap();

    let (err, base_val) = c.call("vdz_validate", json!({"path": work, "include_scripts": false}));
    assert!(!err, "{base_val}");
    let baseline_errors = base_val["errors"].as_u64().unwrap();

    // 1. vdz_equipment_add registers the scan group in TagDatabase and allows creating External variables immediately.
    let (err, eq) = c.call(
        "vdz_equipment_add",
        json!({
            "path": work,
            "driver": "ModbusTCP",
            "name": "PLC_V110",
            "ip_address": "10.0.1.50",
            "scan_group_name": "PLC_V110_SG"
        }),
    );
    assert!(!err && eq["written"] == true, "{eq}");

    let (err, v_add) = c.call(
        "vdz_variable_edit",
        json!({
            "path": work,
            "edits": [{
                "op": "add",
                "name": "V110.Speed",
                "data_type": "INT",
                "source": "External",
                "scan_group": "PLC_V110_SG",
                "address": "%MW100"
            }]
        }),
    );
    assert!(!err && v_add["written"] == true, "{v_add}");
    assert_eq!(v_add["variables"][0]["name"], "V110.Speed", "{v_add}");
    assert_eq!(v_add["variables"][0]["source"], "External", "{v_add}");
    assert_eq!(v_add["variables"][0]["address"], "%MW100", "{v_add}");

    // 2. VariableEdit::Clone + VariableEdit::AddAlarmGroup (create group and assign alarm variable in the same batch).
    let (err, v_clone) = c.call(
        "vdz_variable_edit",
        json!({
            "path": work,
            "edits": [
                {
                    "op": "clone",
                    "source": "V110.Speed",
                    "name": "V110.SpeedCopy",
                    "scan_group": "PLC_V110_SG",
                    "description": "Cloned v1.1.0"
                },
                {
                    "op": "add_alarm_group",
                    "name": "V110Alarms"
                },
                {
                    "op": "add",
                    "name": "V110.Fault",
                    "data_type": "BOOL",
                    "alarm": {
                        "enabled": true,
                        "message": "Fault v1.1.0",
                        "group": "V110Alarms"
                    }
                }
            ]
        }),
    );
    assert!(!err && v_clone["written"] == true, "{v_clone}");
    let v_copy = v_clone["variables"].as_array().unwrap().iter().find(|v| v["name"] == "V110.SpeedCopy").expect("V110.SpeedCopy");
    assert_eq!(v_copy["address"], "%MW100", "{v_copy}");
    assert_eq!(v_copy["description"], "Cloned v1.1.0", "{v_copy}");
    let v_fault = v_clone["variables"].as_array().unwrap().iter().find(|v| v["name"] == "V110.Fault").expect("V110.Fault");
    assert_eq!(v_fault["extra"]["AlarmGroup"], "V110Alarms", "{v_fault}");
    assert_eq!(v_fault["extra"]["AlarmMessage"], "Fault v1.1.0", "{v_fault}");

    // 3. vdz_panel_clone: master, base with panel_id + master_panel_id, and popup.
    let (err, cl_master) = c.call(
        "vdz_panel_clone",
        json!({
            "path": work,
            "group": "Master Panels",
            "source_panel": "Standard",
            "new_name": "MasterV110",
            "panel_id": 1000099
        }),
    );
    assert!(!err && cl_master["written"] == true && cl_master["id"] == 1000099 && cl_master["group"] == "Master Panels", "{cl_master}");

    let (err, cl_base) = c.call(
        "vdz_panel_clone",
        json!({
            "path": work,
            "group": "Base Panels",
            "source_panel": "Energy",
            "new_name": "EnergyV110",
            "panel_id": 500,
            "master_panel_id": 1000099
        }),
    );
    assert!(!err && cl_base["written"] == true && cl_base["id"] == 500 && cl_base["group"] == "Base Panels", "{cl_base}");

    let (err, cl_popup) = c.call(
        "vdz_panel_clone",
        json!({
            "path": work,
            "group": "Popup Windows",
            "source_panel": "ComErrorCodes",
            "new_name": "PopupV110",
            "panel_id": 10099
        }),
    );
    assert!(!err && cl_popup["written"] == true && cl_popup["id"] == 10099 && cl_popup["group"] == "Popup Windows", "{cl_popup}");

    let (err, plist) = c.call("vdz_panel_list", json!({"path": work}));
    assert!(!err, "{plist}");
    let panels = plist["panels"].as_array().unwrap();
    assert!(panels.iter().any(|p| p["name"] == "MasterV110" && p["number"] == 1000099), "{plist}");
    assert!(panels.iter().any(|p| p["name"] == "EnergyV110" && p["number"] == 500), "{plist}");
    assert!(panels.iter().any(|p| p["name"] == "PopupV110" && p["number"] == 10099), "{plist}");

    // 4. target_config_set with props.initial_panel_id.
    let (err, cfg) = c.call(
        "target_config_set",
        json!({
            "path": work,
            "props": { "initial_panel_id": 500 }
        }),
    );
    assert!(!err && cfg["written"] == true, "{cfg}");
    assert!(
        cfg["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|ch| ch["field"] == "initial_panel_id" && ch["after"] == "500"),
        "{cfg}"
    );

    // 5. Remap both IDs. Designer requires ChangePanel to end the touch event.
    let (err, ins) = c.call(
        "panel_insert",
        json!({
            "path": work,
            "panel": "EnergyV110",
            "return_objects": false,
            "items": [{
                "create": {
                    "type": "switch",
                    "label": "NavTest",
                    "on_touch": [
                        {"op": "open_popup", "popup": "ComErrorCodes\\Panel1"},
                        {"op": "change_panel", "panel": "Start"}
                    ]
                },
                "x": 10,
                "y": 10,
                "name": "SwNavV110"
            }]
        }),
    );
    assert!(!err && ins["written"] == true, "{ins}");

    let (err, remap) = c.call(
        "panel_edit",
        json!({
            "path": work,
            "panel": "EnergyV110",
            "return_objects": false,
            "operations": [{
                "op": "remap_panel_ids",
                "mapping": { "1": 500, "10001": 10099 }
            }]
        }),
    );
    assert!(!err && remap["written"] == true, "{remap}");
    let ch0 = remap["changes"][0].as_str().unwrap();
    assert!(ch0.contains("remap_panel_ids: 2 action(s) in 1 switch(es)"), "{remap}");

    // Offline validation after all mutations: zero new errors compared to baseline.
    let (err, val) = c.call("vdz_validate", json!({"path": work, "include_scripts": false}));
    assert!(!err && val["errors"].as_u64() == Some(baseline_errors), "{val}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// MCP prompts: `prompts/list` returns all 5 prompts and `prompts/get` works and rejects unknown names.
#[test]
fn smoke_prompts() {
    let mut c = Client::start();

    let list = c.request("prompts/list", json!({}));
    let prompts = list["result"]["prompts"].as_array().unwrap_or_else(|| panic!("no prompts: {list}"));
    let names: Vec<&str> = prompts.iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec![
            "audit_project",
            "clone_equipment_and_variables",
            "create_hmi_screen",
            "document_project",
            "review_alarms",
        ],
        "{list}"
    );

    let audit = c.request(
        "prompts/get",
        json!({"name": "audit_project", "arguments": {"path": "C:\\tmp\\demo.vdz", "target": "HMI1"}}),
    );
    let audit_text = audit["result"]["messages"][0]["content"]["text"].as_str().unwrap_or_else(|| panic!("{audit}"));
    assert!(audit_text.contains("vdz_validate") && audit_text.contains("vdz_cross_references") && audit_text.contains("script_lint") && audit_text.contains("vdz_subsystems") && audit_text.contains("HMI1"), "{audit}");

    let screen = c.request(
        "prompts/get",
        json!({"name": "create_hmi_screen", "arguments": {"path": "C:\\tmp\\demo.vdz", "panel_name": "Pumps"}}),
    );
    let screen_text = screen["result"]["messages"][0]["content"]["text"].as_str().unwrap_or_else(|| panic!("{screen}"));
    assert!(screen_text.contains("vdz_batch") && screen_text.contains("vdz_panel_render") && screen_text.contains("Pumps"), "{screen}");

    let clone = c.request(
        "prompts/get",
        json!({
            "name": "clone_equipment_and_variables",
            "arguments": {"path": "C:\\tmp\\demo.vdz", "source_equipment": "PLC1", "new_equipment": "PLC2", "new_ip": "10.0.0.2"}
        }),
    );
    let clone_text = clone["result"]["messages"][0]["content"]["text"].as_str().unwrap_or_else(|| panic!("{clone}"));
    assert!(clone_text.contains("target_config") && clone_text.contains("remap_panel_ids") && clone_text.contains("10.0.0.2"), "{clone}");

    let doc = c.request(
        "prompts/get",
        json!({"name": "document_project", "arguments": {"path": "C:\\tmp\\demo.vdz"}}),
    );
    let doc_text = doc["result"]["messages"][0]["content"]["text"].as_str().unwrap_or_else(|| panic!("{doc}"));
    assert!(doc_text.contains("vdz_doc_export") && doc_text.contains("vdz_subsystems"), "{doc}");

    let alarms = c.request(
        "prompts/get",
        json!({"name": "review_alarms", "arguments": {"path": "C:\\tmp\\demo.vdz"}}),
    );
    let alarms_text = alarms["result"]["messages"][0]["content"]["text"].as_str().unwrap_or_else(|| panic!("{alarms}"));
    assert!(alarms_text.contains("vdz_variable_list") && alarms_text.contains("has_alarm: true") && alarms_text.contains("vdz_cross_references"), "{alarms}");

    // Unknown prompt -> JSON-RPC error.
    let unknown = c.request("prompts/get", json!({"name": "nonexistent_prompt"}));
    assert!(!unknown["error"].is_null(), "should reject unknown prompt: {unknown}");

    // Missing required argument -> JSON-RPC error.
    let missing = c.request("prompts/get", json!({"name": "audit_project", "arguments": {}}));
    assert!(!missing["error"].is_null(), "should reject missing required argument: {missing}");
}

/// Live MCP resources, URI templates, subscriptions, completions, tool titles, and outputSchema toggle over stdio.
#[test]
fn smoke_rmcp_resources_templates_and_completions() {
    let mut c = Client::start_with_args(&["--profile", "compact"]);

    // tools/list: titles + outputSchema present by default.
    let tools_resp = c.request("tools/list", json!({}));
    let tools = tools_resp["result"]["tools"].as_array().unwrap_or_else(|| panic!("{tools_resp}"));
    assert_eq!(tools.len(), 21);
    assert!(tools.iter().all(|t| t["title"].as_str().is_some_and(|s| !s.is_empty())), "all tools must have title");
    let schemas_present = tools.iter().filter(|t| t.get("outputSchema").is_some_and(|v| !v.is_null())).count();
    assert_eq!(schemas_present, 20, "expected 20 typed tools with outputSchema in compact profile");

    // resources/list: guides + live resources with annotations.
    let res_list = c.request("resources/list", json!({}));
    let resources = res_list["result"]["resources"].as_array().unwrap_or_else(|| panic!("{res_list}"));
    let uris: Vec<&str> = resources.iter().map(|r| r["uri"].as_str().unwrap()).collect();
    assert!(uris.contains(&"vijeo://status") && uris.contains(&"vijeo://installations") && uris.contains(&"vijeo://catalog/families"), "{res_list}");
    assert!(resources.iter().all(|r| r.get("annotations").is_some_and(|a| !a.is_null())), "resources must carry annotations");

    // resources/templates/list: catalog URI templates.
    let tmpl_list = c.request("resources/templates/list", json!({}));
    let templates = tmpl_list["result"]["resourceTemplates"].as_array().unwrap_or_else(|| panic!("{tmpl_list}"));
    let tmpl_uris: Vec<&str> = templates.iter().map(|t| t["uriTemplate"].as_str().unwrap()).collect();
    assert_eq!(tmpl_uris, vec!["vijeo://catalog/models/{family}", "vijeo://catalog/drivers/{query}"], "{tmpl_list}");

    // resources/read on live JSON resources.
    let status_res = c.request("resources/read", json!({"uri": "vijeo://status"}));
    let status_text = status_res["result"]["contents"][0]["text"].as_str().unwrap_or_else(|| panic!("{status_res}"));
    let status_json: Value = serde_json::from_str(status_text).expect("valid status json");
    assert!(status_json.get("backend").is_some() || status_json.get("error").is_some(), "{status_json}");

    // resources/subscribe & unsubscribe.
    let sub = c.request("resources/subscribe", json!({"uri": "vijeo://status"}));
    assert!(sub["error"].is_null(), "subscribe should succeed: {sub}");
    let unsub = c.request("resources/unsubscribe", json!({"uri": "vijeo://status"}));
    assert!(unsub["error"].is_null(), "unsubscribe should succeed: {unsub}");
    let bad_sub = c.request("resources/subscribe", json!({"uri": "vijeo://does-not-exist"}));
    assert!(!bad_sub["error"].is_null(), "unknown URI subscribe should fail: {bad_sub}");

    // completion/complete on resource template.
    let comp = c.request(
        "completion/complete",
        json!({
            "ref": {"type": "ref/resource", "uri": "vijeo://catalog/models/{family}"},
            "argument": {"name": "family", "value": ""}
        }),
    );
    assert!(comp["error"].is_null(), "completion/complete failed: {comp}");
    assert!(comp["result"]["completion"]["values"].is_array(), "{comp}");

    // `--no-output-schemas` strips outputSchema from tools/list.
    drop(c);
    let mut c2 = Client::start_with_args(&["--profile", "compact", "--no-output-schemas"]);
    let tools_resp2 = c2.request("tools/list", json!({}));
    let tools2 = tools_resp2["result"]["tools"].as_array().unwrap_or_else(|| panic!("{tools_resp2}"));
    assert!(tools2.iter().all(|t| t.get("outputSchema").is_none() || t["outputSchema"].is_null()), "--no-output-schemas must omit outputSchema");
}

/// `--profile compact`, parameter aliases, filtering/pagination on large reads, and `recovery_hint` on `invalid_argument`.
#[test]
fn smoke_compact_profile_and_ux() {
    let mut c = Client::start_with_args(&["--profile", "compact"]);
    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 21, "expected 21 tools in --profile compact: {names:?}");
    for expected in [
        "vdz_project_new",
        "vdz_overview",
        "vdz_batch",
        "project_validate_offline",
        "project_diagnose",
        "vdz_validate",
        "vdz_panel_render",
        "vdz_panel_objects",
        "vdz_action_list",
        "vdz_diff",
    ] {
        assert!(names.contains(&expected), "missing {expected} in --profile compact");
    }
    for hidden in ["project_open", "project_build", "panel_create", "vdz_delete"] {
        assert!(!names.contains(&hidden), "{hidden} must not appear in --profile compact");
    }

    // recovery_hint on invalid_argument.
    let (err, msg) = c.call("vdz_panel_list", json!({}));
    assert!(err, "{msg}");
    let parsed: Value = serde_json::from_str(msg.as_str().unwrap()).expect("error JSON");
    assert_eq!(parsed["code"], "invalid_argument");
    assert!(parsed["hint"].as_str().is_some(), "should include hint: {parsed}");

    let modbus = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz";
    if std::path::Path::new(modbus).is_file() {
        // vdz_overview in a single call using alias `vdz_path`.
        let (err, ov) = c.call("vdz_overview", json!({"vdz_path": modbus}));
        assert!(
            !err
                && !ov["targets"].as_array().unwrap().is_empty()
                && ov["targets"][0]["variables"]["total"].as_u64().unwrap() > 100
                && ov["targets"][0]["panels"]["base"].as_u64().unwrap() > 0,
            "{ov}"
        );

        // Alias `vdz_path` + `panel_name` + `kind`/`text` filters and `limit`/`offset` pagination in vdz_panel_objects.
        let (err, paged) = c.call(
            "vdz_panel_objects",
            json!({"vdz_path": modbus, "panel_name": "Energy", "limit": 2, "offset": 0}),
        );
        assert!(!err && paged["count"] == 2 && paged["truncated"] == true && paged["total"].as_u64().unwrap() > 2, "{paged}");

        let (err, filtered) = c.call(
            "vdz_panel_objects",
            json!({"file": modbus, "panel_name": "Energy", "text": "TotalEnergy"}),
        );
        assert!(!err && filtered["count"].as_u64().unwrap() >= 1, "{filtered}");

        // Pagination in vdz_action_list with alias `file`.
        let (err, acts) = c.call("vdz_action_list", json!({"file": modbus, "limit": 1, "offset": 0}));
        assert!(!err && acts["total"].is_u64() && acts["actions"].as_array().unwrap().len() <= 1, "{acts}");

        // summary_only in vdz_diff.
        let (err, diff) = c.call("vdz_diff", json!({"path_a": modbus, "path_b": modbus, "summary_only": true}));
        assert!(!err && diff["identical"] == true, "{diff}");
    }
}

#[test]
fn smoke_panel_rename_popup_window_dry_run() {
    let corpus = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(r"..\..\docs\reference\vd-6.3\corpus\McpCarpetas.vdz");
    if !corpus.is_file() {
        eprintln!("McpCarpetas.vdz missing: skipping");
        return;
    }
    let mut c = Client::start();
    for query in ["ComErrorCodes", "W1", "UniqueName0"] {
        let (err, r) = c.call(
            "panel_rename",
            json!({
                "path": corpus,
                "kind": "popup",
                "panel": query,
                "new_name": "ErroresCom",
                "dry_run": true
            }),
        );
        assert!(!err, "query={query}: {r}");
        assert_eq!(r["written"], false, "{r}");
        assert_eq!(r["group"], "Popup Windows", "{r}");
        assert_eq!(r["old_path"], "ComErrorCodes", "{r}");
        assert_eq!(r["path"], "ErroresCom", "{r}");
        assert_eq!(r["name"], "ErroresCom", "{r}");
        assert_eq!(r["id"], 1, "{r}");
    }
}

#[test]
fn smoke_equipment_rename_and_numeric_display_format() {
    let corpus = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(r"..\..\docs\reference\vd-6.3\corpus\McpCarpetas.vdz");
    if !corpus.is_file() {
        eprintln!("McpCarpetas.vdz missing: skipping");
        return;
    }
    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-eq-numfmt");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let work = dir.join("work.vdz");
    std::fs::copy(&corpus, &work).unwrap();

    let mut c = Client::start();

    // 1. Rename equipment via target_config_set (dry_run + real write)
    let (err, cfg0) = c.call("target_config", json!({"path": work}));
    assert!(!err, "{cfg0}");
    let orig_eq = cfg0["targets"][0]["drivers"][0]["equipment"][0]["name"].as_str().unwrap().to_owned();

    let (err, dry) = c.call(
        "target_config_set",
        json!({
            "path": work,
            "dry_run": true,
            "equipment": [{"name": orig_eq, "new_name": "LAB1_PM1"}]
        }),
    );
    assert!(!err && dry["written"] == false, "{dry}");

    let (err, ren) = c.call(
        "target_config_set",
        json!({
            "path": work,
            "equipment": [{"name": orig_eq, "new_name": "LAB1_PM1"}]
        }),
    );
    assert!(!err && ren["written"] == true, "{ren}");
    assert_eq!(ren["target"]["drivers"][0]["equipment"][0]["name"], "LAB1_PM1", "{ren}");

    // 2. Rename equipment via vdz_batch `equipment_rename` + insert & format NumericDisplays in one flow
    let (err, vadd) = c.call(
        "vdz_variable_edit",
        json!({
            "path": work,
            "edits": [
                {"op": "add", "name": "Smoke_FP", "data_type": "REAL", "initial_value": 0.98},
                {"op": "add", "name": "Smoke_Int", "data_type": "INT", "initial_value": 42}
            ]
        }),
    );
    assert!(!err && vadd["written"] == true, "{vadd}");

    let (err, batch) = c.call(
        "vdz_batch",
        json!({
            "path": work,
            "validate_after": true,
            "steps": [
                {"step": "equipment_rename", "name": "LAB1_PM1", "new_name": "LAB1_PM2"},
                {
                    "step": "panel_insert",
                    "panel": "Panel1",
                    "items": [
                        {
                            "name": "FP_Disp",
                            "create": {"type": "numeric_display", "variable": "Smoke_FP", "digits": 4, "decimals": 0, "float": true},
                            "x": 20, "y": 20, "w": 80, "h": 24
                        },
                        {
                            "name": "Int_Disp",
                            "create": {"type": "numeric_display", "variable": "Smoke_Int", "digits": 5, "decimals": 0, "float": false},
                            "x": 20, "y": 50, "w": 80, "h": 24
                        }
                    ]
                }
            ]
        }),
    );
    assert!(!err && batch["written"] == true, "{batch}");

    // Verify equipment name updated
    let (err, cfg1) = c.call("target_config", json!({"path": work}));
    assert!(!err, "{cfg1}");
    assert_eq!(cfg1["targets"][0]["drivers"][0]["equipment"][0]["name"], "LAB1_PM2", "{cfg1}");

    // Verify vdz_panel_objects surfaces numeric=Float/Fixed whole=4 decimals=0 on FP_Disp
    let (err, objs0) = c.call("vdz_panel_objects", json!({"path": work, "panel": "Panel1", "text": "FP_Disp"}));
    assert!(!err, "{objs0}");
    let strs0 = objs0["objects"][0]["strings"].as_array().unwrap();
    assert!(
        strs0.iter().any(|s| s.as_str() == Some("numeric=Float/Fixed whole=4 decimals=0")),
        "expected numeric format in strings: {strs0:?}"
    );

    // Edit numeric format on FP_Disp AND switch data_type + rebind variable on Int_Disp in one panel_edit call
    let (err, pedit) = c.call(
        "panel_edit",
        json!({
            "path": work,
            "panel": "Panel1",
            "operations": [
                {
                    "op": "set_properties",
                    "object": "FP_Disp",
                    "properties": {
                        "format": "fixed",
                        "whole_digits": "1",
                        "decimal_digits": "2",
                        "digit_grouping": "true"
                    }
                },
                {
                    "op": "set_properties",
                    "object": "Int_Disp",
                    "properties": {
                        "data_type": "float",
                        "variable": "Smoke_FP",
                        "format": "auto",
                        "decimal_digits": "2"
                    }
                }
            ]
        }),
    );
    assert!(!err && pedit["written"] == true, "{pedit}");

    // Re-read vdz_panel_objects and verify updated formats on both displays
    let (err, objs1) = c.call("vdz_panel_objects", json!({"path": work, "panel": "Panel1", "text": "FP_Disp"}));
    assert!(!err, "{objs1}");
    let strs1 = objs1["objects"][0]["strings"].as_array().unwrap();
    assert!(
        strs1.iter().any(|s| s.as_str() == Some("numeric=Float/Fixed whole=1 decimals=2 digit_grouping=true")),
        "expected updated numeric format in strings: {strs1:?}"
    );
    let (err, objs2) = c.call("vdz_panel_objects", json!({"path": work, "panel": "Panel1", "text": "Int_Disp"}));
    assert!(!err, "{objs2}");
    let strs2 = objs2["objects"][0]["strings"].as_array().unwrap();
    assert!(
        strs2.iter().any(|s| s.as_str() == Some("numeric=Float/Auto whole=5 decimals=2")),
        "expected updated Int_Disp numeric format in strings: {strs2:?}"
    );

    // Two existing diagnostics name the equipment. Only that name should change.
    let (err, diff) = c.call("project_validate_diff", json!({"before_path": corpus, "after_path": work}));
    assert!(!err && diff["regression"] == false, "{diff}");
    let added = diff["added"].as_array().unwrap();
    let resolved = diff["resolved"].as_array().unwrap();
    assert_eq!((added.len(), resolved.len()), (2, 2), "{diff}");
    for code in [99070, 99080] {
        let mut expected = resolved.iter().find(|item| item["code"] == code).unwrap().clone();
        assert_eq!(expected["severity"], "warning");
        let text = expected["text"].as_str().unwrap();
        assert!(text.contains(&orig_eq));
        expected["text"] = json!(text.replace(&orig_eq, "LAB1_PM2"));
        assert!(added.contains(&expected), "{diff}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn smoke_p1_offline_tools() {
    let corpus = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(r"..\..\docs\reference\vd-6.3\corpus\McpCarpetas.vdz");
    if !corpus.is_file() {
        eprintln!("McpCarpetas.vdz missing: skipping");
        return;
    }
    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-p1");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let work = dir.join("work.vdz");
    std::fs::copy(&corpus, &work).unwrap();

    let mut c = Client::start_with_args(&["--offline-only"]);

    // 1. vdz_alarm_group_edit (add + edit) & vdz_subsystems(section="alarms")
    let (err, ag) = c.call(
        "vdz_alarm_group_edit",
        json!({"path": work, "op": "add", "name": "SmokeAlarms", "history_records": 200}),
    );
    assert!(!err && ag["written"] == true && ag["alarm_group"]["history_records"] == 200, "{ag}");
    let (err, subs) = c.call("vdz_subsystems", json!({"path": work, "section": "alarms"}));
    assert!(
        !err && subs["alarms"].as_array().unwrap().iter().any(|a| a["name"] == "SmokeAlarms"),
        "{subs}"
    );

    // 2. vdz_driver_edit (add) + vdz_equipment_add (multi-driver) + vdz_plc_dialog_table (list/edit/read)
    let (err, drv) = c.call(
        "vdz_driver_edit",
        json!({"path": work, "op": "add", "family": "modbus_rtu", "new_name": "SmokeRtu"}),
    );
    assert!(!err && drv["written"] == true && drv["driver"] == "SmokeRtu", "{drv}");

    let (err, eq) = c.call(
        "vdz_equipment_add",
        json!({"path": work, "driver": "SmokeRtu", "name": "SmokePlc", "config_overrides": {"slave_address": "7"}}),
    );
    assert!(!err && eq["written"] == true, "{eq}");

    let (err, dlg_list) = c.call("vdz_plc_dialog_table", json!({"path": work}));
    assert!(!err && dlg_list["written"] == false && !dlg_list["tables"].as_array().unwrap().is_empty(), "{dlg_list}");

    let (err, dlg_edit) = c.call(
        "vdz_plc_dialog_table",
        json!({"path": work, "driver": "SmokeRtu", "equipment": "SmokePlc", "enabled": true, "start_address": "%MW50"}),
    );
    assert!(!err && dlg_edit["written"] == true && dlg_edit["table"]["enabled"] == true, "{dlg_edit}");

    // 3. vdz_variable_export_csv
    let (err, csv) = c.call("vdz_variable_export_csv", json!({"path": work}));
    assert!(
        !err
            && csv["variable_count"].as_u64().unwrap() > 0
            && csv["csv_text"].as_str().unwrap().contains("Vijeo-Designer 6.")
            && csv["csv_text"].as_str().unwrap().contains("CSV output")
            && csv["csv_text"].as_str().unwrap().contains("Type,Name,Data Type"),
        "{csv}"
    );

    // 4. vdz_target_lifecycle (list + clone + delete)
    let (err, tl) = c.call("vdz_target_lifecycle", json!({"path": work, "op": "list"}));
    assert!(!err && tl["targets"].as_array().unwrap().len() == 1, "{tl}");
    let (err, tc) = c.call(
        "vdz_target_lifecycle",
        json!({"path": work, "op": "clone", "new_name": "SmokeClone"}),
    );
    assert!(!err && tc["written"] == true && tc["cloned"]["new_name"] == "SmokeClone", "{tc}");
    let (err, td) = c.call(
        "vdz_target_lifecycle",
        json!({"path": work, "op": "delete", "target": "SmokeClone"}),
    );
    assert!(!err && td["written"] == true && td["deleted"]["deleted_name"] == "SmokeClone", "{td}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn smoke_p2_offline_tools() {
    let corpus = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(r"..\..\docs\reference\vd-6.3\corpus\McpCarpetas.vdz");
    if !corpus.is_file() {
        eprintln!("McpCarpetas.vdz missing: skipping");
        return;
    }
    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-p2");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let work = dir.join("work.vdz");
    std::fs::copy(&corpus, &work).unwrap();

    let mut c = Client::start_with_args(&["--offline-only"]);
    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 76, "expected 76 tools in --offline-only: {names:?}");

    // Seed variables for P2 recipes and native actions.
    let (err, vadd) = c.call(
        "vdz_variable_edit",
        json!({
            "path": work,
            "edits": [
                {"op": "add", "name": "P2Flag", "data_type": "BOOL"},
                {"op": "add", "name": "P2Word", "data_type": "INT"},
                {"op": "add", "name": "P2Str", "data_type": "STRING"}
            ]
        }),
    );
    assert!(!err && vadd["written"] == true, "{vadd}");

    // 1. P2 #1: Advanced Recipes CRUD + detailed readout in vdz_subsystems.
    let (err, rec) = c.call(
        "vdz_recipes_edit",
        json!({
            "path": work,
            "operations": [
                {"op": "add_group", "name": "P2Group", "label": "P2 Mix", "ingredients": [{"label": "IngA", "variable": "P2Word"}]},
                {"op": "add_ingredient", "group": "P2Group", "ingredient": {"label": "IngB", "variable": "P2Str", "min": "0", "max": "100", "editable": false}},
                {"op": "edit_ingredient", "group": "P2Group", "ingredient": "IngB", "changes": {"max": "250", "editable": true}},
                {"op": "edit_group", "group": "P2Group", "changes": {"send_mode": "unconditional", "access_rights": 10}},
                {"op": "edit_manager", "changes": {"project_identifier": "P2_PROJ", "download_to": "main_drive"}}
            ]
        }),
    );
    assert!(!err && rec["written"] == true, "{rec}");
    let (err, subs_rec) = c.call("vdz_subsystems", json!({"path": work, "section": "recipes"}));
    assert!(!err, "{subs_rec}");
    assert_eq!(subs_rec["recipes"]["project_identifier"], "P2_PROJ", "{subs_rec}");
    assert_eq!(subs_rec["recipes"]["download_to"], "main_drive", "{subs_rec}");
    let grp = subs_rec["recipes"]["groups"].as_array().unwrap().iter().find(|g| g["name"] == "P2Group").unwrap();
    assert_eq!(grp["send_mode"], "unconditional", "{grp}");
    assert_eq!(grp["access_rights"], 10, "{grp}");
    assert_eq!(grp["ingredients"].as_array().unwrap().len(), 2, "{grp}");
    assert_eq!(grp["ingredients"][1]["max"], "250", "{grp}");

    let (err, rec_clean) = c.call(
        "vdz_recipes_edit",
        json!({
            "path": work,
            "operations": [
                {"op": "remove_ingredient", "group": "P2Group", "ingredient": 1},
                {"op": "delete_group", "group": "P2Group"}
            ]
        }),
    );
    assert!(!err && rec_clean["written"] == true, "{rec_clean}");

    // 2. P2 #2: Native Actions (incl. backward-compatible `set` alias) + vdz_scripts.
    let (err, act) = c.call(
        "vdz_action_edit",
        json!({
            "path": work,
            "operations": [
                {
                    "op": "add_global",
                    "trigger": {"kind": "event", "event": "OnStartup"},
                    "description": "P2Native",
                    "operations": [
                        {"op": "set", "variable": "P2Flag"},
                        {"op": "word_or", "variable": "P2Word", "value": "3"},
                        {"op": "string_overwrite", "variable": "P2Str", "value": "READY"},
                        {"op": "beep"},
                        {"op": "delay", "ms": "100"},
                        {"op": "set_system_language", "language": "English"}
                    ]
                }
            ]
        }),
    );
    assert!(!err && act["written"] == true, "{act}");
    let (err, sc_list) = c.call("vdz_scripts", json!({"path": work, "op": "list"}));
    assert!(!err && sc_list["supports_user_functions"] == false && sc_list["scripts"].is_array(), "{sc_list}");

    // 3. P2 #3: ResourceLibrary CRUD + vdz_subsystems(section="resources").
    let (err, res_ed) = c.call(
        "vdz_resource_edit",
        json!({
            "path": work,
            "operations": [
                {"op": "add_text", "name": "P2Texts", "states": [{"text": "Stopped"}, {"text": "Running"}]},
                {"op": "edit_text", "name": "P2Texts", "state_ops": [{"op": "add", "state": {"text": "Fault"}}]},
                {"op": "add_color", "name": "P2Colors", "states": [{"foreground_color": 16777215, "background_color": 255}]},
                {"op": "add_image", "name": "P2Images", "states": [{"image": {"kind": "empty"}}]}
            ]
        }),
    );
    assert!(!err && res_ed["written"] == true, "{res_ed}");
    let (err, subs_res) = c.call("vdz_subsystems", json!({"path": work, "section": "resources"}));
    assert!(!err, "{subs_res}");
    assert!(
        subs_res["resources"]["text_resources"].as_array().unwrap().iter().any(|r| r["name"] == "P2Texts"),
        "{subs_res}"
    );
    assert!(
        subs_res["resources"]["color_resources"].as_array().unwrap().iter().any(|r| r["name"] == "P2Colors"),
        "{subs_res}"
    );

    // 4. P2 #4: Offline Toolchest (guarded when Vijeo Toolchest is installed on the host).
    let (err, tc_list) = c.call("vdz_toolchest", json!({"op": "list", "category": "DateTime", "limit": 5}));
    assert!(!err, "{tc_list}");
    if !tc_list["parts"].as_array().unwrap().is_empty() {
        let first_path = tc_list["parts"][0]["part_path"].as_str().unwrap();
        let (err, tc_insp) = c.call("vdz_toolchest", json!({"op": "inspect", "part_path": first_path}));
        assert!(!err && tc_insp["part"]["insertable_offline"] == true, "{tc_insp}");
        let (err, tc_ins) = c.call(
            "panel_insert",
            json!({
                "path": work,
                "group": "base",
                "panel": "Start",
                "dry_run": true,
                "return_objects": false,
                "items": [{"toolchest_part": "DateTime\\Date_Display_01", "x": 10, "y": 10, "name": "P2Date"}]
            }),
        );
        assert!(!err && tc_ins["written"] == false && !tc_ins["changes"].as_array().unwrap().is_empty(), "{tc_ins}");
    }

    // 5. P2 #5: DataFiles, FunctionKeys & Target Peripherals.
    let (err, df_add) = c.call(
        "vdz_data_files",
        json!({
            "path": work,
            "op": "add",
            "category": "text",
            "alias": "P2Readme",
            "file_name": "p2_readme.txt",
            "content_text": "Hello P2 DataFile"
        }),
    );
    assert!(!err && df_add["written"] == true, "{df_add}");
    let (err, df_list) = c.call("vdz_data_files", json!({"path": work, "op": "list"}));
    assert!(
        !err && df_list["inventory"]["entries"].as_array().unwrap().iter().any(|e| e["alias"] == "P2Readme" && e["has_backup_in_vdz"] == true),
        "{df_list}"
    );
    let (err, df_del) = c.call(
        "vdz_data_files",
        json!({"path": work, "op": "delete", "category": "text", "alias": "P2Readme"}),
    );
    assert!(!err && df_del["written"] == true, "{df_del}");

    let (err, fk_ed) = c.call(
        "vdz_function_keys",
        json!({
            "path": work,
            "op": "edit_key",
            "key": "F1",
            "states": [{"condition": "when_touch", "actions": [{"type": "bit_toggle", "variable": "P2Flag"}]}]
        }),
    );
    assert!(!err && fk_ed["written"] == true, "{fk_ed}");
    let (err, fk_list) = c.call("vdz_function_keys", json!({"path": work, "op": "list"}));
    assert!(!err && fk_list["function_keys"]["keys"].as_array().unwrap().iter().any(|k| k["key"] == "f1"), "{fk_list}");
    let (err, il_list) = c.call("vdz_function_keys", json!({"path": work, "op": "list_illuminated"}));
    assert!(!err && il_list["illuminated_switches"]["switches"].is_array(), "{il_list}");

    let (err, per_ed) = c.call(
        "vdz_peripherals",
        json!({
            "path": work,
            "op": "edit",
            "backlight_timezone": {"backlight_saver_enabled": true, "backlight_timeout_minutes": 10, "timezone_bias_minutes": 180},
            "email": {"enabled": true, "servers": [{"address": "smtp.local", "port": 25, "sender_name": "HMI", "is_selected": true}]},
            "printer": {"enabled": true, "printer_type": "pcl", "orientation": "landscape"}
        }),
    );
    assert!(!err && per_ed["written"] == true, "{per_ed}");
    let (err, per_rd) = c.call("vdz_peripherals", json!({"path": work, "op": "read"}));
    assert!(!err, "{per_rd}");
    assert_eq!(per_rd["backlight_timezone"]["backlight"]["timeout_minutes"], 10, "{per_rd}");
    assert_eq!(per_rd["email"]["enabled"], true, "{per_rd}");
    assert_eq!(per_rd["printer"]["enabled"], true, "{per_rd}");
    assert!(per_rd["forms"].is_object(), "{per_rd}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// v2.1.0 tests: all 4 `--profile` presets (`offline-build` default = 77, `offline` = 75, `compact` = 20, `full` = 92)
/// plus end-to-end `vdz_project_new` over MCP stdio (default seed, overwrite guard, model/IP/target options,
/// protected-folder refusal, and `vdz_overview` + `project_validate_offline` verification).
#[test]
fn smoke_v21_profiles_and_vdz_project_new() {
    // 1. Verify all 4 profiles when Vijeo is installed (and basic offline invariants otherwise).
    let list_tools = |args: &[&str]| -> (bool, Vec<String>) {
        let mut c = Client::start_with_args(args);
        let (_, inst) = c.call("vijeo_installations", json!({}));
        let has_vijeo = !inst["installations"].as_array().unwrap().is_empty();
        let tools = c.request("tools/list", json!({}));
        let names: Vec<String> = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        (has_vijeo, names)
    };

    let (has_vijeo, default_names) = list_tools(&[]);
    let (_, ob_names) = list_tools(&["--profile", "offline-build"]);
    let (_, std_names) = list_tools(&["--profile", "standard"]);
    let (_, off_names) = list_tools(&["--profile", "offline"]);
    let (_, cmp_names) = list_tools(&["--profile", "compact"]);
    let (_, full_names) = list_tools(&["--profile", "full"]);

    assert_eq!(default_names, ob_names, "default profile must equal --profile offline-build");
    assert_eq!(default_names, std_names, "--profile standard must alias offline-build");
    assert!(default_names.iter().any(|n| n == "vdz_project_new"));
    assert!(off_names.iter().any(|n| n == "vdz_project_new"));
    assert!(cmp_names.iter().any(|n| n == "vdz_project_new"));
    assert!(full_names.iter().any(|n| n == "vdz_project_new"));

    if has_vijeo {
        assert_eq!(default_names.len(), 78, "offline-build (default): {default_names:?}");
        assert_eq!(off_names.len(), 76, "offline: {off_names:?}");
        assert_eq!(cmp_names.len(), 21, "compact: {cmp_names:?}");
        assert_eq!(full_names.len(), 93, "full: {full_names:?}");

        // offline-build keeps project_build & project_show_in_vijeo and hides the 15 legacy UI tools.
        assert!(default_names.iter().any(|n| n == "project_build"));
        assert!(default_names.iter().any(|n| n == "project_show_in_vijeo"));
        for legacy in [
            "project_new",
            "project_open",
            "project_info",
            "project_save",
            "project_close",
            "project_rename",
            "project_messages",
            "project_export_xml",
            "project_goto",
            "target_build",
            "target_list",
            "target_add",
            "target_rename",
            "target_delete",
            "equipment_add",
        ] {
            assert!(!default_names.iter().any(|n| n == legacy), "offline-build must hide {legacy}");
            assert!(full_names.iter().any(|n| n == legacy), "full must expose {legacy}");
        }
    }

    // 2. End-to-end `vdz_project_new` via MCP stdio (using default offline-build profile).
    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-vdz-project-new");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let mut c = Client::start();
    let (_, inst) = c.call("vijeo_installations", json!({}));

    // 2a. Minimal call: derives project_name from `dest` stem, defaults to Target1 / Model_HMIGTO5310 640x480.
    let vdz_default = dir.join("PlantSeed.vdz");
    let (err, created) = c.call("vdz_project_new", json!({ "dest": vdz_default }));
    assert!(!err, "vdz_project_new minimal failed: {created}");
    assert_eq!(created["project_name"], "PlantSeed", "{created}");
    assert_eq!(created["target_name"], "Target1", "{created}");
    assert_eq!(created["family"], "Target_HMIGTO", "{created}");
    assert_eq!(created["model"], "Model_HMIGTO5310", "{created}");
    assert_eq!(created["resolution"], "640x480", "{created}");
    assert!(vdz_default.is_file(), "expected created .vdz on disk");

    // 2b. Overwrite refusal by default.
    let (err, dup_msg) = c.call("vdz_project_new", json!({ "dest": vdz_default }));
    assert!(err && dup_msg.as_str().unwrap().contains("already exists"), "{dup_msg}");

    // 2c. Protected directory & invalid extension refusal.
    let (err, prot_msg) = c.call(
        "vdz_project_new",
        json!({ "dest": protected_workspace_file(&inst, "Refused.vdz") }),
    );
    assert!(err && prot_msg.as_str().unwrap().contains("[refused]"), "{prot_msg}");

    let (err, ext_msg) = c.call("vdz_project_new", json!({ "dest": dir.join("BadExt.txt") }));
    assert!(err && ext_msg.as_str().unwrap().contains("[invalid_argument]"), "{ext_msg}");

    // 2d. Custom project with `name` alias, `target_name`, hardware model (or explicit offline spec), IP/subnet, description, overwrite=true.
    let custom_args = if has_vijeo {
        json!({
            "dest": vdz_default,
            "name": "LineACustom",
            "target_name": "HMI_LineA",
            "model": "HMIGTO2310",
            "ip_address": "192.168.10.25",
            "subnet_mask": "255.255.255.0",
            "description": "Created offline via MCP",
            "overwrite": true
        })
    } else {
        json!({
            "dest": vdz_default,
            "name": "LineACustom",
            "target_name": "HMI_LineA",
            "family": "Target_HMIGTO",
            "model": "Model_HMIGTO2310",
            "width": 320,
            "height": 240,
            "ip_address": "192.168.10.25",
            "subnet_mask": "255.255.255.0",
            "description": "Created offline via MCP",
            "overwrite": true
        })
    };
    let (err, custom) = c.call("vdz_project_new", custom_args);
    assert!(!err, "vdz_project_new custom failed: {custom}");
    assert_eq!(custom["project_name"], "LineACustom", "{custom}");
    assert_eq!(custom["target_name"], "HMI_LineA", "{custom}");
    assert_eq!(custom["model"], "Model_HMIGTO2310", "{custom}");
    assert_eq!(custom["resolution"], "320x240", "{custom}");
    assert_eq!(custom["ip_address"], "192.168.10.25", "{custom}");

    // 2e. Verify created .vdz with vdz_overview, target_config, and project_validate_offline (0 errors).
    let (err, ov) = c.call("vdz_overview", json!({ "path": vdz_default }));
    assert!(!err, "vdz_overview failed: {ov}");
    assert_eq!(ov["saved_version"], "6.3.0.103", "{ov}");
    assert_eq!(ov["targets"][0]["name"], "HMI_LineA", "{ov}");
    assert_eq!(ov["targets"][0]["model"], "Model_HMIGTO2310", "{ov}");
    assert_eq!(ov["targets"][0]["resolution"], "320x240", "{ov}");
    assert_eq!(ov["targets"][0]["ip_address"], "192.168.10.25", "{ov}");

    let (err, tcfg) = c.call("target_config", json!({ "path": vdz_default }));
    assert!(!err, "target_config failed: {tcfg}");
    assert_eq!(tcfg["targets"][0]["description"], "Created offline via MCP", "{tcfg}");
    assert_eq!(tcfg["targets"][0]["download"]["subnet_mask"], "255.255.255.0", "{tcfg}");

    let (err, val) = c.call("project_validate_offline", json!({ "path": vdz_default }));
    assert!(!err, "project_validate_offline failed: {val}");
    assert_eq!(val["errors"], 0, "newly created project must validate with 0 errors: {val}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "live-vijeo")]
#[test]
fn live_project_roundtrip_over_mcp() {
    let dir = std::env::temp_dir().join("vijeo-mcp-smoke");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let vdz = dir.join("Smoke.vdz");
    let mut c = Client::start_with_args(&["--profile", "full"]);

    let (err, info) = c.call(
        "project_new",
        json!({"name": "Smoke", "save_as": vdz, "target": {"name": "HMI1", "model": "HMIGTO5310"}}),
    );
    assert!(!err, "{info}");
    let p = info["id"].as_u64().unwrap();
    assert_eq!(info["targets"][0]["model"]["internal_name"], "Model_HMIGTO5310");

    let (err, panels) = c.call("vdz_panel_list", json!({"project": p, "target": "HMI1"}));
    assert!(!err && panels["panels"][0]["panel_ref"] == r"BP:\Panel1", "{panels}");
    let (err, t) = c.call("target_rename", json!({"project": p, "target": "hmi1", "new_name": "Pantalla"}));
    assert!(!err && t["name"] == "Pantalla", "{t}");
    let (err, info) = c.call("project_rename", json!({"project": p, "name": "SmokeRenombrado"}));
    assert!(!err && info["name"] == "SmokeRenombrado" && info["dirty"] == true, "{info}");
    let (err, rep) = c.call("vdz_panel_report", json!({"project": p, "target": "Pantalla"}));
    assert!(!err && rep["panels"][0]["panel_ref"] == "BP:\\Panel1", "{rep}");
    let (err, b) = c.call("project_build", json!({"project": p}));
    assert!(!err, "{b}");
    let (err, v) = c.call("variable_lookup", json!({"project": p, "target": "Pantalla", "name": "NoExiste"}));
    assert!(!err && v["exists"] == false, "{v}");
    let (err, st) = c.call("vijeo_status", json!({}));
    assert!(!err && st["projects"].as_array().unwrap().len() == 1, "{st}");
    let (err, closed) = c.call("project_close", json!({"project": p, "discard": true}));
    assert!(!err, "{closed}");
}

#[test]
fn smoke_vdz_simulate_read_only_and_bounded() {
    let seed = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../vijeo-vdz/assets/seed_project.vdz").canonicalize().unwrap();
    let before = std::fs::read(&seed).unwrap();
    let mut c = Client::start_with_args(&["--offline-only"]);
    let tools = c.request("tools/list", json!({}));
    let tool = tools["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "vdz_simulate").unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    assert!(tool["inputSchema"]["properties"]["coverage"].is_object());
    assert!(tool["inputSchema"]["properties"]["compare"].is_object());
    assert!(tool["inputSchema"]["properties"]["diagnose"].is_object());
    assert!(tool["inputSchema"]["properties"]["infer"].is_object());
    assert!(tool["inputSchema"]["properties"]["explore"].is_object());
    assert!(tool["inputSchema"]["properties"]["sequence"].is_object());
    let (err, report) = c.call("vdz_simulate", json!({"path":seed}));
    assert!(!err && report["scope"] == "unsupported" && report["cases"] == json!([]), "{report}");
    for args in [
        json!({"path":seed,"target":"no_such_target"}),
        json!({"path":seed,"samples":vec![1;129]}),
        json!({"path":seed,"attempts":[{"control":"missing","tick":0}]}),
        json!({"path":seed,"startup_ip":"not-an-address"}),
        json!({"path":seed,"stale_after":0}),
        json!({"path":seed,"inputs":{"UnknownTag":1}}),
        json!({"path":seed,"explore":{"depth":2,"alphabet":[{"sample":1}],"properties":[{"name":"no_model","expect":{"@permit":0}}]}}),
        json!({"path":seed,"coverage":{}}),
        json!({"path":seed,"compare":{"path":seed}}),
        json!({"path":seed,"diagnose":{}}),
        json!({"path":seed,"infer":{}}),
        json!({"path":seed,"sequence":{"frames":[]}}),
        json!({"path":seed,"samples":[1],"sequence":{"frames":[{"tick":2}]}}),
        json!({"path":seed,"samples":[1],"sequence":{"frames":[{"tick":1,"inputs":{"MadeUp":1}}]}}),
        json!({"path":seed,"save_as":seed}),
    ] {
        assert!(c.call("vdz_simulate",args).0);
    }
    assert_eq!(std::fs::read(&seed).unwrap(),before);
}

#[test]
fn smoke_vdz_repair_is_opt_in_and_never_overwrites() {
    let seed = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../vijeo-vdz/assets/seed_project.vdz").canonicalize().unwrap();
    let before = std::fs::read(&seed).unwrap();
    let mut c = Client::start_with_args(&["--offline-only"]);
    let (err, report) = c.call("vdz_repair", json!({"path":seed}));
    assert!(!err && report["dry_run"] == true && report["verified"] == true && report["written"] == false, "{report}");
    assert_eq!(report["targets"], json!(["Target1"]));
    let (err, _) = c.call("vdz_repair", json!({"path":seed, "dry_run":false}));
    assert!(err);
    let (err, _) = c.call("vdz_repair", json!({"path":seed, "dry_run":false, "save_as":seed}));
    assert!(err);
    let (err, _) = c.call("vdz_repair", json!({"path":seed, "target":"Unknown"}));
    assert!(err);
    assert_eq!(std::fs::read(&seed).unwrap(), before);
}

#[test]
fn smoke_select_version_runtime_switch() {
    let mut c = Client::start_with_args(&["--profile", "full"]);
    let (err, inst) = c.call("vijeo_installations", json!({}));
    assert!(!err, "{inst}");
    let has_vijeo = !inst["installations"].as_array().unwrap().is_empty();
    let initial_id = inst["active_backend"]["id"].as_str().map(str::to_owned);

    // 1. Switch to pure offline 6.3 backend at runtime.
    c.notifications.clear();
    let (err, sw63) = c.call("vijeo_select_version", json!({ "version": "6.3", "offline": true }));
    assert!(!err, "{sw63}");
    assert_eq!(sw63["backend"]["id"], "vd63-offline", "{sw63}");
    assert!(
        c.notifications.iter().any(|n| n["method"] == "notifications/tools/list_changed"),
        "expected tools/list_changed notification, got: {:?}",
        c.notifications
    );
    let tools_off = c.request("tools/list", json!({}));
    let off_names: Vec<&str> = tools_off["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(!off_names.contains(&"project_open"), "pure offline must hide project_open");
    assert!(!off_names.contains(&"project_build"), "pure offline must hide project_build");
    assert!(!off_names.contains(&"catalog_list_models"), "pure offline must hide catalog_list_models");
    assert!(off_names.contains(&"vdz_variable_list"), "pure offline must expose vdz_variable_list");
    assert!(off_names.contains(&"vdz_batch"), "pure offline must expose vdz_batch");
    assert!(off_names.contains(&"vijeo_select_version"), "global tool must remain visible");

    // 2. Switch to pure offline 6.2 backend and verify both cached backends are tracked.
    let (err, sw62) = c.call("vijeo_select_version", json!({ "version": "6.2", "offline": true }));
    assert!(!err, "{sw62}");
    assert_eq!(sw62["backend"]["id"], "vd62-offline", "{sw62}");
    let loaded_ids: Vec<&str> = sw62["loaded_backends"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["id"].as_str().unwrap())
        .collect();
    assert!(loaded_ids.contains(&"vd63-offline"), "{sw62}");
    assert!(loaded_ids.contains(&"vd62-offline"), "{sw62}");

    // 3. Switch back to 6.3 offline -> reused must be true.
    let (err, sw63_again) = c.call("vijeo_select_version", json!({ "version": "6.3", "offline": true }));
    assert!(!err, "{sw63_again}");
    assert_eq!(sw63_again["reused"], true, "{sw63_again}");

    // 4. If Vijeo is installed on this host, switching back to "auto" restores the installed backend & full 93 tools.
    if has_vijeo {
        let (err, sw_auto) = c.call("vijeo_select_version", json!({ "version": "auto", "offline": false }));
        assert!(!err, "{sw_auto}");
        assert_eq!(sw_auto["reused"], true, "should reuse initial installed backend: {sw_auto}");
        if let Some(orig) = initial_id {
            assert_eq!(sw_auto["backend"]["id"], orig, "{sw_auto}");
        }
        let tools_full = c.request("tools/list", json!({}));
        let full_names: Vec<&str> = tools_full["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(full_names.len(), 93, "restored installed backend should expose 93 tools");
        assert!(full_names.contains(&"project_open"));
        assert!(full_names.contains(&"catalog_list_models"));
    }
}
