//! Humo MCP: lanza el binario y habla JSON-RPC por stdio.
//! `smoke_*` no lanzan Vijeo; `live_*` (feature `live-vijeo`) sí, sobre ficheros temporales.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next: u64,
}

impl Client {
    fn start() -> Self {
        Self::start_with_args(&[])
    }

    fn start_with_args(extra_args: &[&str]) -> Self {
        // Sin la caché de --probe-models del usuario: el catálogo sigue la regla de creabilidad.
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
        let mut c = Client { child, stdin, stdout, next: 1 };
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
            assert!(self.stdout.read_line(&mut line).unwrap() > 0, "el servidor cerró stdout");
            let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("no es JSON ({e}): {line}"));
            if v["id"] == id {
                return v;
            }
        }
    }

    /// Devuelve (is_error, structuredContent o texto).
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
        // Cerrar stdin termina el servidor, que cierra sus instancias de Vijeo (Close + Exit).
        let (_, w) = std::io::pipe().unwrap();
        drop(std::mem::replace(&mut self.stdin, ChildStdin::from(std::os::windows::io::OwnedHandle::from(w))));
        let t = std::time::Instant::now();
        while t.elapsed() < std::time::Duration::from_secs(60) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        eprintln!("el servidor no terminó tras cerrar stdin; se mata");
        let _ = self.child.kill();
    }
}

#[test]
fn smoke_list_and_catalog() {
    let mut c = Client::start();
    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"vijeo_installations"));

    let (err, inst) = c.call("vijeo_installations", json!({}));
    assert!(!err, "{inst}");
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("sin Vijeo: sólo se prueban las herramientas globales");
        return;
    }
    // Con 6.3 instalada: las capacidades no soportadas no se listan.
    for t in ["project_open", "target_add", "variable_lookup", "catalog_list_models"] {
        assert!(names.contains(&t), "falta {t}");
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
        assert!(!names.contains(&removed), "herramienta duplicada {removed} debería haberse eliminado");
    }
    assert!(!names.iter().any(|n| n.starts_with("panel_export") || n.contains("download") || (n.contains("import") && *n != "variables_import")));

    // Recursos MCP (guías de referencia).
    let res_list = c.request("resources/list", json!({}));
    let res_uris: Vec<&str> = res_list["result"]["resources"].as_array().unwrap().iter().map(|r| r["uri"].as_str().unwrap()).collect();
    assert!(res_uris.contains(&"vijeo://guide/offline-tools"), "{res_list}");
    assert!(res_uris.contains(&"vijeo://guide/variables-and-scripts"), "{res_list}");
    let res_read = c.request("resources/read", json!({"uri": "vijeo://guide/offline-tools"}));
    assert!(res_read["result"]["contents"][0]["text"].as_str().unwrap().contains("vdz_validate"), "{res_read}");

    let (err, models) = c.call("catalog_list_models", json!({"creatable": true}));
    assert!(!err, "{models}");
    // 29 con bloque <SoMachine> + los que sólo ofrece el asistente de New Project.
    assert_eq!(models["count"], 56);

    let (err, drivers) = c.call("catalog_list_drivers", json!({}));
    assert!(!err, "{drivers}");
    assert_eq!(drivers["count"], 64);
    let (err, modbus) = c.call("catalog_list_drivers", json!({"manufacturer": "schneider", "transport": "ethernet", "text": "modbus"}));
    assert!(!err, "{modbus}");
    assert!(modbus["drivers"].as_array().unwrap().iter().any(|d| d["id"] == "Schneider_Modbus_TCP"), "{modbus}");

    // Ficheros .vdz (vdz_copy / vdz_rename / vdz_delete). El borrado real (Papelera) no se prueba aquí para no llenarla.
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
        assert!(err && msg.as_str().unwrap().contains("ya existe"), "{msg}");
        let (err, r) = c.call("vdz_copy", json!({"path": example, "dest": a, "name": "Con espacio", "overwrite": true}));
        assert!(!err && r["name"] == "Con espacio", "{r}");
        let (err, r) = c.call("vdz_rename", json!({"path": a, "dest": b}));
        assert!(!err && r["name"] == "SmokeB" && !a.exists() && b.exists(), "{r}");
        let (err, r) = c.call("vdz_rename", json!({"path": b, "name": "Otro"}));
        assert!(!err && r["name"] == "Otro", "{r}");
        let (err, msg) = c.call("vdz_rename", json!({"path": b, "name": "Otro"}));
        assert!(err && msg.as_str().unwrap().contains("ya se llama"), "{msg}");
        for bad in [json!({"path": example, "dest": r"C:\Users\Public\Documents\Vijeo-Designer 6.3\Vijeo-Manager\x.vdz"}), json!({"path": example, "dest": dir.join("x.txt")}), json!({"path": example, "dest": dir.join("y.vdz"), "name": "a.b"})] {
            let (err, msg) = c.call("vdz_copy", bad);
            let m = msg.as_str().unwrap();
            assert!(err && (m.contains("[invalid_argument]") || m.contains("[refused]")), "{m}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Variables sin Vijeo (vdz_variable_list / vdz_variable_edit).
    assert!(names.contains(&"vdz_variable_list") && names.contains(&"vdz_variable_edit"));
    // variable_list (del XML de Vijeo) se quitó: vdz_variable_list hace lo mismo sin Vijeo, también con `project`.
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
        assert!(!out.exists(), "dry_run no escribe");
        for edits in [json!([]), json!([{"op": "add", "name": "Mal Nombre", "data_type": "INT"}]), json!([{"op": "add", "name": "X", "data_type": "WORD"}]), json!([{"op": "delete", "name": "MyController.Energy.reTotalEnergy"}])] {
            let (err, msg) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": edits}));
            assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");
        }
        // Renombrar cambia también los usos (aquí sin escribir) y se niega con un nombre ya usado o con carpetas.
        let (err, r) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "rename", "name": "MyController.Energy.reTotalEnergy", "new_name": "reEnergia"}]}));
        assert!(!err && r["variables"][0]["name"] == "MyController.Energy.reEnergia", "{r}");
        assert!(r["changes"][0].as_str().unwrap().contains("Panel «Energy» › DataDisplay «TotalEnergy»"), "{r}");
        for new_name in ["iTimeSec", "A.b", "mal nombre"] {
            let (err, msg) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "rename", "name": "MyController.Energy.reTotalEnergy", "new_name": new_name}]}));
            assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{new_name}: {msg}");
        }
        // Mover a otra carpeta (que se crea) también cambia los usos.
        let (err, r) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "move", "name": "xRTCSyncDone", "to": "Mcp.Sub"}]}));
        assert!(!err && r["variables"][0]["name"] == "Mcp.Sub.xRTCSyncDone" && r["changes"][0].as_str().unwrap().contains("Actions"), "{r}");
        // Mover una carpeta con todo lo que contiene; un placeholder ($) que quedaría sin carpetas se niega.
        let (err, r) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "move_folder", "path": "MyController.System", "to": "Mcp"}]}));
        assert!(!err && r["variables"].as_array().unwrap().iter().any(|v| v["name"] == "Mcp.System.xStatManMode"), "{r}");
        let (err, msg) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "move", "name": "MyController.System.xStatManMode", "to": ""}]}));
        assert!(err && msg.as_str().unwrap().contains("placeholder"), "{msg}");
        // Las carpetas también; renombrar `MyController` actualiza las plantillas de las variables indirectas (`wRefComErrorCode`).
        let (err, r) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "rename_folder", "path": "MyController.Energy", "new_name": "Energia"}]}));
        assert!(!err && r["variables"].as_array().unwrap().iter().any(|v| v["name"] == "MyController.Energia.reTotalEnergy"), "{r}");
        let (err, r) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "rename_folder", "path": "MyController", "new_name": "Ctl"}]}));
        assert!(!err && r["changes"].as_array().unwrap().iter().any(|c| c.as_str().unwrap().contains("plantilla(s) indirecta(s)")), "{r}");
        // El borrado se niega diciendo dónde se usa (pantalla y objeto).
        let (_, msg) = c.call("vdz_variable_edit", json!({"path": modbus, "save_as": out, "dry_run": true, "edits": [{"op": "delete", "name": "MyController.Energy.reTotalEnergy"}]}));
        assert!(msg.as_str().unwrap().contains("Panel «Energy» › DataDisplay «TotalEnergy»"), "{msg}");

        // Paginación y filtros de vdz_variable_list.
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

        // Nuevas herramientas offline: vdz_panel_objects, vdz_action_list, vdz_panel_report, vdz_validate, script_lint(path), variable_lookup(path).
        let (err, objs) = c.call("vdz_panel_objects", json!({"path": modbus, "panel": "Energy"}));
        assert!(!err && objs["count"].as_u64().unwrap() > 0, "{objs}");
        let (err, acts) = c.call("vdz_action_list", json!({"path": modbus}));
        assert!(!err && acts["actions"].is_array(), "{acts}");
        let (err, prep) = c.call("vdz_panel_report", json!({"path": modbus}));
        assert!(!err && prep["count"].as_u64().unwrap() > 0, "{prep}");
        let (err, val) = c.call("vdz_validate", json!({"path": modbus, "include_scripts": false}));
        assert!(!err && val["targets_checked"].as_array().unwrap().len() >= 1, "{val}");
        let (err, lint) = c.call("script_lint", json!({"path": modbus, "script": "int x = 1;"}));
        assert!(!err && lint["scripts_checked"] == 1 && lint["errors"] == 0, "{lint}");
        let (err, lk) = c.call("variable_lookup", json!({"path": modbus, "name": "MyController.Energy.reTotalEnergy"}));
        assert!(!err && lk["exists"] == true && lk["data_type"] == "REAL", "{lk}");
        let (err, lk_miss) = c.call("variable_lookup", json!({"path": modbus, "name": "NoExisteVar"}));
        assert!(!err && lk_miss["exists"] == false, "{lk_miss}");

        // Ciclo de vida y edición offline de paneles unificados (dry_run).
        let (err, pc) = c.call("panel_create", json!({"path": modbus, "name": "SmokePanel", "dry_run": true}));
        assert!(!err && pc["written"] == false && pc["name"] == "SmokePanel", "{pc}");
        let (err, pcl) = c.call("vdz_panel_clone", json!({"path": modbus, "source_panel": "Energy", "new_name": "EnergyCopy", "dry_run": true}));
        assert!(!err && pcl["written"] == false && pcl["name"] == "EnergyCopy", "{pcl}");
        let (err, pr) = c.call("panel_rename", json!({"path": modbus, "panel": "Energy", "new_name": "EnergiaPanel", "dry_run": true}));
        assert!(!err && pr["written"] == false && pr["name"] == "EnergiaPanel", "{pr}");
        let (err, pd) = c.call("panel_delete", json!({"path": modbus, "panel": "Energy", "force": true, "dry_run": true}));
        assert!(!err && pd["written"] == false, "{pd}");
        let (err, pf) = c.call("vdz_panel_folder_create", json!({"path": modbus, "folder": "SmokeFolder", "dry_run": true}));
        assert!(!err && pf["written"] == false && pf["name"] == "SmokeFolder", "{pf}");
        let (err, pe) = c.call("panel_edit", json!({"path": modbus, "panel": "Energy", "dry_run": true, "return_objects": false, "operations": [{"op": "move", "object": "TotalEnergy", "dx": 5, "dy": 0}]}));
        assert!(!err && pe["written"] == false && pe["objects"].as_array().is_none_or(Vec::is_empty) && !pe["changes"].as_array().unwrap().is_empty(), "{pe}");
        let (err, pi) = c.call("panel_insert", json!({"path": modbus, "panel": "Energy", "dry_run": true, "return_objects": false, "items": [{"create": {"type": "text", "text": "Hola"}, "x": 10, "y": 10}]}));
        assert!(!err && pi["written"] == false && pi["objects"].as_array().is_none_or(Vec::is_empty) && !pi["changes"].as_array().unwrap().is_empty(), "{pi}");
        let (err, vi) = c.call("variables_import", json!({"path": modbus, "dry_run": true, "variables": [{"name": "SmokeImp.Test1", "data_type": "INT", "initial_value": "7"}]}));
        assert!(!err && vi["written"] == false && vi["added"] == 1, "{vi}");
    }
    // panel_list (del XML de Vijeo) se quitó: vdz_panel_list hace lo mismo sin Vijeo, con carpetas, maestros y popups.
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
    // project_cross_references (del XML de Vijeo) se quitó: vdz_cross_references hace lo mismo sin Vijeo.
    assert!(names.contains(&"vdz_cross_references") && !names.contains(&"project_cross_references"));
    let (err, msg) = c.call("vdz_cross_references", json!({}));
    assert!(err && msg.as_str().unwrap().contains("project/path"), "{msg}");

    // project_show_in_vijeo: los errores se detectan antes de lanzar Vijeo (ninguno de estos lo lanza).
    assert!(names.contains(&"project_show_in_vijeo"));
    for args in [json!({}), json!({"path": r"C:\no\existe.vdz", "project": 1}), json!({"path": r"C:\no-existe-mcp\x.vdz"}), json!({"path": r"C:\x.txt"})] {
        let (err, msg) = c.call("project_show_in_vijeo", args);
        assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");
    }
    let (err, msg) = c.call("project_show_in_vijeo", json!({"project": 99}));
    assert!(err && msg.as_str().unwrap().contains("[project_not_found]"), "{msg}");

    // Validación del nombre antes de tocar Vijeo.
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
    assert!(err, "kind desconocido");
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
    assert!(err, "kind desconocido");
    let (err, msg) = c.call("panel_delete", json!({"project": 99, "target": "HMI1", "panel": "Start"}));
    assert!(err && msg.as_str().unwrap().contains("[project_not_found]"), "{msg}");

    let (err, status) = c.call("vijeo_status", json!({}));
    assert!(!err, "{status}");
    assert_eq!(status["capabilities"]["build"]["state"], "supported");
    assert!(status["capabilities"].get("xml_import").is_none() && status["capabilities"].get("panel_object").is_none());

    // Errores de validación: no lanzan Vijeo.
    let (err, msg) = c.call("project_open", json!({"path": "C:\\x\\proyecto.SwxCF"}));
    assert!(err && msg.as_str().unwrap().contains("[invalid_argument]"), "{msg}");
    let (err, msg) = c.call(
        "project_open",
        json!({"path": "C:\\Users\\Public\\Documents\\Vijeo-Designer 6.3\\Vijeo-Manager\\x.vdz"}),
    );
    assert!(err && msg.as_str().unwrap().contains("[refused]"), "{msg}");
    let (err, msg) = c.call("project_info", json!({"project": 99}));
    assert!(err && msg.as_str().unwrap().contains("[project_not_found]"), "{msg}");
    let parsed_err: Value = serde_json::from_str(msg.as_str().unwrap()).expect("error estructurado JSON");
    assert_eq!(parsed_err["code"], "project_not_found");
    assert!(parsed_err["hint"].as_str().is_some(), "{parsed_err}");
    let (err, msg) = c.call("variables_import", json!({"project": 99, "csv": "C:\\x\\v.csv"}));
    assert!(err && msg.as_str().unwrap().contains("[project_not_found]"), "{msg}");
}

/// Herramientas que no abren Vijeo: CSV de variables, validación XSD (System.Xml) y DataConverter.
#[test]
fn smoke_file_tools() {
    let mut c = Client::start();
    let (_, inst) = c.call("vijeo_installations", json!({}));
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("sin Vijeo: se omite");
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
    assert!(bytes.starts_with(b"'5.1.0, Vijeo-Designer 6.3.0 CSV output\r\nType,Name,"), "{:?}", &bytes[..60]);
    assert!(bytes.windows(14).any(|w| w == b"Folder,Planta,"));
    let (err, msg) = c.call("variables_generate_csv", json!({"path": csv, "variables": vars}));
    assert!(err && msg.as_str().unwrap().contains("ya existe"), "{msg}");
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
    assert!(err, "entrada que no existe: {d}");
    std::fs::write(input.join("roto.dat"), b"no es un registro").unwrap();
    let (err, d) = c.call("data_convert", json!({"input": input.join("roto.dat"), "output": dir.join("out"), "mode": "to_csv", "headers": true}));
    // DataConverter termina con 0 y deja un CSV vacío: `ok` lo da por fallido por su salida.
    assert!(!err && d["ok"] == false && d["exit_code"] == 0, "{d}");
    assert!(d["errors"][0].as_str().unwrap().contains("Not a valid DAT file"), "{d}");
    let (err, msg) = c.call("data_convert", json!({"input": input, "output": dir.join("out"), "mode": "csv_to_rcp"}));
    assert!(err && msg.as_str().unwrap().contains("recipe_dir"), "{msg}");
}

/// Herramientas I/O offline: `target_config` con `scan_group_details`, `vdz_equipment_add`, `vdz_scangroup_edit` y `vdz_equipment_remove`.
#[test]
fn smoke_offline_io_tools() {
    let mut c = Client::start();
    let (_, inst) = c.call("vijeo_installations", json!({}));
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("sin Vijeo: se omite");
        return;
    }

    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for t in ["vdz_equipment_add", "vdz_equipment_remove", "vdz_scangroup_edit"] {
        assert!(names.contains(&t), "falta {t}");
    }

    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
    if !corpus.is_file() {
        eprintln!("sin corpus McpCarpetas.vdz: se omite");
        return;
    }

    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-offline-io");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let work = dir.join("McpCarpetas_io.vdz");
    std::fs::copy(&corpus, &work).unwrap();

    // 1. target_config devuelve scan_group_details poblado (y mantiene scan_groups por compatibilidad).
    let (err, cfg) = c.call("target_config", json!({"path": work}));
    assert!(!err, "{cfg}");
    let eq0 = &cfg["targets"][0]["drivers"][0]["equipment"][0];
    assert_eq!(eq0["scan_groups"], json!(["ScanGroup1"]), "{eq0}");
    assert_eq!(eq0["scan_group_details"][0]["name"], "ModbusEquipment01SG01", "{eq0}");
    assert_eq!(eq0["scan_group_details"][0]["storage"], "ScanGroup1", "{eq0}");
    assert_eq!(eq0["scan_group_details"][0]["scan_rate_ms"], 250, "{eq0}");
    assert_eq!(eq0["scan_group_details"][0]["data_sharing"], 0, "{eq0}");

    // 2. vdz_equipment_add (dry_run) no escribe.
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
            "scan_rate_ms": 500,
            "dry_run": true
        }),
    );
    assert!(!err && dry["written"] == false && dry["equipment"]["name"] == "PLC_Smoke2", "{dry}");
    let (err, cfg_dry) = c.call("target_config", json!({"path": work}));
    assert!(!err && cfg_dry["targets"][0]["drivers"][0]["equipment"].as_array().unwrap().len() == 1, "{cfg_dry}");

    // 3. vdz_equipment_add (escritura real) añade el equipo y su grupo de escaneo.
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
            "scan_rate_ms": 500
        }),
    );
    assert!(!err && added["written"] == true && added["equipment"]["ip_address"] == "10.0.0.77" && added["scan_group"]["scan_rate_ms"] == 500, "{added}");

    let (err, cfg_added) = c.call("target_config", json!({"path": work}));
    assert!(!err, "{cfg_added}");
    let eqs = cfg_added["targets"][0]["drivers"][0]["equipment"].as_array().unwrap();
    assert_eq!(eqs.len(), 2, "{cfg_added}");
    let eq2 = eqs.iter().find(|e| e["name"] == "PLC_Smoke2").expect("PLC_Smoke2 en target_config");
    assert_eq!(eq2["scan_group_details"][0]["name"], "PLC_Smoke2_SG", "{eq2}");
    assert_eq!(eq2["scan_group_details"][0]["scan_rate_ms"], 500, "{eq2}");

    // 4. vdz_scangroup_edit (renombrar + cambiar scan_rate_ms).
    let (err, edited) = c.call(
        "vdz_scangroup_edit",
        json!({
            "path": work,
            "scan_group": "PLC_Smoke2_SG",
            "new_name": "PLC_Smoke2_Fast",
            "scan_rate_ms": 100
        }),
    );
    assert!(
        !err && edited["written"] == true && edited["changes"].as_array().unwrap().len() == 2 && edited["scan_group"]["name"] == "PLC_Smoke2_Fast" && edited["scan_group"]["scan_rate_ms"] == 100,
        "{edited}"
    );
    let (err, cfg_edited) = c.call("target_config", json!({"path": work}));
    assert!(!err, "{cfg_edited}");
    let eq2 = cfg_edited["targets"][0]["drivers"][0]["equipment"].as_array().unwrap().iter().find(|e| e["name"] == "PLC_Smoke2").unwrap();
    assert_eq!(eq2["scan_group_details"][0]["name"], "PLC_Smoke2_Fast", "{eq2}");
    assert_eq!(eq2["scan_group_details"][0]["scan_rate_ms"], 100, "{eq2}");

    // 5. vdz_equipment_remove (dry_run y escritura real).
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

/// Alarmas numéricas (analógicas) vía `vdz_variable_edit`: `add`, `set` (actualizar y quitar límite con `null`) y `delete_alarm`.
#[test]
fn smoke_numeric_alarms() {
    let mut c = Client::start();
    let (_, inst) = c.call("vijeo_installations", json!({}));
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("sin Vijeo: se omite");
        return;
    }

    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
    if !corpus.is_file() {
        eprintln!("sin corpus McpCarpetas.vdz: se omite");
        return;
    }

    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-num-alarms");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let work = dir.join("McpCarpetas_num_alarm.vdz");
    std::fs::copy(&corpus, &work).unwrap();

    // 1. Crear variable REAL con alarma numérica por límites.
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
                    "message": "Temperatura fuera de rango",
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

    // 2. Modificar límites (desactivar hihi con null y subir hi a 85.0).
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
    assert!(v2["extra"].get("AlarmHiHi").is_none(), "hihi debería haberse desactivado: {v2}");

    // 3. Borrar la alarma con delete_alarm.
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

/// Herramientas Wave 6 offline: `vdz_panel_render`, `vdz_diff`, `vdz_doc_export`, `vdz_action_edit`, `vdz_subsystems` y `vdz_security_user_edit`.
#[test]
fn smoke_wave6_offline_tools() {
    let mut c = Client::start();
    let (_, inst) = c.call("vijeo_installations", json!({}));
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("sin Vijeo: se omite");
        return;
    }

    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 61, "se esperaban 61 herramientas MCP, hay {}: {names:?}", names.len());
    for t in [
        "vdz_panel_render",
        "vdz_diff",
        "vdz_doc_export",
        "vdz_action_edit",
        "vdz_subsystems",
        "vdz_security_user_edit",
        "vdz_recipes_edit",
        "vdz_datalogging_edit",
        "vdz_batch",
    ] {
        assert!(names.contains(&t), "falta {t}");
    }

    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-wave6");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 1. vdz_panel_render + vdz_doc_export sobre Compact_Modbus SL_M221_Book.vdz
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
        assert!(r_file.get("svg").is_none(), "include_svg=false no debe devolver svg: {r_file}");
        assert_eq!(r_file["saved_path"].as_str().unwrap(), svg_out.to_string_lossy());
        assert!(std::fs::read_to_string(&svg_out).unwrap().contains("<svg"));

        // Ruta protegida rechazada en save_svg.
        let (err, msg) = c.call(
            "vdz_panel_render",
            json!({"path": modbus, "panel": "Energy", "save_svg": r"C:\Users\Public\Documents\Vijeo-Designer 6.3\Vijeo-Manager\bad.svg"}),
        );
        assert!(err && msg.as_str().unwrap().contains("[refused]"), "{msg}");

        // vdz_doc_export inline y a fichero.
        let (err, doc) = c.call("vdz_doc_export", json!({"path": modbus, "include_scripts": true, "include_xrefs": true}));
        assert!(!err, "{doc}");
        assert!(doc["variable_count"].as_u64().unwrap() > 100 && doc["screen_count"].as_u64().unwrap() > 0, "{doc}");
        assert!(doc["markdown"].as_str().unwrap().starts_with('#'), "{doc}");

        let md_out = dir.join("modbus_docs.md");
        let (err, doc_file) = c.call("vdz_doc_export", json!({"path": modbus, "save_to": md_out}));
        assert!(!err, "{doc_file}");
        assert!(doc_file.get("markdown").is_none(), "con save_to no debe volcar markdown por defecto: {doc_file}");
        assert!(std::fs::read_to_string(&md_out).unwrap().starts_with('#'));

        // vdz_diff idéntico consigo mismo.
        let (err, same) = c.call("vdz_diff", json!({"path_a": modbus, "path_b": modbus}));
        assert!(!err && same["identical"] == true, "{same}");
    }

    // 2. vdz_action_edit, vdz_diff con cambios y vdz_security_user_edit sobre copia de McpCarpetas.vdz
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
    if corpus.is_file() {
        let base_copy = dir.join("McpCarpetas_base.vdz");
        let work = dir.join("McpCarpetas_w6.vdz");
        std::fs::copy(&corpus, &base_copy).unwrap();
        std::fs::copy(&corpus, &work).unwrap();

        // vdz_action_edit (dry_run + escritura real con script compilado + delete).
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

        // vdz_diff detecta la acción añadida frente a la copia original.
        let (err, diff) = c.call("vdz_diff", json!({"path_a": base_copy, "path_b": work}));
        assert!(!err && diff["identical"] == false && diff["summary"]["actions_added"].as_u64().unwrap() >= 1, "{diff}");

        // Eliminar la acción añadida.
        let added_idx = acts["actions"].as_array().unwrap().last().unwrap()["index"].as_u64().unwrap();
        let (err, act_del) = c.call(
            "vdz_action_edit",
            json!({"path": work, "operations": [{"op": "delete_global", "index": added_idx}]}),
        );
        assert!(!err && act_del["written"] == true, "{act_del}");

        // vdz_security_user_edit: dry_run, add, set, lectura con vdz_subsystems, remove.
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

    // 3. vdz_subsystems sobre cosas.SwxCF (si existe en el corpus local).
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

/// Empaqueta un `.SwxCF` suelto en un `.vdz` (ZIP sin compresión) para probar herramientas offline de escritura.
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

/// Modo `--offline-only`: oculta todas las herramientas que requieren Vijeo-Frame UI.
#[test]
fn smoke_offline_only_mode() {
    let mut c = Client::start_with_args(&["--offline-only"]);
    let (_, inst) = c.call("vijeo_installations", json!({}));
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("sin Vijeo: se omite");
        return;
    }
    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 44, "con --offline-only se esperaban 44 herramientas, hay {}: {names:?}", names.len());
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
        assert!(!names.contains(&hidden), "--offline-only no debe exponer {hidden}");
    }
    for kept in ["vdz_batch", "vdz_validate", "vdz_recipes_edit", "vdz_datalogging_edit", "panel_create", "panel_edit", "panel_insert", "variables_import"] {
        assert!(names.contains(&kept), "--offline-only debe conservar {kept}");
    }
}

/// Lote transaccional multi-paso `vdz_batch` (variables + panel_create + panel_insert + actions + validate_after)
/// más `vdz_recipes_edit` y `vdz_datalogging_edit` sobre `cosas.SwxCF` empaquetado como `.vdz`.
#[test]
fn smoke_vdz_batch_and_subsystems_crud() {
    let mut c = Client::start();
    let (_, inst) = c.call("vijeo_installations", json!({}));
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("sin Vijeo: se omite");
        return;
    }

    let dir = std::env::temp_dir().join("vijeo-mcp-smoke-wave7a");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 1. Multi-step atomic vdz_batch sobre McpCarpetas.vdz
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
        assert!(!err, "vdz_batch falló: {res}");
        assert_eq!(res["written"], true, "{res}");
        assert_eq!(res["steps_executed"], 4, "{res}");
        assert_eq!(res["step_summaries"].as_array().unwrap().len(), 4, "{res}");
        assert!(res["validation"].is_object(), "{res}");

        // Verificar que todos los cambios persistieron en el único escrito.
        let (err, vars) = c.call("vdz_variable_list", json!({"path": work, "folder": "BatchTest"}));
        assert!(!err && vars["count"] == 2, "{vars}");
        let (err, objs) = c.call("vdz_panel_objects", json!({"path": work, "panel": "BatchPanel"}));
        assert!(!err && objs["count"].as_u64().unwrap() >= 2, "{objs}");
        let (err, acts) = c.call("vdz_action_list", json!({"path": work}));
        assert!(!err && acts["actions"].as_array().unwrap().iter().any(|a| a["description"] == "BatchGlobalAct"), "{acts}");

        // Rollback atómico: si falla el paso 2, el paso 1 no se escribe en disco.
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
        assert!(err, "debería haber fallado el paso 2: {fail_res}");
        let (err, lk) = c.call("variable_lookup", json!({"path": work, "name": "BatchTest.ShouldNotExist"}));
        assert!(!err && lk["exists"] == false, "el rollback no debió escribir BatchTest.ShouldNotExist: {lk}");
    }

    // 2. vdz_recipes_edit y vdz_datalogging_edit (y pasos batch) sobre cosas.SwxCF empaquetado como .vdz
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

        // También vía vdz_batch (recipes + data_logging en un solo paso atómico).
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

/// Pruebas v1.1.0: `vdz_equipment_add` + variable externa en el nuevo scan group, `VariableEdit::Clone`,
/// `vdz_panel_clone` (base con `panel_id`/`master_panel_id`, popup y master), `target_config_set` `initial_panel_id`
/// y `PanelEditOp::RemapPanelIds`.
#[test]
fn smoke_v110_features() {
    let mut c = Client::start();
    let (_, inst) = c.call("vijeo_installations", json!({}));
    if inst["installations"].as_array().unwrap().is_empty() {
        eprintln!("sin Vijeo: se omite");
        return;
    }

    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpCarpetas.vdz");
    if !corpus.is_file() {
        eprintln!("sin corpus McpCarpetas.vdz: se omite");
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

    // 1. vdz_equipment_add registra el scan group en TagDatabase y permite crear variables External de inmediato.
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

    // 2. VariableEdit::Clone + VariableEdit::AddAlarmGroup (crear grupo y asignar variable con alarma en el mismo lote).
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
                    "description": "Clonada v1.1.0"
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
                        "message": "Fallo v1.1.0",
                        "group": "V110Alarms"
                    }
                }
            ]
        }),
    );
    assert!(!err && v_clone["written"] == true, "{v_clone}");
    let v_copy = v_clone["variables"].as_array().unwrap().iter().find(|v| v["name"] == "V110.SpeedCopy").expect("V110.SpeedCopy");
    assert_eq!(v_copy["address"], "%MW100", "{v_copy}");
    assert_eq!(v_copy["description"], "Clonada v1.1.0", "{v_copy}");
    let v_fault = v_clone["variables"].as_array().unwrap().iter().find(|v| v["name"] == "V110.Fault").expect("V110.Fault");
    assert_eq!(v_fault["extra"]["AlarmGroup"], "V110Alarms", "{v_fault}");
    assert_eq!(v_fault["extra"]["AlarmMessage"], "Fallo v1.1.0", "{v_fault}");

    // 3. vdz_panel_clone: master, base con panel_id + master_panel_id, y popup.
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

    // 4. target_config_set con props.initial_panel_id.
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

    // 5. PanelEditOp::RemapPanelIds sobre EnergyV110 (inserta un Switch con ChangePanel P1 + OpenPopup 10001 y remapea ambos).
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
                        {"op": "change_panel", "panel": "Start"},
                        {"op": "open_popup", "popup": "ComErrorCodes\\Panel1"}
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
    assert!(ch0.contains("remap_panel_ids: 2 acción(es) en 1 botón(es)"), "{remap}");

    // Validación offline tras todas las mutaciones: cero errores nuevos respecto a la línea base.
    let (err, val) = c.call("vdz_validate", json!({"path": work, "include_scripts": false}));
    assert!(!err && val["errors"].as_u64() == Some(baseline_errors), "{val}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "live-vijeo")]
#[test]
fn live_project_roundtrip_over_mcp() {
    let dir = std::env::temp_dir().join("vijeo-mcp-smoke");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let vdz = dir.join("Smoke.vdz");
    let mut c = Client::start();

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
