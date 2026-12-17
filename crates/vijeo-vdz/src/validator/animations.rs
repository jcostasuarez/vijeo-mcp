//! Typed CArchive animation checks. Only inspect fields selected by their enable flags.
use super::{
    bindings,
    catalog::Severity::{self, Error, Warning},
    writes::{self, Mode},
};
use crate::objects::Node;
use crate::tagdb::TagDb;
use crate::widgets::action::touch::{TouchAnimation, TouchOp, TouchPopupPosition, TouchPopupTarget, TouchWordSource};
use crate::widgets::anim::{self, Animation, Kind};
use crate::widgets::expr::{comparison::Formula, Expr};
use std::collections::BTreeSet;

type Report<'a> = dyn FnMut(Severity, u32, String) + 'a;

fn expression(e: anim::Expr, db: &TagDb, emit: &mut Report<'_>) {
    if !e.placeholders.is_empty() || e.raw.contains('$') {
        return;
    }
    if e.raw.trim().is_empty() {
        emit(Warning, 99040, "Active animation field has no source expression.".into());
        return;
    }
    // Color state values and some range constants legitimately have no build.
    let compiled = e.valid_build == 0 && !e.build.trim().is_empty();
    if !compiled && e.raw.trim().parse::<f64>().is_err() {
        emit(Warning, 99040, format!("Animation build unavailable (ValidBuild {}). Verify in Designer.", e.valid_build));
    }
    if let Some(source) = Formula::source(&e.raw) {
        for name in source.names {
            // A bad local member index/name is reported by 99039. A missing root
            // variable must still be reported, including in mixed expressions.
            let known_parent = name.rsplit_once('.').is_some_and(|(p, _)| db.declared_type(p).is_some());
            if db.declared_type(&name).is_none() && !name.starts_with('_') && !(known_parent && e.raw.contains("{T,3:1.")) {
                emit(Error, 99041, format!("Animation variable '{name}' is absent from the selected target."));
            }
        }
    }
    // Move decoded values into the common binding checker. Never serialize this
    // view as a widget. Ignore stale build buffers on uncompiled expressions.
    let view = Expr {
        raw: e.raw,
        compiled: if compiled { e.build } else { String::new() },
        compiled2: if compiled { e.cfg_build } else { String::new() },
        kind: 0,
        l24: e.data_type,
        l28: e.expr_type,
        l2c: if compiled { e.literal_type } else { 0 },
        lists: [e.used_tags, e.cg_dependence, e.cg_array_quality, e.cg_single_quality, e.array_tags, e.real_array_tags, e.array_index],
        l30: e.last_validated_type,
        flags: e.ph_flags as u8,
        placeholders: e.placeholders,
    };
    bindings::check(&view, db, emit);
}

fn touch(data: &[u8], db: &TagDb, emit: &mut Report) -> Result<(), String> {
    let touch = TouchAnimation::parse(data)?;
    if !touch.enable_touch {
        return Ok(());
    }
    for (i, row) in touch.rows.into_iter().enumerate() {
        let word_value = match &row.op {
            TouchOp::Word { source: TouchWordSource::Expr(e), .. } => Some(e.ui_string()),
            TouchOp::Word { source: TouchWordSource::Constant(v), .. } => Some(v.clone()),
            _ => None,
        };
        let mut field = |key: &str, e: anim::Expr| {
            let mut report = |s, c, m: String| emit(s, c, format!("[Touch.Row{}.{key}] {m}", i + 1));
            let mode = match key {
                "BitDestination" => Some(Mode::Bit),
                "WordDestination" => Some(Mode::Word),
                _ => None,
            };
            if let Some(mode) = mode {
                writes::native(&e.ui_string(), mode, word_value.as_deref(), &writes::resolver(db), &mut report);
            }
            expression(e, db, &mut report);
        };
        if let Some(e) = row.condition {
            field("Condition", e);
        }
        match row.op {
            TouchOp::Bit { dest, .. } => field("BitDestination", dest),
            TouchOp::Word { dest, source, .. } => {
                field("WordDestination", dest);
                if let TouchWordSource::Expr(e) = source {
                    field("Source", e);
                }
            }
            TouchOp::PopupPanel { target, position, .. } => {
                if let TouchPopupTarget::ByWindowName { panel_id_expr, .. } = target {
                    field("PanelID", panel_id_expr);
                }
                if let Some(TouchPopupPosition::AtPosition { x, y }) = position {
                    field("X", x);
                    field("Y", y);
                }
            }
            TouchOp::Unknown(id) => return Err(format!("unknown operation {id} in row {}", i + 1)),
            TouchOp::Script { source, .. } => writes::script(&source, false, &writes::resolver(db), &mut |l, p, s, c, m| {
                emit(s, c, format!("[Touch.Row{}.Script {l}:{p}] {m}", i + 1))
            }),
            TouchOp::Special(_) => {}
        }
    }
    Ok(())
}

pub(crate) fn check_node(node: &Node, db: &TagDb, mut emit: impl FnMut(Severity, u32, String)) {
    let Some(bytes) = node.extension() else { return };
    let animations = match anim::parse_ext(bytes) {
        Ok(v) => v,
        Err(e) => return emit(Warning, 99006, format!("Could not read animation manager: {e}")),
    };
    let mut seen = BTreeSet::new();
    for a in animations {
        if !seen.insert(a.guid()) {
            emit(Error, 99042, format!("Duplicate animation class {}.", anim::guid_str(&a.guid())));
        }
        let mut visit = |name: &str, e: anim::Expr| {
            let mut report = |sev, code, msg: String| emit(sev, code, format!("[{name}] {msg}"));
            if name == "Value.Input" || name == "Value.InputStatus" {
                writes::input(&e.ui_string(), &mut report);
            }
            expression(e, db, &mut report);
        };
        match a {
            Animation::Visibility(v) => {
                if v.visible {
                    visit("Visibility.Control", v.visible_expr);
                }
                if v.blink {
                    visit("Visibility.Blink", v.blink_expr);
                }
            }
            Animation::Color(c) => {
                for (name, t) in [("Fore", c.fore), ("Back", c.back), ("Line", c.line)] {
                    if !t.enable {
                        continue;
                    }
                    visit(&format!("Color.{name}.Control"), t.control);
                    for (i, row) in t.rows.into_iter().enumerate() {
                        visit(&format!("Color.{name}.State{}", i + 1), row.value);
                    }
                }
                if c.enable {
                    visit("Color.StateControl", c.ctrl_tag);
                }
            }
            Animation::Position(p) => {
                for (axis, t) in [("Vertical", p.vertical), ("Horizontal", p.horizontal)] {
                    if t.enable {
                        for (name, e) in
                            [("Control", t.control), ("From", t.value_from), ("To", t.value_to), ("Start", t.pos_start), ("End", t.pos_end)]
                        {
                            visit(&format!("Position.{axis}.{name}"), e);
                        }
                    }
                }
            }
            Animation::Size(s) => {
                for (axis, t) in [("Vertical", s.vertical), ("Horizontal", s.horizontal)] {
                    if t.enable {
                        for (name, e) in
                            [("Control", t.control), ("From", t.value_from), ("To", t.value_to), ("Min", t.size_min), ("Max", t.size_max)]
                        {
                            visit(&format!("Size.{axis}.{name}"), e);
                        }
                    }
                }
            }
            Animation::Fill(f) => {
                for (axis, t) in [("Vertical", f.vertical), ("Horizontal", f.horizontal)] {
                    if t.enable {
                        for (name, e) in
                            [("Control", t.control), ("From", t.value_from), ("To", t.value_to), ("Min", t.fill_min), ("Max", t.fill_max)]
                        {
                            visit(&format!("Fill.{axis}.{name}"), e);
                        }
                    }
                }
            }
            Animation::Rotate(r) => {
                if r.enable {
                    visit("Rotate.Control", r.control);
                    visit("Rotate.Start", r.angle_start);
                    visit("Rotate.End", r.angle_end);
                    visit("Rotate.From", r.value_from);
                    visit("Rotate.To", r.value_to);
                }
            }
            Animation::Value(v) => {
                if v.enable {
                    visit(if v.input_mode { "Value.Input" } else { "Value.Expression" }, v.value_expr);
                    if v.input_status {
                        visit("Value.InputStatus", v.input_status_tag);
                    }
                    if v.interlock {
                        visit("Value.Interlock", v.interlock_tag);
                    }
                    if !v.expr4.is_empty() {
                        visit("Value.Expr4", v.expr4);
                    }
                }
            }
            Animation::SmartObject(_) => {} // Only an item ID, no expression.
            Animation::Raw { guid, data } => {
                let reason = if Kind::from_guid(&guid) == Some(Kind::Touch) {
                    touch(&data, db, &mut emit).err()
                } else {
                    Animation::typed(&guid, &data).err()
                };
                if let Some(reason) = reason {
                    emit(Warning, 99006, format!("Animation {} was not fully checked: {reason}", anim::guid_str(&guid)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::PanelObjects;
    use crate::validator::rules::hmi::{preflight_widget_node, widget_expressions};
    use crate::widgets::action::touch::{TouchRow, VERSION};
    use crate::widgets::anim::{Color, ColorTarget, Extent, Fill, PosAxis, Position, Rotate, Size, SizeAxis, Use, Value, Visibility};
    use crate::{screens, swx, validator, vdz_validate};
    use std::path::Path;

    fn seed() -> (swx::Cfb, TagDb) {
        let mut c = swx::open_vdz(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let mut db =
            TagDb::parse(swx::stream(&mut c, "/Services/TagDatabase").unwrap(), swx::stream(&mut c, "/Services/NameServer").unwrap())
                .unwrap();
        db.select(0).unwrap();
        for (name, ty) in [("ShowA", "BOOL"), ("ShowB", "BOOL"), ("Level", "INT")] {
            db.add_variable(name, ty, &Default::default()).unwrap();
        }
        swx::write_stream(&mut c, "/Services/TagDatabase", &db.b).unwrap();
        swx::write_stream(&mut c, "/Services/NameServer", &db.ns).unwrap();
        (c, db)
    }

    fn node(bytes: &[u8]) -> Node {
        Node::new_leaf(anim::guid("{3BE64A91-D329-4653-9891-AA4EE97464C2}"), "Tank", [0, 0, 40, 50], bytes, &[]).unwrap()
    }

    fn findings(db: &TagDb, bytes: &[u8]) -> Vec<(Severity, u32, String)> {
        let n = node(bytes);
        let mut out = Vec::new();
        check_node(&n, db, |s, c, m| out.push((s, c, m)));
        assert_eq!(n.extension().unwrap(), bytes);
        assert!(widget_expressions(&n).is_empty());
        out
    }

    #[test]
    fn serialized_visibility_reaches_preflight_and_both_validators_once() {
        let (mut c, db) = seed();
        let streams = swx::all_streams(&mut c).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        let dir = &screens::screens(&streams).into_iter().find(|s| s.group != screens::MASTER).unwrap().dir;
        for broken in [false, true] {
            let mut vis = Visibility::when(anim::Expr::parse_cond("Level > 80").unwrap());
            if broken {
                vis.visible_expr.build = vis.visible_expr.build.replace('>', "<");
            }
            let bytes = anim::write_ext(&[Animation::Visibility(vis)]).unwrap();
            let n = node(&bytes);
            let before = preflight_widget_node("Panel", &n, &db, &Default::default());
            if broken {
                assert!(before.unwrap_err().contains("99034"));
            } else {
                before.unwrap();
            }
            let po = PanelObjects { version: 1, objects: vec![([0; 16], n)], footer: Vec::new() };
            swx::write_stream(&mut c, &format!("{dir}/GraphicalObject"), &po.stream()).unwrap();
            let result = validator::collect_cfb(&mut c, None, None).unwrap();
            let found: Vec<_> = result.diagnostics.iter().filter(|d| d.code == 99034).collect();
            assert_eq!(found.len(), usize::from(broken));
            if broken {
                assert!(found[0].line.contains("[Tank] [Visibility.Control]"));
            }
            let report = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
            assert_eq!(report.diagnostics.iter().filter(|d| d.code == Some(99034)).count(), usize::from(broken));
        }
    }

    #[test]
    fn touch_script_checks_only_enabled_writes() {
        let (_, db) = seed();
        let mut ta = TouchAnimation {
            version: VERSION,
            extent: Extent::DEFAULT,
            reverse: false,
            touch_buzzer: true,
            output_buzzer: true,
            enable_touch: false,
            f_select_version: 2,
            rows: vec![TouchRow {
                always_condition: 0,
                condition: None,
                internal_id: 1,
                op: TouchOp::Script { script_type: 0, source: r#"_Hour.write(f()); Level.write("bad");"#.into() },
            }],
        };
        for enabled in [false, true] {
            ta.enable_touch = enabled;
            let mut codes = Vec::new();
            touch(&ta.write(), &db, &mut |_, c, _| codes.push(c)).unwrap();
            assert_eq!(codes, if enabled { vec![99048, 99047] } else { vec![] });
        }
    }

    #[test]
    fn active_axes_color_blink_value_and_touch_report_independent_fields() {
        let (_, db) = seed();
        let mut bad = anim::Expr::var("Level", Use::Int);
        bad.build = "TagDB.ShowA".into();
        let mut color = ColorTarget::discrete("ShowA", Some(0), Some(1));
        color.control.build = "TagDB.ShowB".into();
        let mut val = Value::by_var("Level", false, 2, 0, false);
        val.interlock = true;
        val.interlock_tag = bad.clone();
        let ta = TouchAnimation {
            version: VERSION,
            extent: Extent::DEFAULT,
            reverse: false,
            touch_buzzer: true,
            output_buzzer: true,
            enable_touch: true,
            f_select_version: 2,
            rows: vec![TouchRow { always_condition: 0, condition: None, op: TouchOp::Bit { op: 0, dest: bad.clone() }, internal_id: 1 }],
        };
        let bytes = anim::write_ext(&[
            Animation::Color(Color::new(Some(color), None, None)),
            Animation::Position(Position::new(PosAxis::off(), PosAxis::by_var(bad.clone(), 0., 100., 0., 20.))),
            Animation::Size(Size::new(SizeAxis::by_var(bad.clone(), 0., 100., 0., 100., 1), SizeAxis::off())),
            Animation::Fill(Fill::by_var(bad.clone(), true, 0., 100.)),
            Animation::Rotate(Rotate::by_var(bad.clone(), 0., 100., 0., 90.)),
            Animation::Value(val),
            Animation::Visibility(Visibility::by_var("ShowA", false).with_blink(bad, true)),
            Animation::Raw { guid: Kind::Touch.guid().unwrap(), data: ta.write() },
        ])
        .unwrap();
        let out = findings(&db, &bytes);
        assert_eq!(out.len(), 9, "{out:?}");
        assert!(out.iter().any(|(_, c, _)| *c == 99004));
        for field in [
            "Color.Fore.Control",
            "Position.Horizontal.Control",
            "Size.Vertical.Control",
            "Fill.Vertical.Control",
            "Rotate.Control",
            "Value.Interlock",
            "Visibility.Blink",
            "Touch.Row1.BitDestination",
        ] {
            assert!(out.iter().any(|(s, c, m)| *s == Error && *c == 99032 && m.contains(field)), "{out:?}");
        }
    }

    #[test]
    fn archive_ids_getters_ranges_and_secondary_builds() {
        let (_, db) = seed();
        let mut v = Value::by_var("Level", false, 3, 0, false);
        let bad_id = db.find_var("ShowB").unwrap().id;
        v.value_expr.raw = format!("{{T,2:1.{bad_id},Level}}");
        v.value_expr.build = "TagDB.Level.getStringValue(2)".into();
        v.value_expr.cfg_build = "TagDB.ShowA".into();
        v.value_expr.cg_dependence = "TagDB.ShowB\n".into();
        let mut r = Rotate::by_var(anim::Expr::var("Level", Use::Int), 0., 100., 0., 90.);
        r.angle_start.cfg_build = "TagDB.ShowA".into(); // Constants may retain old context.
        r.angle_end.build = "180".into();
        let bytes = anim::write_ext(&[Animation::Value(v), Animation::Rotate(r)]).unwrap();
        let out = findings(&db, &bytes);
        let mut codes: Vec<_> = out.iter().map(|v| v.1).collect();
        codes.sort_unstable();
        assert_eq!(codes, [99031, 99033, 99034, 99035, 99036, 99037], "{out:?}");
        assert!(out.iter().any(|(s, c, m)| *s == Error && *c == 99034 && m.contains("Rotate.End")));
    }

    #[test]
    fn disabled_and_unbuilt_slots_duplicates_and_unsupported_versions() {
        let (_, db) = seed();
        let mut v = Visibility::by_var("ShowA", false);
        v.blink_expr = anim::Expr::var("Missing", Use::Cond);
        let encode = |v: Visibility| anim::write_ext(&[Animation::Visibility(v)]).unwrap();
        let mut bytes = encode(v.clone());
        assert!(findings(&db, &bytes).is_empty());
        let record = bytes[4..bytes.len() - 4].to_vec();
        bytes.splice(4..4, record);
        assert_eq!(findings(&db, &bytes)[0].1, 99042);
        v.blink = true;
        assert_eq!(findings(&db, &encode(v.clone()))[0].1, 99041);
        v.blink = false;
        v.visible_expr.valid_build = -1;
        v.visible_expr.build = "TagDB.ShowB".into();
        let out = findings(&db, &encode(v));
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].0, out[0].1), (Warning, 99040));
        let opaque = Animation::Raw { guid: Kind::Rotate.guid().unwrap(), data: 99u32.to_le_bytes().to_vec() };
        assert_eq!(findings(&db, &anim::write_ext(&[opaque]).unwrap())[0].1, 99006);
        let truncated = [3, 0, 0, 0, 64, 0, 0, 0];
        assert_eq!(findings(&db, &truncated)[0].1, 99006);
    }
}
