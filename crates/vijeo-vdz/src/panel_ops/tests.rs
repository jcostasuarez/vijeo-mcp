use std::collections::{BTreeMap, BTreeSet};

use vijeo_core::{PanelEditOp, PanelInsertItem};

use crate::objects::{strings_in, Clip, PanelObjects};
use crate::widgets::bargraph::BarGraph;
use crate::widgets::meter::Meter;
use crate::widgets::smartobj;
use crate::widgets::trend::TrendGraph;

use super::status::{load_tagdb, node_object_id, StatusFlags};
use super::*;

fn no_panels(_: crate::widgets::build::RefKind, p: &str) -> Result<String, String> {
    Err(format!("panel not found: {p}"))
}

fn clip() -> Clip {
    // A standalone Text and a group containing a Rectangle and a Text, as in objects::tests.
    let od = crate::objects::tests_support::sample();
    Clip::parse(&od, Vec::new()).unwrap()
}

/// The sample group converted into a smart object (synthetic tail and animation).
fn smart_clip() -> Clip {
    use crate::widgets::anim::{self, Animation, Extent, SmartObjectAnim};
    let mut c = clip();
    let g = &mut c.objects[0];
    smartobj::write(g, &smartobj::tests::sample(9)).unwrap();
    let a = Animation::SmartObject(SmartObjectAnim { extent: Extent::DEFAULT, enabled: true, item_id: "PRUEBA01".into() });
    g.set_extension(&anim::write_ext(&[a]).unwrap()).unwrap();
    Clip::parse(&c.stream(), Vec::new()).unwrap()
}

#[test]
fn smart_object_properties() {
    let mut c = smart_clip();
    let objs = to_objects(&c);
    let g = &objs[0];
    assert_eq!((g.kind.as_str(), g.smart_object.as_deref()), ("SmartObject", Some("PRUEBA01")));
    assert!(g.strings.is_empty(), "without Java code: {:?}", g.strings);
    let names: Vec<(&str, &str)> = g.properties.iter().map(|p| (p.name.as_str(), p.kind.as_str())).collect();
    assert_eq!(names, [("DayVariable", "variable"), ("Format", "combo"), ("Color", "color"), ("Parent", "parent")]);
    let props: BTreeMap<String, String> = [("DayVariable", "Carpeta.iDia"), ("Format", "yy/mm/dd"), ("Color", "00FF00")].into_iter().map(|(k, v)| (k.into(), v.into())).collect();
    let ops = vec![PanelEditOp::SetProperties { object: "Grupo01".into(), properties: props.clone() }];
    assert_eq!(edit_property_variables(&c, &ops).unwrap(), ["Carpeta.iDia"]);
    let ch = apply(&mut c, &ops, &no_panels).unwrap();
    assert_eq!(ch, ["'Grupo01': Color = 00FF00, DayVariable = Carpeta.iDia, Format = 4"]);
    let g = &to_objects(&Clip::parse(&c.stream(), Vec::new()).unwrap())[0];
    assert_eq!(g.variables, ["Carpeta.iDia"]);
    assert_eq!(g.properties[1].value, "4");
    // Errors: not a smart object, non-existent property, wrong type.
    let bad_ops = |o: &str, k: &str, v: &str| vec![PanelEditOp::SetProperties { object: o.into(), properties: [(k.to_string(), v.to_string())].into() }];
    assert!(apply(&mut c, &bad_ops("Suelto", "X", "1"), &no_panels).unwrap_err().to_string().contains("is not a smart object"));
    assert!(apply(&mut c, &bad_ops("Grupo01", "Nada", "1"), &no_panels).unwrap_err().to_string().contains("does not have property"));
    assert!(apply(&mut c, &bad_ops("Grupo01", "Color", "rojo"), &no_panels).is_err());
    // panel_insert: `properties` target the part's smart object; variables are extracted before pasting.
    let nodes = smart_clip().objects;
    assert_eq!(insert_property_variables(&nodes[..1], &props).unwrap(), ["Carpeta.iDia"]);
    assert!(insert_property_variables(&nodes[1..], &props).unwrap_err().contains("is not a smart object"));
    let item: PanelInsertItem = serde_json::from_value(serde_json::json!({"toolchest": "X\\Y", "x": 50, "y": 60, "properties": {"DayVariable": "Carpeta.iMes"}})).unwrap();
    let ins = prepare_insert(nodes[..1].to_vec(), Vec::new(), &item, "items[0]").unwrap();
    assert_eq!(to_objects(&ins)[0].variables, ["Carpeta.iMes"]);
    assert_eq!(ins.objects[0].rect()[..2], [50, 60]);
}

#[test]
fn lists_objects_with_texts_and_variables() {
    let objs = to_objects(&clip());
    assert_eq!(count(&objs), 4);
    let g = &objs[0];
    assert_eq!((g.kind.as_str(), g.left, g.top, g.width, g.height), ("Group", 5, 35, 310, 147));
    let t = &g.children[1];
    assert_eq!(t.path, "Grupo01/Text07");
    assert_eq!(t.strings, ["Language1", "Date and Time", "abc"]);
    assert_eq!(t.variables, ["Carpeta.xVar"]);
}

#[test]
fn applies_operations_in_order() {
    let mut c = clip();
    let ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
        {"op": "rename", "object": "Text07", "new_name": "Titulo"},
        {"op": "set_text", "object": "Titulo", "old": "Date and Time", "new": "Fecha"},
        {"op": "replace", "object": "Grupo01", "old": "xVar", "new": "xOtra"},
        {"op": "move_to", "object": "Suelto", "x": 10, "y": 220},
        {"op": "resize", "object": "Suelto", "width": 50, "height": 10},
        {"op": "delete", "object": "Grupo01/Rect03"}
    ]))
    .unwrap();
    let changes = apply(&mut c, &ops, &no_panels).unwrap();
    assert_eq!(changes.len(), 6);
    let objs = to_objects(&c);
    assert_eq!(objs[0].children.len(), 1);
    assert_eq!(objs[0].children[0].strings[1], "Fecha");
    assert_eq!(objs[0].children[0].variables, ["Carpeta.xOtra"]);
    assert_eq!((objs[1].left, objs[1].top, objs[1].width, objs[1].height), (10, 220, 50, 10));
    // The group shrinks to fit its remaining child and the anchor updates to the overall top-left.
    assert_eq!((objs[0].left, objs[0].top), (12, 35));
    assert_eq!(c.anchor, (10, 35));
    assert!(Clip::parse(&c.stream(), Vec::new()).is_ok());
}

#[test]
fn rejects_bad_operations() {
    let mut c = clip();
    let one = |v: serde_json::Value| -> Vec<PanelEditOp> { serde_json::from_value(serde_json::json!([v])).unwrap() };
    assert!(apply(&mut c, &one(serde_json::json!({"op": "rename", "object": "Text07", "new_name": "Suelto"})), &no_panels).is_err());
    assert!(apply(&mut c, &one(serde_json::json!({"op": "resize", "object": "Grupo01", "width": 5, "height": 5})), &no_panels).is_err());
    assert!(apply(&mut c, &one(serde_json::json!({"op": "set_text", "object": "Text07", "old": "nada", "new": "x"})), &no_panels).is_err());
    assert!(apply(&mut c, &one(serde_json::json!({"op": "replace", "old": "zzz", "new": "x"})), &no_panels).is_err());
    assert!(apply(&mut c, &one(serde_json::json!({"op": "move", "object": "NoExiste", "dx": 1, "dy": 1})), &no_panels).is_err());
}

#[test]
fn prepares_inserts_and_compares() {
    let c = clip();
    let item: PanelInsertItem = serde_json::from_value(serde_json::json!({"x": 100, "y": 50, "name": "Nuevo", "replace": [{"old": "Hola", "new": "Adiós"}]})).unwrap();
    let ins = prepare_insert(vec![c.objects[1].clone()], Vec::new(), &item, "items[0]").unwrap();
    assert_eq!(ins.anchor, (100, 50));
    let o = &to_objects(&ins)[0];
    assert_eq!((o.name.as_str(), o.left, o.top), ("Nuevo", 100, 50));
    assert_eq!(o.strings[1], "Adiós\nmundo");
    assert!(differences(&ins.objects, &ins.objects).is_empty());
    let mut moved = ins.objects.clone();
    moved[0].shift(5, 5).unwrap();
    assert_eq!(differences(&ins.objects, &moved), ["'Nuevo' ended up at (105, 55) instead of (100, 50)"]);
    let two: PanelInsertItem = serde_json::from_value(serde_json::json!({"x": 0, "y": 0, "name": "X"})).unwrap();
    assert!(prepare_insert(c.objects.clone(), Vec::new(), &two, "items[0]").is_err());
}

#[test]
fn realigns_offset_pastes() {
    // What Vijeo leaves after pasting with its offset: the original group and the Text shifted 10 px.
    let c = clip();
    let want = vec![c.objects[1].clone()];
    let mut got = shifted(&c, 0, 0).unwrap();
    got.objects[1].shift(10, 10).unwrap();
    assert_eq!(differences(&want, &got.objects[1..]).len(), 1);
    assert!(realign(&mut got, 1, &want).unwrap());
    assert!(differences(&want, &got.objects[1..]).is_empty());
    assert_eq!(got.objects[0].rect(), c.objects[0].rect(), "existing objects must not be modified");
    assert!(!realign(&mut got, 1, &want).unwrap());
    assert_eq!(shifted(&c, -5, -5).unwrap().anchor, (0, 30));
}

const MODBUS_VDZ: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz";
const ALARMAS_VDZ: &str = concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\McpAlarmas.vdz");

#[test]
fn offline_edit_base_popup_and_master_panels() {
    let p = std::path::Path::new(MODBUS_VDZ);
    if !p.is_file() {
        return;
    }
    let mut cfb = crate::swx::open_vdz(p).unwrap();
    let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

    // 1. Dry-run on base panel `Energy`: must not modify the CFB.
    let before_go = crate::swx::stream(&mut cfb, "/Targets/Target 1/Component 1/WindowList/BasePanelsList/Panel1/GraphicalObject").unwrap();
    let ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
        {"op": "rename", "object": "Text02", "new_name": "TituloEnergia"},
        {"op": "move", "object": "TituloEnergia", "dx": 5, "dy": 3},
        {"op": "resize", "object": "Rectangle01", "width": 120, "height": 40},
        {"op": "set_colors", "object": "Rectangle01", "fill": "112233", "line": "445566"},
        {"op": "animate", "object": "Rectangle01", "animations": [
            {"type": "visibility", "variable": "xRTCSyncDone"},
            {"type": "color", "variable": "xRTCSyncDone", "on_color": "00FF00", "off_color": "FF0000"}
        ]},
        {"op": "set_actions", "object": "Navi_Energy", "on_touch": [
            {"op": "set", "variable": "xRTCSyncDone"},
            {"op": "change_panel", "panel": "Start"}
        ]}
    ]))
    .unwrap();
    let dry = edit_panel_offline(&mut cfb, 0, Some("base"), "Energy", &ops, true).unwrap();
    assert!(!dry.applied);
    assert_eq!(dry.changes.len(), 6);
    assert_eq!(crate::swx::stream(&mut cfb, "/Targets/Target 1/Component 1/WindowList/BasePanelsList/Panel1/GraphicalObject").unwrap(), before_go);

    // 2. Apply for real + edit text in LangTable and delete an object.
    let read_before = crate::screens::read_panel_objects(&mut cfb, 0, Some("base"), "Energy").unwrap();
    let text02_str = read_before.objects.iter().find(|o| o.name == "Text02").unwrap().strings[0].clone();
    let mut ops2 = ops;
    ops2.push(serde_json::from_value(serde_json::json!({"op": "set_text", "object": "TituloEnergia", "old": text02_str, "new": "Energia Offline"})).unwrap());
    ops2.push(serde_json::from_value(serde_json::json!({"op": "remove_animations", "object": "Rectangle01", "kinds": ["color"]})).unwrap());
    ops2.push(serde_json::from_value(serde_json::json!({"op": "delete", "object": "Text03"})).unwrap());

    let res = edit_panel_offline(&mut cfb, 0, Some("base"), "Energy", &ops2, false).unwrap();
    assert!(res.applied);
    assert_eq!(res.changes.len(), 9);

    // Verify offline read + strict roundtrip + StatusFlags.
    let read_after = crate::screens::read_panel_objects(&mut cfb, 0, Some("base"), "Energy").unwrap();
    let renamed = read_after.objects.iter().find(|o| o.name == "TituloEnergia").unwrap();
    assert_eq!(renamed.strings[0], "Energia Offline");
    assert!(read_after.objects.iter().all(|o| o.name != "Text03"));

    let after_go = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", res.screen.dir)).unwrap();
    PanelObjects::parse(&after_go).unwrap();

    // StatusFlags must include the newly linked `xRTCSyncDone` variable.
    let db = load_tagdb(&mut cfb, 0).unwrap();
    let rtc_id = db.find_var("xRTCSyncDone").unwrap().id;
    let sf_raw = crate::swx::stream(&mut cfb, &format!("{}/StatusFlags", res.screen.dir)).unwrap();
    let sf = StatusFlags::parse(&sf_raw).unwrap();
    assert!(sf.deps.contains(&format!("(1){rtc_id}")), "StatusFlags missing (1){rtc_id}: {:?}", sf.deps);
    assert!(strings_in(&sf.tail, 0).iter().any(|d| d.starts_with("RL:")), "RL dependencies in tail were not preserved: {:?}", strings_in(&sf.tail, 0));
    assert!(res.warnings.is_empty());

    // 3. Edit a popup in the same project.
    let all = crate::screens::list_screens(&mut cfb, 0, false);
    if let Some(pop) = all.iter().find(|s| s.group == crate::screens::POPUP) {
        let pop_objs = crate::screens::read_panel_objects(&mut cfb, 0, Some("popup"), &pop.path()).unwrap();
        if let Some(first) = pop_objs.objects.first() {
            let pop_ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
                {"op": "move", "object": first.name, "dx": 2, "dy": 2}
            ]))
            .unwrap();
            let pop_res = edit_panel_offline(&mut cfb, 0, Some("popup"), &pop.path(), &pop_ops, false).unwrap();
            assert!(pop_res.applied);
            assert_eq!(pop_res.objects[0].left, first.left + 2);
        }
    }

    // 4. Edit a master panel if one exists.
    if let Some(mst) = all.iter().find(|s| s.group == crate::screens::MASTER) {
        let mst_objs = crate::screens::read_panel_objects(&mut cfb, 0, Some("master"), &mst.path()).unwrap();
        if let Some(first) = mst_objs.objects.first() {
            let mst_ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
                {"op": "move", "object": first.name, "dx": 1, "dy": 1}
            ]))
            .unwrap();
            let mst_res = edit_panel_offline(&mut cfb, 0, Some("master"), &mst.path(), &mst_ops, false).unwrap();
            assert!(mst_res.applied);
        }
    }

    // 5. Global validation: 0 broken links and no new errors in vdz_validate.
    let streams = crate::swx::all_streams(&mut cfb);
    let target_streams: Vec<_> = streams.into_iter().filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/")).collect();
    let u = crate::usage::scan(&db, &target_streams);
    assert!(u.broken.is_empty(), "broken links after offline edit: {:?}", u.broken);
    assert!(u.references["xRTCSyncDone"].iter().any(|loc| loc.contains("Panel «Energy»")), "xRTCSyncDone in Energy: {:?}", u.references.get("xRTCSyncDone"));

    let after_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
    assert_eq!(after_val.errors, before_val.errors, "new errors in validate_cfb: {:?}", after_val.diagnostics);
}

#[test]
fn offline_edit_smart_object_properties() {
    let p = std::path::Path::new(MODBUS_VDZ);
    if !p.is_file() {
        return;
    }
    let mut cfb = crate::swx::open_vdz(p).unwrap();
    let ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
        {"op": "set_properties", "object": "Date_Display_3D_01", "properties": {
            "DayVariable": "MyController.DateAndTime.iGetRTCSec"
        }}
    ]))
    .unwrap();
    let res = edit_panel_offline(&mut cfb, 0, Some("base"), "DateAndTime", &ops, false).unwrap();
    assert!(res.applied);
    let so = res.objects.iter().find(|o| o.name == "Date_Display_3D_01").unwrap();
    assert!(so.variables.iter().any(|v| v == "MyController.DateAndTime.iGetRTCSec"), "{:?}", so.variables);

    let db = load_tagdb(&mut cfb, 0).unwrap();
    let streams = crate::swx::all_streams(&mut cfb);
    let target_streams: Vec<_> = streams.into_iter().filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/")).collect();
    let u = crate::usage::scan(&db, &target_streams);
    assert!(u.broken.is_empty(), "broken links after offline set_properties: {:?}", u.broken);
}

#[test]
fn offline_insert_all_widgets_and_from_panel() {
    let p = std::path::Path::new(MODBUS_VDZ);
    if !p.is_file() {
        return;
    }
    let mut cfb = crate::swx::open_vdz(p).unwrap();
    let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

    let items: Vec<PanelInsertItem> = serde_json::from_value(serde_json::json!([
        {
            "create": {
                "type": "switch",
                "label": "Arranque",
                "on_touch": [
                    {"op": "set", "variable": "xRTCSyncDone"},
                    {"op": "word_set", "variable": "MyController.DateAndTime.iGetRTCSec", "value": "5"},
                    {"op": "change_panel", "panel": "Start"}
                ],
                "lamp": "xRTCSyncDone",
                "on_color": "00FF00",
                "off_color": "808080"
            },
            "visibility": "xRTCSyncDone",
            "x": 20, "y": 20, "name": "BtnOffline"
        },
        {
            "create": {
                "type": "lamp",
                "variable": "xRTCSyncDone",
                "on_label": "ON",
                "off_label": "OFF"
            },
            "x": 100, "y": 20, "name": "LampOffline"
        },
        {
            "create": {
                "type": "numeric_display",
                "variable": "MyController.DateAndTime.iGetRTCSec",
                "input": true, "min": "0", "max": "59"
            },
            "x": 160, "y": 20, "name": "NumOffline"
        },
        {
            "create": {
                "type": "string_display",
                "variable": "sRefStringForComErrCodes",
                "length": 16
            },
            "x": 240, "y": 20, "name": "StrOffline"
        },
        {
            "create": {"type": "text", "text": "Linea 1\nLinea 2", "color": "FFFFFF", "background": "000000"},
            "x": 20, "y": 60, "name": "TxtOffline"
        },
        {
            "create": {"type": "rectangle", "fill": "336699", "line": "FFFFFF", "corner": 4},
            "x": 20, "y": 100, "width": 80, "height": 30, "name": "RectOffline",
            "animations": [
                {"type": "visibility", "variable": "xRTCSyncDone"},
                {"type": "fill", "variable": "MyController.DateAndTime.iGetRTCSec", "min": 0.0, "max": 59.0}
            ]
        },
        {
            "create": {"type": "ellipse", "fill": "FF8000"},
            "x": 120, "y": 100, "name": "EllOffline"
        },
        {
            "create": {"type": "line", "end_x": 220, "end_y": 130, "arrows": "end"},
            "x": 170, "y": 100, "name": "LineOffline"
        },
        {
            "from_panel": "Energy",
            "object": "Text02",
            "x": 20, "y": 160,
            "name": "CopiaEnergy"
        }
    ]))
    .unwrap();

    // Dry run first.
    let dry = insert_panel_offline(&mut cfb, 0, Some("base"), "Alarms", &items, None, true).unwrap();
    assert!(!dry.applied);
    assert_eq!(dry.changes.len(), 9);

    // Real insertion.
    let res = insert_panel_offline(&mut cfb, 0, Some("base"), "Alarms", &items, None, false).unwrap();
    assert!(res.applied);
    assert_eq!(res.changes.len(), 9);

    // Verify strict roundtrip and non-zero unique ObjectIDs.
    let go = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", res.screen.dir)).unwrap();
    let po = PanelObjects::parse(&go).unwrap();
    let mut oids = BTreeSet::new();
    for (_, n) in &po.objects {
        let oid = node_object_id(n);
        assert!(oid > 0, "null ObjectID on {}", n.name());
        assert!(oids.insert(oid), "duplicate ObjectID {oid}");
    }

    // Verify offline read with texts resolved in LangTable.
    let read = crate::screens::read_panel_objects(&mut cfb, 0, Some("base"), "Alarms").unwrap();
    assert_eq!(read.objects.iter().find(|o| o.name == "BtnOffline").unwrap().strings.first().map(String::as_str), Some("Arranque"));
    let lamp_strs = &read.objects.iter().find(|o| o.name == "LampOffline").unwrap().strings;
    assert!(lamp_strs.iter().any(|s| s == "OFF") && lamp_strs.iter().any(|s| s == "ON"), "{lamp_strs:?}");
    assert_eq!(read.objects.iter().find(|o| o.name == "TxtOffline").unwrap().strings.first().map(String::as_str), Some("Linea 1\nLinea 2"));
    assert!(read.objects.iter().any(|o| o.name == "CopiaEnergy"));
    assert!(res.warnings.is_empty());
    assert!(!res.notes.is_empty());

    // Verify usage::scan (0 broken links) and vdz_validate (0 new errors).
    let db = load_tagdb(&mut cfb, 0).unwrap();
    let streams = crate::swx::all_streams(&mut cfb);
    let target_streams: Vec<_> = streams.into_iter().filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/")).collect();
    let u = crate::usage::scan(&db, &target_streams);
    assert!(u.broken.is_empty(), "broken links after offline insertion: {:?}", u.broken);
    assert!(u.references["xRTCSyncDone"].iter().any(|l| l.contains("Panel «Alarms» › Switch «BtnOffline»")));
    assert!(u.references["xRTCSyncDone"].iter().any(|l| l.contains("Panel «Alarms» › Lamp «LampOffline»")));
    assert!(u.references["MyController.DateAndTime.iGetRTCSec"].iter().any(|l| l.contains("Panel «Alarms» › DataDisplay «NumOffline»")));
    assert!(u.references["MyController.DateAndTime.iGetRTCSec"].iter().any(|l| l.contains("Panel «Alarms» › Rectangle «RectOffline»")));

    let after_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
    assert_eq!(after_val.errors, before_val.errors, "new errors in validate_cfb: {:?}", after_val.diagnostics);

    // Toolchest is explicitly rejected in offline mode.
    let tc_item: Vec<PanelInsertItem> = serde_json::from_value(serde_json::json!([
        {"toolchest": "Demo\\Part001", "x": 10, "y": 10}
    ]))
    .unwrap();
    assert!(insert_panel_offline(&mut cfb, 0, Some("base"), "Alarms", &tc_item, None, false).unwrap_err().contains("Toolchest"));

    // Test insertion into an initially empty panel in `McpAlarmas.vdz`.
    let ap = std::path::Path::new(ALARMAS_VDZ);
    if ap.is_file() {
        let mut acfb = crate::swx::open_vdz(ap).unwrap();
        let simple: Vec<PanelInsertItem> = serde_json::from_value(serde_json::json!([
            {"create": {"type": "text", "text": "Hola McpAlarmas"}, "x": 10, "y": 10, "name": "Titulo1"},
            {"create": {"type": "rectangle", "fill": "00FF00"}, "x": 10, "y": 40, "name": "Caja1"}
        ]))
        .unwrap();
        let ares = insert_panel_offline(&mut acfb, 0, Some("base"), "Panel1", &simple, None, false).unwrap();
        assert!(ares.applied);
        assert_eq!(ares.objects.len(), 2);
        let aread = crate::screens::read_panel_objects(&mut acfb, 0, Some("base"), "Panel1").unwrap();
        assert!(aread.objects[0].strings.iter().any(|s| s == "Hola McpAlarmas"), "{:?}", aread.objects[0].strings);
        assert!(aread.objects[0].strings.iter().any(|s| s.starts_with("font=")), "{:?}", aread.objects[0].strings);
    }
}

#[test]
fn offline_insert_bargraph_meter_arc_polyline_polygon() {
    let p = std::path::Path::new(MODBUS_VDZ);
    if !p.is_file() {
        return;
    }
    let mut cfb = crate::swx::open_vdz(p).unwrap();
    let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

    let items: Vec<PanelInsertItem> = serde_json::from_value(serde_json::json!([
        {
            "create": {
                "type": "bar_graph",
                "variable": "MyController.DateAndTime.iGetRTCSec",
                "min": "0",
                "max": "59",
                "direction": "right",
                "fill_color": "00CC00",
                "back_color": "202020",
                "line_color": "FFFFFF",
                "minor_divisions": 5,
                "bar_width_pct": 90
            },
            "x": 20, "y": 20, "width": 180, "height": 50,
            "name": "BarSec",
            "visibility": "xRTCSyncDone"
        },
        {
            "create": {
                "type": "meter",
                "variable": "MyController.DateAndTime.iGetRTCSec",
                "min": "0",
                "max": "59",
                "start_angle": 210,
                "end_angle": 330,
                "needle_color": "FF0000",
                "scale_color": "222222",
                "back_color": "F0F0F0"
            },
            "x": 220, "y": 20, "width": 140, "height": 140,
            "name": "MeterSec"
        },
        {
            "create": {
                "type": "arc",
                "start_angle": 45.0,
                "end_angle": 270.0,
                "line_color": "00FFFF",
                "back_color": "000000",
                "line_width": 3.0
            },
            "x": 380, "y": 20, "width": 90, "height": 90,
            "name": "Arc01"
        },
        {
            "create": {
                "type": "polyline",
                "points": [[20.0, 120.0], [80.0, 160.0], [140.0, 120.0]],
                "line_color": "FFAA00",
                "line_width": 2.0,
                "arrows": "end"
            },
            "x": 20, "y": 120,
            "name": "PolyLine01"
        },
        {
            "create": {
                "type": "polygon",
                "points": [[160.0, 120.0], [210.0, 120.0], [185.0, 170.0], [160.0, 120.0]],
                "fill_color": "3366CC",
                "line_color": "FFFFFF",
                "line_width": 2.0
            },
            "x": 160, "y": 120,
            "name": "Polygon01"
        }
    ]))
    .unwrap();

    let res = insert_panel_offline(&mut cfb, 0, Some("base"), "Alarms", &items, None, false).unwrap();
    assert!(res.applied);
    assert_eq!(res.changes.len(), 5);

    // Strict PanelObjects::parse roundtrip + unique ObjectIDs + disk save_flags = 0.
    let go = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", res.screen.dir)).unwrap();
    let po = PanelObjects::parse(&go).unwrap();
    let mut oids = BTreeSet::new();
    for (_, n) in &po.objects {
        let oid = node_object_id(n);
        assert!(oid > 0, "null ObjectID on {}", n.name());
        assert!(oids.insert(oid), "duplicate ObjectID {oid}");
    }
    let bg_node = po.objects.iter().find(|(_, n)| n.name() == "BarSec").unwrap().1.clone();
    let bg = BarGraph::parse(bg_node.class_data()).unwrap();
    assert_eq!(bg.save_flags, 0);
    assert_eq!(bg.write(), bg_node.class_data());
    assert_eq!(bg.variable_name().as_deref(), Some("MyController.DateAndTime.iGetRTCSec"));
    assert!(bg.variable.raw.contains(":1."), "BarGraph OID resolved: {}", bg.variable.raw);

    let m_node = po.objects.iter().find(|(_, n)| n.name() == "MeterSec").unwrap().1.clone();
    let m = Meter::parse(m_node.class_data()).unwrap();
    assert_eq!(m.save_flags, 0);
    assert_eq!(m.write(), m_node.class_data());
    assert_eq!(m.variable_name().as_deref(), Some("MyController.DateAndTime.iGetRTCSec"));
    assert!(m.variable.raw.contains(":1."), "Meter OID resolved: {}", m.variable.raw);

    // screens::read_panel_objects sees all 5 new widgets cleanly.
    let read = crate::screens::read_panel_objects(&mut cfb, 0, Some("base"), "Alarms").unwrap();
    for (name, kind) in [
        ("BarSec", "BarGraph"),
        ("MeterSec", "Meter"),
        ("Arc01", "Arc"),
        ("PolyLine01", "Polyline"),
        ("Polygon01", "Polygon"),
    ] {
        let obj = read.objects.iter().find(|o| o.name == name).unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(obj.kind, kind, "{name}");
    }

    // StatusFlags includes the bound variable OIDs.
    let db = load_tagdb(&mut cfb, 0).unwrap();
    let sec_id = db.find_var("MyController.DateAndTime.iGetRTCSec").unwrap().id;
    let rtc_id = db.find_var("xRTCSyncDone").unwrap().id;
    let sf_raw = crate::swx::stream(&mut cfb, &format!("{}/StatusFlags", res.screen.dir)).unwrap();
    let sf = StatusFlags::parse(&sf_raw).unwrap();
    assert!(sf.deps.contains(&format!("(1){sec_id}")), "StatusFlags missing (1){sec_id}: {:?}", sf.deps);
    assert!(sf.deps.contains(&format!("(1){rtc_id}")), "StatusFlags missing (1){rtc_id}: {:?}", sf.deps);

    // usage::scan: 0 broken links and both BarGraph & Meter variable references found.
    let streams = crate::swx::all_streams(&mut cfb);
    let target_streams: Vec<_> = streams.into_iter().filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/")).collect();
    let u = crate::usage::scan(&db, &target_streams);
    assert!(u.broken.is_empty(), "broken links after offline insertion: {:?}", u.broken);
    assert!(
        u.references["MyController.DateAndTime.iGetRTCSec"]
            .iter()
            .any(|l| l.contains("Panel «Alarms» › BarGraph «BarSec»")),
        "{:?}",
        u.references.get("MyController.DateAndTime.iGetRTCSec")
    );
    assert!(
        u.references["MyController.DateAndTime.iGetRTCSec"]
            .iter()
            .any(|l| l.contains("Panel «Alarms» › Meter «MeterSec»")),
        "{:?}",
        u.references.get("MyController.DateAndTime.iGetRTCSec")
    );

    // vdz_validate::validate_cfb: 0 new errors.
    let after_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
    assert_eq!(after_val.errors, before_val.errors, "new errors in validate_cfb: {:?}", after_val.diagnostics);
}

#[test]
fn offline_insert_trend_graph_and_status_flags() {
    let p = std::path::Path::new(MODBUS_VDZ);
    if !p.is_file() {
        return;
    }
    let mut cfb = crate::swx::open_vdz(p).unwrap();
    let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

    let items: Vec<PanelInsertItem> = serde_json::from_value(serde_json::json!([
        {
            "create": {
                "type": "trend_graph",
                "channels": [
                    {"variable": "MyController.DateAndTime.iGetRTCSec", "color": "FF0000", "min": 0.0, "max": 60.0, "line_width": 2.0},
                    {"variable": "xRTCSyncDone", "color": "00FF00", "min": 0.0, "max": 1.0}
                ],
                "min": 0.0,
                "max": 60.0,
                "num_samples": 240,
                "scroll": 12,
                "plate_color": "101010",
                "border_color": "E0E0E0",
                "description": "Tendencia RTC"
            },
            "x": 20, "y": 40, "width": 420, "height": 220,
            "name": "TrendRTC"
        }
    ]))
    .unwrap();

    let res = insert_panel_offline(&mut cfb, 0, Some("base"), "Alarms", &items, None, false).unwrap();
    assert!(res.applied);
    assert_eq!(res.changes.len(), 1);

    // Exact binary roundtrip of PanelObjects and TrendGraph::parse.
    let go = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", res.screen.dir)).unwrap();
    let po = PanelObjects::parse(&go).unwrap();
    let tg_node = po.objects.iter().find(|(_, n)| n.name() == "TrendRTC").unwrap().1.clone();
    assert_eq!(tg_node.kind(), "TrendGraph");
    let tg = TrendGraph::parse(tg_node.class_data()).unwrap();
    assert_eq!(tg.write(), tg_node.class_data());
    assert_eq!(tg.active_channels(), 2);
    assert_eq!(tg.num_samples, 240);
    assert_eq!(tg.scroll, 12);
    assert_eq!(tg.description, "Tendencia RTC");
    assert_eq!(tg.variables(), vec!["MyController.DateAndTime.iGetRTCSec", "xRTCSyncDone"]);
    assert!(tg.channels[0].variable.raw.contains(":1."), "ch0 OID resolved: {}", tg.channels[0].variable.raw);
    assert!(tg.channels[1].variable.raw.contains(":1."), "ch1 OID resolved: {}", tg.channels[1].variable.raw);
    assert_eq!(tg.channels[0].style.line_width, 2.0);
    assert_eq!(tg.channels[0].style.line_fore_color.0, 0x0000_00FF);
    assert!(!tg.channels[2].is_enabled());

    // StatusFlags must record the channel OIDs.
    let db = load_tagdb(&mut cfb, 0).unwrap();
    let sec_id = db.find_var("MyController.DateAndTime.iGetRTCSec").unwrap().id;
    let rtc_id = db.find_var("xRTCSyncDone").unwrap().id;
    let sf_raw = crate::swx::stream(&mut cfb, &format!("{}/StatusFlags", res.screen.dir)).unwrap();
    let sf = StatusFlags::parse(&sf_raw).unwrap();
    assert!(sf.deps.contains(&format!("(1){sec_id}")), "StatusFlags missing (1){sec_id}: {:?}", sf.deps);
    assert!(sf.deps.contains(&format!("(1){rtc_id}")), "StatusFlags missing (1){rtc_id}: {:?}", sf.deps);

    // screens::read_panel_objects and usage::scan.
    let read = crate::screens::read_panel_objects(&mut cfb, 0, Some("base"), "Alarms").unwrap();
    let obj = read.objects.iter().find(|o| o.name == "TrendRTC").expect("TrendRTC");
    assert_eq!(obj.kind, "TrendGraph");

    let streams = crate::swx::all_streams(&mut cfb);
    let target_streams: Vec<_> = streams.into_iter().filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/")).collect();
    let u = crate::usage::scan(&db, &target_streams);
    assert!(u.broken.is_empty(), "broken links after inserting TrendGraph: {:?}", u.broken);
    assert!(
        u.references["MyController.DateAndTime.iGetRTCSec"]
            .iter()
            .any(|l| l.contains("Panel «Alarms» › TrendGraph «TrendRTC»")),
        "{:?}",
        u.references.get("MyController.DateAndTime.iGetRTCSec")
    );

    // Channels inserted without `logging_group` trigger exactly Error 1392 (and no other error).
    let after_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
    let non_1392_errors = after_val
        .diagnostics
        .iter()
        .filter(|d| d.severity == crate::vdz_validate::DiagnosticSeverity::Error && d.code != Some(1392))
        .count();
    assert_eq!(non_1392_errors, before_val.errors, "new errors other than 1392: {:?}", after_val.diagnostics);
    assert!(
        after_val.diagnostics.iter().any(|d| d.code == Some(1392) && d.message.contains("xRTCSyncDone")),
        "expected Error 1392 for xRTCSyncDone: {:?}",
        after_val.diagnostics
    );
}

#[test]
fn offline_set_master_panel_roundtrip() {
    let p = std::path::Path::new(MODBUS_VDZ);
    if !p.is_file() {
        return;
    }
    let mut cfb = crate::swx::open_vdz(p).unwrap();
    let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

    let all = crate::screens::list_screens(&mut cfb, 0, false);
    let Some(master) = all.iter().find(|s| s.group == crate::screens::MASTER) else {
        return;
    };
    let base = all.iter().find(|s| s.group == crate::screens::BASE && s.name == "Energy").unwrap();
    let (_, mpm_before) = crate::screens::MasterPanelManager::load(&mut cfb, 0).unwrap();
    let orig_master = mpm_before.master_of(base.id);

    // 1. Dry-run does not modify MasterPanelManagerStream.
    let dry_ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
        {"op": "set_master_panel", "master_panel_id": null}
    ]))
    .unwrap();
    let dry = edit_panel_offline(&mut cfb, 0, Some("base"), "Energy", &dry_ops, true).unwrap();
    assert!(!dry.applied);
    let (_, mpm_after_dry) = crate::screens::MasterPanelManager::load(&mut cfb, 0).unwrap();
    assert_eq!(mpm_after_dry.master_of(base.id), orig_master);

    // 2. Unlink master panel.
    let res_unlink = edit_panel_offline(&mut cfb, 0, Some("base"), "Energy", &dry_ops, false).unwrap();
    assert!(res_unlink.applied);
    let (_, mpm_unlinked) = crate::screens::MasterPanelManager::load(&mut cfb, 0).unwrap();
    assert_eq!(mpm_unlinked.master_of(base.id), None);

    // 3. Re-link to the master panel.
    let link_ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
        {"op": "set_master_panel", "master_panel_id": master.id}
    ]))
    .unwrap();
    let res_link = edit_panel_offline(&mut cfb, 0, Some("base"), "Energy", &link_ops, false).unwrap();
    assert!(res_link.applied);
    let (_, mpm_linked) = crate::screens::MasterPanelManager::load(&mut cfb, 0).unwrap();
    assert_eq!(mpm_linked.master_of(base.id), Some(master.id));

    // 4. Errors: non-existent master_panel_id and non-base group (popup/master).
    let bad_id: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
        {"op": "set_master_panel", "master_panel_id": 9999999}
    ]))
    .unwrap();
    assert!(edit_panel_offline(&mut cfb, 0, Some("base"), "Energy", &bad_id, false).is_err());
    assert!(edit_panel_offline(&mut cfb, 0, Some("master"), &master.name, &link_ops, false).is_err());

    // 5. Global validation with no new errors.
    let after_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
    assert_eq!(after_val.errors, before_val.errors, "new errors in validate_cfb: {:?}", after_val.diagnostics);
}

#[test]
fn offline_insert_alarm_summary_resolves_group_and_lang_table() {
    let p = std::path::Path::new(MODBUS_VDZ);
    if !p.is_file() {
        return;
    }
    let mut cfb = crate::swx::open_vdz(p).unwrap();
    let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();

    // 1. Insert AlarmSummary with explicit group and with omitted group (auto-resolves the target's first group).
    let items: Vec<PanelInsertItem> = serde_json::from_value(serde_json::json!([
        {
            "create": {
                "type": "alarm_summary",
                "alarm_group": "AlarmCategory1",
                "show_buttons": true,
                "show_column_titles": true,
                "double_line": false,
                "back_color": "F8F8F8",
                "title_text_color": "FFFFFF",
                "title_back_color": "202020",
                "active_back_color": "FFCCCC",
                "unack_back_color": "FFFF00"
            },
            "x": 10, "y": 100, "width": 440, "height": 180,
            "name": "AlarmView01"
        },
        {
            "create": { "type": "alarm_summary" },
            "x": 10, "y": 290, "width": 300, "height": 120,
            "name": "AlarmViewDefault"
        }
    ]))
    .unwrap();

    let res = insert_panel_offline(&mut cfb, 0, Some("base"), "Alarms", &items, None, false).unwrap();
    assert!(res.applied);
    assert_eq!(res.changes.len(), 2);

    // 2. Verify strict on-disk binary roundtrip, alarm_group_id=3, and LangTable.
    let go = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", res.screen.dir)).unwrap();
    let po = PanelObjects::parse(&go).unwrap();
    let node = po.objects.iter().find(|(_, n)| n.name() == "AlarmView01").unwrap().1.clone();
    assert_eq!(node.kind(), "AlarmSummary");
    let a = crate::widgets::alarm_summary::AlarmSummary::parse(node.class_data()).unwrap();
    assert_eq!(a.write(), node.class_data());
    assert_eq!(a.alarm_group_name, "AlarmCategory1");
    let db = super::status::load_tagdb(&mut cfb, 0).unwrap();
    let groups = crate::widgets::smartobj::alarm_group_name_ids_with_cfb(
        &mut cfb, &super::status::comp_dir_of(&res.screen.dir), &db,
    );
    assert!(groups.contains(&(a.group_name_id(), a.alarm_group_name.clone())));
    assert!(a.clip_alarm_group.is_none());
    assert_eq!(a.column_title.font.save_flags, 0);
    assert_eq!(a.message_font.save_flags, 0);
    assert_eq!(a.back_color.0, 0x00F8_F8F8);
    assert_eq!(a.active_color.back_color.0, 0x00CC_CCFF);

    let (_, lang_res) = crate::langdb::load(&mut cfb, 0).unwrap();
    let lang = lang_res.unwrap();
    let titles: Vec<String> = a
        .columns
        .iter()
        .filter_map(|c| c.title.as_ref().and_then(|t| lang.text(t.string_id)).map(str::to_owned))
        .collect();
    assert_eq!(titles, vec!["State", "Date", "Message", "Time"]);

    // 3. The second AlarmSummary (without alarm_group) automatically resolved the target's first group.
    let node2 = po.objects.iter().find(|(_, n)| n.name() == "AlarmViewDefault").unwrap().1.clone();
    let a2 = crate::widgets::alarm_summary::AlarmSummary::parse(node2.class_data()).unwrap();
    assert!(!a2.alarm_group_name.is_empty());
    assert!(groups.contains(&(a2.group_name_id(), a2.alarm_group_name.clone())));

    // 4. Non-existent alarm group is rejected with a suggestion.
    let bad: Vec<PanelInsertItem> = serde_json::from_value(serde_json::json!([
        {"create": {"type": "alarm_summary", "alarm_group": "AlarmCategory99"}, "x": 0, "y": 0}
    ]))
    .unwrap();
    let err = insert_panel_offline(&mut cfb, 0, Some("base"), "Alarms", &bad, None, false).unwrap_err();
    assert!(err.contains("does not exist") && err.contains("AlarmCategory1"), "{err}");

    // 5. Global validation with no new errors.
    let after_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
    assert_eq!(after_val.errors, before_val.errors, "new errors in validate_cfb: {:?}", after_val.diagnostics);
}

#[test]
fn offline_z_order_and_group_ungroup_preserve_coords_ids_and_validate() {
    let p = std::path::Path::new(MODBUS_VDZ);
    if !p.is_file() {
        return;
    }
    let mut cfb = crate::swx::open_vdz(p).unwrap();
    let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
    let all = crate::screens::list_screens(&mut cfb, 0, false);
    let base = all.iter().find(|s| s.group == crate::screens::BASE).unwrap().clone();

    // Insert 4 known sibling shapes on top of the panel so we can test Z-order & grouping deterministically.
    let items: Vec<PanelInsertItem> = serde_json::from_value(serde_json::json!([
        {"create": {"type": "rectangle"}, "x": 10, "y": 10, "width": 40, "height": 30, "name": "ZObjA"},
        {"create": {"type": "rectangle"}, "x": 60, "y": 20, "width": 50, "height": 40, "name": "ZObjB"},
        {"create": {"type": "ellipse"},   "x": 120, "y": 5, "width": 30, "height": 30, "name": "ZObjC"},
        {"create": {"type": "text", "text": "Lbl"}, "x": 20, "y": 80, "width": 70, "height": 20, "name": "ZObjD"}
    ]))
    .unwrap();
    insert_panel_offline(&mut cfb, 0, Some("base"), &base.name, &items, None, false).unwrap();

    let go_path = format!("{}/GraphicalObject", base.dir);
    let root_names = |cfb: &mut Cfb| -> Vec<String> {
        let po = PanelObjects::parse(&crate::swx::stream(cfb, &go_path).unwrap()).unwrap();
        po.objects.iter().map(|(_, n)| n.name()).collect()
    };

    // Record original ObjectIDs and rects for ZObjA/B/C/D.
    let orig_po = PanelObjects::parse(&crate::swx::stream(&mut cfb, &go_path).unwrap()).unwrap();
    let orig_info = |name: &str| -> (u32, [i32; 4]) {
        let (_, n) = orig_po.objects.iter().find(|(_, n)| n.name() == name).unwrap();
        (node_object_id(n), n.rect())
    };
    let (id_a, rect_a) = orig_info("ZObjA");
    let (id_b, rect_b) = orig_info("ZObjB");
    let (id_c, rect_c) = orig_info("ZObjC");

    // 1. Z-order dry_run does not mutate the stream.
    let before_names = root_names(&mut cfb);
    let dry = send_to_back(&mut cfb, 0, Some("base"), &base.name, "ZObjD", true).unwrap();
    assert!(!dry.applied);
    assert_eq!(root_names(&mut cfb), before_names);

    // 2. send_to_back / bring_to_front / move_forward / move_backward at panel root.
    send_to_back(&mut cfb, 0, Some("base"), &base.name, "ZObjD", false).unwrap();
    let names = root_names(&mut cfb);
    assert_eq!(names.first().map(String::as_str), Some("ZObjD"));
    // Boundary no-op at back.
    let noop = send_to_back(&mut cfb, 0, Some("base"), &base.name, "ZObjD", false).unwrap();
    assert!(noop.changes[0].contains("unchanged"), "{:?}", noop.changes);

    move_forward(&mut cfb, 0, Some("base"), &base.name, "ZObjD", false).unwrap();
    assert_eq!(root_names(&mut cfb)[1], "ZObjD");

    move_backward(&mut cfb, 0, Some("base"), &base.name, "ZObjD", false).unwrap();
    assert_eq!(root_names(&mut cfb)[0], "ZObjD");

    bring_to_front(&mut cfb, 0, Some("base"), &base.name, "ZObjD", false).unwrap();
    assert_eq!(root_names(&mut cfb).last().map(String::as_str), Some("ZObjD"));

    // 3. Group ZObjA, ZObjB, ZObjC with explicit name.
    let gres = group(
        &mut cfb,
        0,
        Some("base"),
        &base.name,
        &["ZObjA".into(), "ZObjB".into(), "ZObjC".into()],
        Some("TestGroup01"),
        false,
    )
    .unwrap();
    assert!(gres.applied);

    let grouped_po = PanelObjects::parse(&crate::swx::stream(&mut cfb, &go_path).unwrap()).unwrap();
    let (_, gnode) = grouped_po.objects.iter().find(|(_, n)| n.name() == "TestGroup01").unwrap();
    assert!(gnode.is_group());
    assert_eq!(gnode.kind(), "Group");
    // Union bounding box of A([10,10,49,39]), B([60,20,109,59]), C([120,5,149,34]) => [10,5,149,59].
    let expected_union = [
        rect_a[0].min(rect_b[0]).min(rect_c[0]),
        rect_a[1].min(rect_b[1]).min(rect_c[1]),
        rect_a[2].max(rect_b[2]).max(rect_c[2]),
        rect_a[3].max(rect_b[3]).max(rect_c[3]),
    ];
    assert_eq!(gnode.rect(), expected_union);
    // On-disk plain v9 group tail must be 20 zero bytes, and fresh ObjectID > max old ObjectID.
    if let crate::objects::Node::Group { children, tail, .. } = gnode {
        assert_eq!(tail.as_slice(), &[0u8; 20]);
        let child_names: Vec<String> = children.iter().map(|(_, c)| c.name()).collect();
        assert_eq!(child_names, vec!["ZObjA", "ZObjB", "ZObjC"]);
        assert_eq!((node_object_id(&children[0].1), children[0].1.rect()), (id_a, rect_a));
        assert_eq!((node_object_id(&children[1].1), children[1].1.rect()), (id_b, rect_b));
        assert_eq!((node_object_id(&children[2].1), children[2].1.rect()), (id_c, rect_c));
    } else {
        panic!("expected Node::Group");
    }

    // 4. Z-order inside the group!
    bring_to_front(&mut cfb, 0, Some("base"), &base.name, "TestGroup01/ZObjA", false).unwrap();
    let after_inner_z = PanelObjects::parse(&crate::swx::stream(&mut cfb, &go_path).unwrap()).unwrap();
    let (_, g2) = after_inner_z.objects.iter().find(|(_, n)| n.name() == "TestGroup01").unwrap();
    let inner_names: Vec<String> = g2.children().iter().map(|(_, c)| c.name()).collect();
    assert_eq!(inner_names, vec!["ZObjB", "ZObjC", "ZObjA"]);

    // 5. Nested group with auto-generated name inside TestGroup01.
    let nested = group(
        &mut cfb,
        0,
        Some("base"),
        &base.name,
        &["TestGroup01/ZObjB".into(), "TestGroup01/ZObjC".into()],
        None,
        false,
    )
    .unwrap();
    assert!(nested.changes[0].contains("GroupObject"), "{:?}", nested.changes);

    // 6. Error cases: <2 objects, duplicate object, non-siblings, duplicate name, non-group ungroup.
    assert!(group(&mut cfb, 0, Some("base"), &base.name, &["ZObjD".into()], None, false).is_err());
    assert!(group(&mut cfb, 0, Some("base"), &base.name, &["ZObjD".into(), "ZObjD".into()], None, false).is_err());
    assert!(group(&mut cfb, 0, Some("base"), &base.name, &["ZObjD".into(), "TestGroup01/ZObjA".into()], None, false).is_err());
    assert!(group(&mut cfb, 0, Some("base"), &base.name, &["ZObjD".into(), "TestGroup01".into()], Some("ZObjD"), false).is_err());
    assert!(ungroup(&mut cfb, 0, Some("base"), &base.name, "ZObjD", false).is_err());

    // 7. Ungroup TestGroup01 and verify children return to root in Z-order.
    let ures = ungroup(&mut cfb, 0, Some("base"), &base.name, "TestGroup01", false).unwrap();
    assert!(ures.applied);
    let after_ungroup = root_names(&mut cfb);
    assert!(!after_ungroup.contains(&"TestGroup01".to_owned()));
    assert!(after_ungroup.contains(&"ZObjA".to_owned()));

    // 8. Global validation must report 0 new errors.
    let after_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
    assert_eq!(after_val.errors, before_val.errors, "new errors in validate_cfb: {:?}", after_val.diagnostics);
}

#[test]
fn offline_extended_set_properties_alignment_lines_and_touch_animation() {
    let p = std::path::Path::new(MODBUS_VDZ);
    if !p.is_file() {
        return;
    }
    let mut cfb = crate::swx::open_vdz(p).unwrap();
    let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
    let db = load_tagdb(&mut cfb, 0).unwrap();
    let all = crate::screens::list_screens(&mut cfb, 0, false);
    let base = all.iter().find(|s| s.group == crate::screens::BASE).unwrap().clone();
    let other_base = all.iter().find(|s| s.group == crate::screens::BASE && s.id != base.id).cloned();

    // Pick a writable BOOL (prop::TYPE omitted) and integer variable from TagDb.
    let var_type_name = |v: &crate::tagdb::Var| -> &str {
        match v.props.iter().find(|p| p.id == crate::tagdb::prop::TYPE).and_then(crate::tagdb::Prop::int) {
            None => "BOOL",
            Some(c) => crate::tagdb::simple_type(c).unwrap_or(""),
        }
    };
    let bool_var = db
        .vars
        .iter()
        .find(|v| !v.name.starts_with('_') && var_type_name(v) == "BOOL")
        .unwrap()
        .clone();
    let int_var = db
        .vars
        .iter()
        .find(|v| !v.name.starts_with('_') && matches!(var_type_name(v), "INT" | "DINT" | "UINT" | "UDINT"))
        .unwrap()
        .clone();

    let items: Vec<PanelInsertItem> = serde_json::from_value(serde_json::json!([
        {"create": {"type": "text", "text": "Title"}, "x": 10, "y": 10, "width": 100, "height": 24, "name": "ExtTxt"},
        {"create": {"type": "rectangle"}, "x": 10, "y": 40, "width": 80, "height": 40, "name": "ExtRect"},
        {"create": {"type": "line", "end_x": 120, "end_y": 90}, "x": 10, "y": 90, "name": "ExtLine"},
        {"create": {"type": "ellipse"}, "x": 140, "y": 40, "width": 40, "height": 40, "name": "ExtCirc"},
        {"create": {"type": "numeric_display", "variable": int_var.name}, "x": 10, "y": 110, "width": 80, "height": 28, "name": "ExtDisp"},
        {"create": {"type": "switch", "label": "Btn", "on_touch": [{"op": "toggle", "variable": bool_var.name}]}, "x": 10, "y": 150, "width": 80, "height": 32, "name": "ExtSw"},
        {"create": {"type": "lamp", "variable": bool_var.name, "label": "Lmp"}, "x": 100, "y": 150, "width": 80, "height": 32, "name": "ExtLamp"},
        {"create": {"type": "bar_graph", "variable": int_var.name}, "x": 200, "y": 10, "width": 60, "height": 100, "name": "ExtBar"},
        {"create": {"type": "meter", "variable": int_var.name}, "x": 270, "y": 10, "width": 90, "height": 90, "name": "ExtMeter"}
    ]))
    .unwrap();
    insert_panel_offline(&mut cfb, 0, Some("base"), &base.name, &items, None, false).unwrap();

    // Also inject an Image node into the panel to test TouchAnimation on Image.
    let go_path = format!("{}/GraphicalObject", base.dir);
    {
        use crate::objects::{guid_bytes, Node, EMPTY_EXTENSION};
        use crate::widgets::image::{Image, ImagePayload, GUID_IMAGE};
        use crate::widgets::shapes::Color;
        let mut po = PanelObjects::parse(&crate::swx::stream(&mut cfb, &go_path).unwrap()).unwrap();
        let img = Image {
            version: 15,
            original_path: "icon.bmp".into(),
            trans_flags: 0,
            mode_flags: 0x18,
            format_flags: 0x84,
            extra_flags: 0x0C,
            reserved: 0,
            color_depth: 8,
            transparent_color: Color(0),
            save_flags: 0,
            payload: ImagePayload::None,
            tail_flags: 0,
            tail_byte: 0,
            emf_transparent_color: Color(0),
        };
        let node = Node::new_leaf(
            guid_bytes(GUID_IMAGE).unwrap(),
            "ExtImg",
            [200, 130, 48, 48],
            &EMPTY_EXTENSION,
            &img.write(),
        )
        .unwrap();
        po.objects.push(([0xDD; 16], node));
        crate::swx::write_stream(&mut cfb, &go_path, &po.stream()).unwrap();
    }

    let touch_bit = format!("bit_toggle:{}", bool_var.name);
    let touch_panel = other_base
        .as_ref()
        .map(|s| format!("change_panel:{}", s.name))
        .unwrap_or_else(|| format!("word_set:{}=1", int_var.name));
    let ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
        {"op": "set_properties", "object": "ExtTxt",  "properties": {"text_align": "bottom_right", "line_width": "2", "line_style": "dash"}},
        {"op": "set_properties", "object": "ExtRect", "properties": {"line_width": "3", "line_style": "dash_dot", "touch_action": touch_bit}},
        {"op": "set_properties", "object": "ExtLine", "properties": {"line_width": "4", "line_style": "dot", "arrows": "both"}},
        {"op": "set_properties", "object": "ExtCirc", "properties": {"line_width": "5", "line_style": "invisible"}},
        {"op": "set_properties", "object": "ExtDisp", "properties": {"text_align": "left"}},
        {"op": "set_properties", "object": "ExtSw",   "properties": {"h_align": "right", "v_align": "top"}},
        {"op": "set_properties", "object": "ExtLamp", "properties": {"text_align": "bottom_left"}},
        {"op": "set_properties", "object": "ExtBar",  "properties": {"h_align": "left"}},
        {"op": "set_properties", "object": "ExtMeter","properties": {"v_align": "bottom"}},
        {"op": "set_properties", "object": "ExtImg",  "properties": {"touch_action": touch_panel, "touch_buzzer": "false"}}
    ]))
    .unwrap();
    let res = edit_panel_offline(&mut cfb, 0, Some("base"), &base.name, &ops, false).unwrap();
    assert!(res.applied);
    assert_eq!(res.changes.len(), 10);

    // Verify binary state on disk.
    let po = PanelObjects::parse(&crate::swx::stream(&mut cfb, &go_path).unwrap()).unwrap();
    let find_node = |name: &str| po.objects.iter().find(|(_, n)| n.name() == name).unwrap().1.clone();
    let txt = crate::widgets::shapes::Text::parse(find_node("ExtTxt").class_data()).unwrap();
    assert_eq!((txt.h_align, txt.v_align, txt.line_width, txt.line_style), (2, 2, 2, 1));
    let rect_node = find_node("ExtRect");
    let rect = crate::widgets::shapes::Rectangle::parse(rect_node.class_data()).unwrap();
    assert_eq!((rect.line_width, rect.line_style), (3.0, 3));
    let rect_ta = crate::widgets::action::touch::TouchAnimation::from_node(&rect_node).unwrap().unwrap();
    assert!(rect_ta.enable_touch);
    assert_eq!(rect_ta.rows.len(), 1);
    let img_node = find_node("ExtImg");
    let img_ta = crate::widgets::image::touch_animation(&img_node).unwrap().unwrap();
    assert!(img_ta.enable_touch);
    assert!(!img_ta.touch_buzzer);
    assert_eq!(img_ta.rows.len(), 1);

    // Verify word_wrap is explicitly rejected.
    let bad_ww: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
        {"op": "set_properties", "object": "ExtTxt", "properties": {"word_wrap": "true"}}
    ]))
    .unwrap();
    assert!(edit_panel_offline(&mut cfb, 0, Some("base"), &base.name, &bad_ww, false).unwrap_err().contains("word_wrap"));

    // Verify StatusFlags contains bool_var OID and usage::scan reports 0 broken links.
    let sf = StatusFlags::parse(&crate::swx::stream(&mut cfb, &format!("{}/StatusFlags", base.dir)).unwrap()).unwrap();
    assert!(sf.deps.contains(&format!("(1){}", bool_var.id)), "StatusFlags missing bool_var: {:?}", sf.deps);

    let streams = crate::swx::all_streams(&mut cfb);
    let target_streams: Vec<_> = streams
        .into_iter()
        .filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/"))
        .collect();
    let u = crate::usage::scan(&db, &target_streams);
    assert!(u.broken.is_empty(), "broken links: {:?}", u.broken);

    let after_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
    assert_eq!(after_val.errors, before_val.errors, "new errors in validate_cfb: {:?}", after_val.diagnostics);
}

#[test]
fn offline_insert_native_list_message_and_image_display_resolves_oids_and_validates() {
    let p = std::path::Path::new(MODBUS_VDZ);
    if !p.is_file() {
        return;
    }
    let mut cfb = crate::swx::open_vdz(p).unwrap();
    let before_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
    let db = load_tagdb(&mut cfb, 0).unwrap();
    let all = crate::screens::list_screens(&mut cfb, 0, false);
    let base = all.iter().find(|s| s.group == crate::screens::BASE).unwrap().clone();

    let var_type_name = |v: &crate::tagdb::Var| -> &str {
        match v.props.iter().find(|p| p.id == crate::tagdb::prop::TYPE).and_then(crate::tagdb::Prop::int) {
            None => "BOOL",
            Some(c) => crate::tagdb::simple_type(c).unwrap_or(""),
        }
    };
    let int_var = db
        .vars
        .iter()
        .find(|v| !v.name.starts_with('_') && matches!(var_type_name(v), "INT" | "DINT" | "UINT" | "UDINT"))
        .unwrap()
        .clone();
    let bool_var = db
        .vars
        .iter()
        .find(|v| !v.name.starts_with('_') && var_type_name(v) == "BOOL")
        .unwrap()
        .clone();
    let bad_type_var = db
        .vars
        .iter()
        .find(|v| !v.name.starts_with('_') && matches!(var_type_name(v), "REAL" | "STRING"))
        .cloned();

    let mut msg_spec = crate::widgets::nativelist::NativeListSpec::message_display(&int_var.name, 4, "TextRes01", "ColorRes01");
    msg_spec.visibility = Some(bool_var.name.clone());
    msg_spec.h_align = 0;
    msg_spec.v_align = 2;

    let img_spec = crate::widgets::nativelist::NativeListSpec::image_display(&int_var.name, 2, "ImgRes01");

    let items = vec![
        OfflineNativeListInsert {
            spec: msg_spec,
            x: 20,
            y: 20,
            width: Some(160),
            height: Some(36),
            name: Some("MsgDispTest".into()),
        },
        OfflineNativeListInsert {
            spec: img_spec,
            x: 200,
            y: 20,
            width: Some(64),
            height: Some(64),
            name: None,
        },
    ];

    // 1. Dry-run succeeds without modifying GraphicalObject.
    let go_path = format!("{}/GraphicalObject", base.dir);
    let before_go = crate::swx::stream(&mut cfb, &go_path).unwrap();
    let dry = insert_native_lists_offline(&mut cfb, 0, Some("base"), &base.name, &items, true).unwrap();
    assert!(!dry.applied);
    assert_eq!(crate::swx::stream(&mut cfb, &go_path).unwrap(), before_go);

    // 2. Real insertion writes both widgets, resolves OIDs, updates StatusFlags.
    let res = insert_native_lists_offline(&mut cfb, 0, Some("base"), &base.name, &items, false).unwrap();
    assert!(res.applied);
    assert_eq!(res.changes.len(), 2);

    let po = PanelObjects::parse(&crate::swx::stream(&mut cfb, &go_path).unwrap()).unwrap();
    let (_, msg_node) = po.objects.iter().find(|(_, n)| n.name() == "MsgDispTest").unwrap();
    assert_eq!(msg_node.kind(), "NativeList");
    let nl = crate::widgets::nativelist::NativeList::parse(msg_node.class_data()).unwrap();
    assert_eq!(nl.write(), msg_node.class_data());
    assert_eq!(nl.save_flags, 0);
    assert_eq!(nl.list_kind, 0);
    assert_eq!(nl.num_states, 4);
    assert_eq!((nl.h_align, nl.v_align), (0, 2));
    assert!(nl.variable.raw.contains(&format!(":1.{},", int_var.id)), "raw={}", nl.variable.raw);
    assert!(nl.visibility.as_ref().unwrap().raw.contains(&format!(":1.{},", bool_var.id)));

    // 3. Edit alignment of the inserted NativeList via offline SetProperties.
    let align_ops: Vec<PanelEditOp> = serde_json::from_value(serde_json::json!([
        {"op": "set_properties", "object": "MsgDispTest", "properties": {"text_align": "top_right"}}
    ]))
    .unwrap();
    edit_panel_offline(&mut cfb, 0, Some("base"), &base.name, &align_ops, false).unwrap();
    let po2 = PanelObjects::parse(&crate::swx::stream(&mut cfb, &go_path).unwrap()).unwrap();
    let (_, msg_node2) = po2.objects.iter().find(|(_, n)| n.name() == "MsgDispTest").unwrap();
    let nl2 = crate::widgets::nativelist::NativeList::parse(msg_node2.class_data()).unwrap();
    assert_eq!((nl2.h_align, nl2.v_align), (2, 0));

    // 4. StatusFlags and usage scan.
    let sf = StatusFlags::parse(&crate::swx::stream(&mut cfb, &format!("{}/StatusFlags", base.dir)).unwrap()).unwrap();
    assert!(sf.deps.contains(&format!("(1){}", int_var.id)));
    assert!(sf.deps.contains(&format!("(1){}", bool_var.id)));
    let streams = crate::swx::all_streams(&mut cfb);
    let target_streams: Vec<_> = streams
        .into_iter()
        .filter(|(k, _)| k.replace('\\', "/").starts_with("/Targets/Target 1/"))
        .collect();
    let u = crate::usage::scan(&db, &target_streams);
    assert!(u.broken.is_empty(), "broken links: {:?}", u.broken);

    // 5. Reject unknown variable and REAL/STRING variable (Error 4340) cleanly.
    let bad_items = vec![OfflineNativeListInsert {
        spec: crate::widgets::nativelist::NativeListSpec::message_display("NoSuchVar999", 2, "", ""),
        x: 0,
        y: 0,
        width: None,
        height: None,
        name: None,
    }];
    assert!(insert_native_lists_offline(&mut cfb, 0, Some("base"), &base.name, &bad_items, false).is_err());
    if let Some(rv) = bad_type_var {
        let bad_type = vec![OfflineNativeListInsert {
            spec: crate::widgets::nativelist::NativeListSpec::message_display(&rv.name, 2, "", ""),
            x: 0,
            y: 0,
            width: None,
            height: None,
            name: None,
        }];
        let err = insert_native_lists_offline(&mut cfb, 0, Some("base"), &base.name, &bad_type, false).unwrap_err();
        assert!(err.contains("4340"), "expected Error 4340 for {}, got {err}", rv.name);
    }

    // 6. Global validation reports 0 new errors.
    let after_val = crate::vdz_validate::validate_cfb(&mut cfb, None, &crate::vdz_validate::ValidateOptions::default()).unwrap();
    assert_eq!(after_val.errors, before_val.errors, "new errors in validate_cfb: {:?}", after_val.diagnostics);
}

#[test]
fn pure_panel_objects_z_order_group_and_smart_object_ungroup_guard() {
    let sc = smart_clip();
    let mut po = PanelObjects {
        version: 2,
        objects: sc.objects.into_iter().map(|n| ([0u8; 16], n)).collect(),
        footer: vec![0, 0, 0, 0, 0],
    };
    // Grupo01 is a SmartObject: must refuse ungroup and child reordering.
    let err = ungroup_panel_object(&mut po, "Grupo01").unwrap_err();
    assert!(err.contains("SmartObject"), "{err}");
    let err2 = reorder_panel_object(&mut po, "Grupo01/Rect03", ZOrderOp::BringToFront).unwrap_err();
    assert!(err2.contains("SmartObject"), "{err2}");

    // Group the SmartObject and Suelto into a plain Group, reorder, then ungroup back.
    let gname = group_panel_objects(&mut po, &["Grupo01".into(), "Suelto".into()], None).unwrap();
    assert_eq!(gname, "GroupObject01");
    assert_eq!(po.objects.len(), 1);
    reorder_panel_object(&mut po, "GroupObject01/Grupo01", ZOrderOp::BringToFront).unwrap();
    let children = ungroup_panel_object(&mut po, "GroupObject01").unwrap();
    assert_eq!(children, vec!["Suelto", "Grupo01"]);
    assert_eq!(po.objects.len(), 2);
    // Strict binary stream roundtrip.
    let roundtrip = PanelObjects::parse(&po.stream()).unwrap();
    assert_eq!(roundtrip.objects.len(), 2);
}

#[test]
fn seed_counter_follows_variable_length_panel_properties() {
    use crate::screens::{list_screens, panel_object_counter, WindowObjectProps};
    use crate::swx::{open_vdz, stream, write_stream};
    let seed = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/seed_project.vdz"));
    let mut cfb = open_vdz(seed).unwrap();
    let dir = list_screens(&mut cfb, 0, false).into_iter().find(|s| s.name == "Panel1").unwrap().dir;
    let path = format!("{dir}/WindowObject");
    let mut props = WindowObjectProps::parse(&stream(&mut cfb, &path).unwrap()).unwrap();
    props.description = "Moved P0 panel".into();
    props.security_group = "Supervisors".into();
    let original = props.encode();
    write_stream(&mut cfb, &path, &original).unwrap();
    let item: PanelInsertItem = serde_json::from_value(serde_json::json!({
        "name": "Next", "x": 10, "y": 10, "width": 100, "height": 40,
        "create": {"type":"switch", "label":"GO", "on_touch":[{"op":"change_panel","panel":"Panel1"}]}
    })).unwrap();
    insert_panel_offline(&mut cfb, 0, None, "Panel1", &[item], None, false).unwrap();
    let mut expected = original;
    let at = expected.len() - props.tail_after_security.len() + 41;
    expected[at..at + 4].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(stream(&mut cfb, &path).unwrap(), expected);
    props.description = "Descripción 🚦".into();
    props.function_keys_raw.splice(0..2, [1, 0, 2, 0, 0, 0]);
    props.tail_after_security[41..45].copy_from_slice(&73u32.to_le_bytes());
    assert_eq!(panel_object_counter(&props.encode()).unwrap().1, 73);
    props.tail_after_security[16] ^= 1;
    assert_eq!(panel_object_counter(&props.encode()), None);
    props.tail_after_security.truncate(45);
    assert_eq!(panel_object_counter(&props.encode()), None);
}

#[test]
fn seed_insert_persists_style_and_counter_and_detects_missing_registry() {
    use crate::swx::{open_vdz, stream, write_stream};
    use crate::screens::{list_screens, panel_object_counter};
    use crate::vdz_validate::{validate_cfb, ValidateOptions};
    let seed = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/seed_project.vdz"));
    let mut cfb = open_vdz(seed).unwrap();
    let dir = list_screens(&mut cfb, 0, false).into_iter().find(|s| s.name == "Panel1").unwrap().dir;
    let panel = format!("{dir}/WindowObject");
    let style = format!("{}/NativePartStorage/NativePartStream", comp_dir_of(&dir));
    let mut original = stream(&mut cfb, &panel).unwrap();
    let (at, _) = panel_object_counter(&original).unwrap();
    original[at..at + 4].copy_from_slice(&40u32.to_le_bytes());
    write_stream(&mut cfb, &panel, &original).unwrap();
    let item = |name: &str| -> PanelInsertItem {
        serde_json::from_value(serde_json::json!({
            "name": name, "x": 10, "y": 10, "width": 100, "height": 40,
            "create": {"type":"switch", "label":"GO", "on_touch":[{"op":"change_panel","panel":"Panel1"}]}
        })).unwrap()
    };
    let insert = |c: &mut Cfb, name: &str, dry| insert_panel_offline(c, 0, None, "Panel1", &[item(name)], None, dry);
    insert(&mut cfb, "First", true).unwrap();
    assert_eq!(stream(&mut cfb, &panel).unwrap(), original);
    assert!(stream(&mut cfb, &style).is_none());
    insert(&mut cfb, "First", false).unwrap();
    original[at..at + 4].copy_from_slice(&41u32.to_le_bytes());
    assert_eq!(stream(&mut cfb, &panel).unwrap(), original);
    let go = format!("{dir}/GraphicalObject");
    let nodes = PanelObjects::parse(&stream(&mut cfb, &go).unwrap()).unwrap();
    assert_eq!(max_object_id(&nodes), 41);
    let raw = stream(&mut cfb, &style).unwrap();
    native_parts::NativeParts::parse(&raw).unwrap().check("Switch_0001", 1).unwrap();
    // Rename the real native style in both streams to reproduce a sparse registry.
    let mut copy = open_vdz(seed).unwrap();
    insert(&mut copy, "First", false).unwrap();
    for path in [&go, &style] {
        let mut bytes = stream(&mut copy, path).unwrap();
        let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
        let key = utf16("Switch_0001");
        let start = bytes.windows(key.len()).position(|w| w == key).unwrap();
        bytes[start..start + key.len()].copy_from_slice(&utf16("Switch_0050"));
        write_stream(&mut copy, path, &bytes).unwrap();
    }
    crate::screens::clone_panel(&mut copy, 0, "Panel1", "Clone26", None, false).unwrap();
    let registry = stream(&mut copy, &style).unwrap();
    native_parts::NativeParts::parse(&registry).unwrap().check("Switch_0050", 1).unwrap();
    assert_eq!(u32::from_le_bytes(registry[8..12].try_into().unwrap()), 2);
    copy.remove_stream(&style).unwrap();
    let err = crate::screens::clone_panel(&mut copy, 0, "Panel1", "Invalid26", None, false).err().unwrap();
    assert!(err.contains("Switch_0050"), "{err}");
    let report = |c: &mut Cfb| validate_cfb(c, None, &ValidateOptions::default()).unwrap();
    assert!(!report(&mut cfb).diagnostics.iter().any(|d| d.code == Some(99015)));
    original[at..at + 4].copy_from_slice(&0u32.to_le_bytes());
    write_stream(&mut cfb, &panel, &original).unwrap();
    assert!(report(&mut cfb).diagnostics.iter().any(|d| d.code == Some(99013)));
    insert(&mut cfb, "Second", false).unwrap();
    assert_eq!(panel_object_counter(&stream(&mut cfb, &panel).unwrap()).unwrap().1, 42);
    let updated = stream(&mut cfb, &style).unwrap();
    assert_eq!(updated.len(), raw.len());
    assert_eq!(&updated[8..12], &2u32.to_le_bytes());
    original[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    write_stream(&mut cfb, &panel, &original).unwrap();
    assert!(insert(&mut cfb, "Overflow", false).is_err());
    assert_eq!(stream(&mut cfb, &style).unwrap(), updated);
    cfb.remove_stream(&style).unwrap();
    assert!(report(&mut cfb).diagnostics.iter().any(|d| d.code == Some(99015)));
}
