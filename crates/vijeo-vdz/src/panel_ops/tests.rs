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
                    {"op": "word_set", "variable": "MyController.DateAndTime.iGetRTCSec", "value": "5"}
                ],
                "on_release": [{"op": "change_panel", "panel": "Start"}],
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
                "alarm_low": 10,
                "alarm_high": 90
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
