//! Post-processing of the new panel only, before the MCP writes its working copy.
use super::{Cfb, CreatedScreen, PanelObjects};
use crate::{
    actions, swx,
    widgets::action::{Action, Op},
};
use std::collections::BTreeMap;

fn scripts(list: &mut Vec<Action>, skip: bool) -> usize {
    let mut count = 0;
    list.retain_mut(|a| match &mut a.op {
        Op::Script { .. } => {
            count += 1;
            !skip
        }
        Op::Decision { if_true, if_false, .. } => {
            let removed = scripts(if_true, skip) + scripts(if_false, skip);
            count += removed;
            !(skip && removed > 0 && if_true.is_empty() && if_false.is_empty())
        }
        _ => true,
    });
    count
}

fn rewrite_actions(bytes: &[u8], map: &BTreeMap<u32, u32>, skip: bool) -> Result<(Option<Vec<u8>>, usize, usize), String> {
    let (header, mut list) = actions::parse_stream_with_header(bytes)?;
    let mut opening = 0;
    let mut refs = 0;
    list.retain_mut(|a| {
        if matches!(&a.trigger,actions::Trigger::Event{event} if event=="OnOpen") {
            let n = scripts(&mut a.operations, skip);
            opening += n;
            if skip && n > 0 && a.operations.is_empty() {
                return false;
            }
        }
        refs += crate::widgets::action::remap_actions_panel_ids(&mut a.operations, map);
        true
    });
    let data = if refs > 0 || (skip && opening > 0) {
        let data = actions::write_stream_with_header(&list, &header)?;
        let (h, parsed) = actions::parse_stream_with_header(&data)?;
        if actions::write_stream_with_header(&parsed, &h)? != data {
            return Err("Failed to round-trip cloned panel actions".into());
        }
        Some(data)
    } else {
        None
    };
    Ok((data, opening, refs))
}

pub fn configure_clone(cfb: &mut Cfb, created: &CreatedScreen, map: &BTreeMap<u32, u32>, skip: bool) -> Result<Vec<String>, String> {
    let dir = &created.storage_dir;
    let gp = format!("{dir}/GraphicalObject");
    let ap = format!("{dir}/ActionsManagerStorage/ActionsManagerStream");
    let mut changed = 0;
    let mut notes = vec![];
    let mut go = None;
    if map.is_empty() && cfb.is_stream(&gp) {
        notes.push(format!("{}: original navigation targets retained. Provide panel_id_map to redirect native popups and panel links.",created.path));
    }
    if !map.is_empty() {
        if let Some(bytes) = swx::stream(cfb, &gp).filter(|b| !b.is_empty()) {
            let mut po = PanelObjects::parse(&bytes)?;
            for (_, node) in &mut po.objects {
                changed += crate::panel_ops::remap_node_panel_ids(node, map)?.0;
            }
            if changed > 0 {
                let data = po.stream();
                PanelObjects::parse(&data)?;
                go = Some(data);
            }
        }
    }
    let mut actions = None;
    if let Some(bytes) = swx::stream(cfb, &ap).filter(|b| !b.is_empty()) {
        let (data, opening, refs) = match rewrite_actions(&bytes, map, skip) {
            Err(e) if !skip && map.is_empty() => {
                notes.push(format!("{}: actions copied without inspection: {e}", created.path));
                return Ok(notes);
            }
            result => result?,
        };
        actions = data;
        changed += refs;
        if opening > 0 {
            let result = if skip { "omitted" } else { "copied (use skip_on_open_scripts to omit them)" };
            notes.push(format!("{}: {opening} OnOpen script(s) {result}", created.path));
        }
    }
    if !map.is_empty() {
        if changed == 0 {
            return Err("panel_id_map matched no native navigation actions in the clone".into());
        }
        notes.push(format!("{}: remapped {changed} native navigation action(s). Java script text was not rewritten.", created.path));
    }
    if let Some(bytes) = go {
        swx::write_stream(cfb, &gp, &bytes).map_err(|e| e.to_string())?;
    }
    if let Some(bytes) = actions {
        swx::write_stream(cfb, &ap, &bytes).map_err(|e| e.to_string())?;
    }
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::{guid_bytes, Node, EMPTY_EXTENSION};
    use crate::widgets::action::touch::{
        popup_action, popup_position, TouchAnimation, TouchOp, TouchPopupPosition, TouchPopupTarget, TouchRow, TouchSpecial,
        VERSION as TOUCH_VERSION,
    };
    use crate::widgets::anim::Extent;
    use crate::widgets::image::{Image, ImagePayload, GUID_IMAGE};
    use crate::widgets::shapes::Color;
    use crate::{
        actions::{StoredAction, Trigger},
        screens,
    };

    #[test]
    fn clone_remaps_image_and_preserves_source_and_other_events() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz");
        let mut cfb = swx::open_vdz(&path).unwrap();
        let all = screens::list_screens(&mut cfb, 0, false);
        let first_base = all.iter().find(|s| s.group == screens::BASE).unwrap().clone();
        let go_path = format!("{}/GraphicalObject", first_base.dir);
        // Panel1 in the seed has no GraphicalObject stream until the first insert.
        let mut po = PanelObjects { version: 1, objects: vec![], footer: vec![] };

        let img = Image {
            version: 15,
            original_path: "modo_lab3.bmp".into(),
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
        let mut img_node =
            Node::new_leaf(guid_bytes(GUID_IMAGE).unwrap(), "ImgModoTest", [10, 10, 48, 48], &EMPTY_EXTENSION, &img.write()).unwrap();
        let ta = TouchAnimation {
            version: TOUCH_VERSION,
            extent: Extent::DEFAULT,
            reverse: false,
            touch_buzzer: true,
            output_buzzer: true,
            enable_touch: true,
            f_select_version: 2,
            rows: vec![
                TouchRow {
                    always_condition: 0,
                    condition: None,
                    op: TouchOp::PopupPanel {
                        action: popup_action::OPEN,
                        target: TouchPopupTarget::ByPanelId(10031),
                        position: Some(TouchPopupPosition::Mode(popup_position::CENTERED)),
                    },
                    internal_id: 1,
                },
                TouchRow { always_condition: 0, condition: None, op: TouchOp::Special(TouchSpecial::ChangePanel(12)), internal_id: 2 },
            ],
        };
        ta.set_on_node(&mut img_node).unwrap();
        po.objects.push(([0xAA; 16], img_node));
        crate::swx::write_stream(&mut cfb, &go_path, &po.stream()).unwrap();

        let event = |id, name: &str| StoredAction {
            index: id,
            trigger_id: id as u16,
            publish_to: 1,
            trigger: Trigger::Event { event: name.into() },
            interlock: None,
            description: None,
            operations: vec![Action::new(Op::Script { source: "int a=1;".into(), compiled: String::new() }, 1)],
            interlock_expr: None,
            trigger_expr: None,
            description_null: true,
            description_raw: None,
            group_name_null: false,
        };
        let data = actions::write_stream(&[event(1, "OnOpen"), event(2, "OnClose")], 2).unwrap();
        let storage = format!("{}/ActionsManagerStorage", first_base.dir);
        if !cfb.is_storage(&storage) {
            cfb.create_storage_all(&storage).unwrap();
        }
        let ap = format!("{storage}/ActionsManagerStream");
        swx::write_stream(&mut cfb, &ap, &data).unwrap();
        let created = screens::clone_panel(&mut cfb, 0, &first_base.name, "Clone26", None, false).unwrap();
        let notes = configure_clone(&mut cfb, &created, &BTreeMap::from([(10031, 10051)]), true).unwrap();
        assert!(notes.iter().any(|n| n.contains("1 OnOpen")));
        assert_eq!(swx::stream(&mut cfb, &ap).unwrap(), data);
        assert_eq!(swx::stream(&mut cfb, &go_path).unwrap(), po.stream());
        let dest = swx::stream(&mut cfb, &format!("{}/ActionsManagerStorage/ActionsManagerStream", created.storage_dir)).unwrap();
        let (_, rows) = actions::parse_stream_with_header(&dest).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].trigger.display(), "Event - OnClose");
        let path = format!("{}/GraphicalObject", created.storage_dir);
        let cloned = swx::stream(&mut cfb, &path).unwrap();
        let po = PanelObjects::parse(&cloned).unwrap();
        let (_, img) = po.objects.iter().find(|(_, n)| n.name() == "ImgModoTest").unwrap();
        let touch = TouchAnimation::from_node(img).unwrap().unwrap();
        assert!(matches!(touch.rows[0].op, TouchOp::PopupPanel {target: TouchPopupTarget::ByPanelId(10051), ..}));
        assert!(matches!(touch.rows[1].op, TouchOp::Special(TouchSpecial::ChangePanel(12))));
    }
}
