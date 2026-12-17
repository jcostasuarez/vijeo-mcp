use super::*;
use crate::{
    actions,
    objects::PanelObjects,
    panel_ops::{self, native_parts::NativeParts},
    screens::{self, ScreenFile},
    widgets::action::Op,
};

fn inspect(
    c: &mut Cfb,
    s: &ScreenFile,
    streams: &BTreeMap<String, Vec<u8>>,
    counts: Option<&mut NativeParts>,
    automatic: bool,
    out: &mut Findings,
) -> VijeoResult<()> {
    let label = s.label();
    let Some(bytes) = streams.get(&format!("{}/GraphicalObject", s.dir)).filter(|b| !b.is_empty()) else { return Ok(()) };
    let mut po = match PanelObjects::parse(bytes) {
        Ok(po) => po,
        Err(e) => {
            out.review("graphics", &label, e);
            return Ok(());
        }
    };
    let path = format!("{}/WindowObject", s.dir);
    if let Some(mut wo) = streams.get(&path).cloned() {
        let used = panel_ops::max_object_id(&po);
        match screens::panel_object_counter(&wo) {
            Some((at, stored)) if stored < used => {
                let detail = format!("Object counter {stored} -> {used}");
                if automatic && used < i32::MAX as u32 {
                    wo[at..at + 4].copy_from_slice(&used.to_le_bytes());
                    if screens::panel_object_counter(&wo) != Some((at, used)) {
                        return Err(Refused("WindowObject counter round-trip failed".into()));
                    }
                    swx::write_stream(c, &path, &wo)?;
                    out.change("panel_counter", &label, detail)
                } else {
                    out.review("panel_counter", &label, detail)
                }
            }
            None => out.review("panel_counter", &label, "Unsupported WindowObject layout".into()),
            _ => {}
        }
    }
    if let Some(counts) = counts {
        for (_, node) in &mut po.objects {
            if let Err(e) = counts.copy_node(None, node) {
                out.review("native_style", &format!("{label} / {}", node.name()), e)
            }
        }
    }
    Ok(())
}

fn opening(streams: &BTreeMap<String, Vec<u8>>, s: &ScreenFile) -> Result<BTreeSet<String>, String> {
    let mut scripts = BTreeSet::new();
    for row in actions::panel_actions_raw(streams, &s.dir)? {
        if matches!(row.trigger,actions::Trigger::Event{event} if event=="OnOpen") {
            actions::walk_ops(&row.operations, &mut |op| {
                if let Op::Script { source, compiled } = op {
                    let text = if source.trim().is_empty() { compiled } else { source };
                    if !text.trim().is_empty() {
                        scripts.insert(text.trim().to_owned());
                    }
                }
            })
        }
    }
    Ok(scripts)
}

pub(super) fn repair(
    c: &mut Cfb,
    k: usize,
    streams: &BTreeMap<String, Vec<u8>>,
    req: &VdzRepairRequest,
    out: &mut Findings,
) -> VijeoResult<()> {
    let screens = screens::list_screens(c, k, false);
    let mut groups = BTreeMap::<String, Vec<&ScreenFile>>::new();
    let mut seen = BTreeSet::new();
    let mut shared = BTreeMap::<String, BTreeSet<u32>>::new();
    let refs = actions::collect_panel_refs(streams);
    let mut shared_popup = BTreeMap::<(u32, &str), BTreeSet<u32>>::new();
    for s in &screens {
        if !seen.insert(s.dir.clone()) {
            return Err(Refused(format!("Repeated panel storage {}", s.dir)));
        }
        groups.entry(panel_ops::comp_dir_of(&s.dir)).or_default().push(s);
        let label = s.label();
        for r in refs.iter().filter(|r| r.is_popup && r.kind.starts_with("PopupOpen")) {
            if let Some(site) = r.location.strip_prefix(&label).and_then(|v| v.strip_prefix(" \u{203a} ")) {
                if site.contains("TouchAnimation") {
                    shared_popup.entry((r.panel_id, site)).or_default().insert(s.id);
                }
            }
        }
        match opening(streams, s) {
            Ok(scripts) => {
                for script in scripts {
                    shared.entry(script).or_default().insert(s.id);
                }
            }
            Err(e) => out.review("actions", &s.label(), e),
        }
    }
    for ids in shared.values().filter(|ids| ids.len() > 1) {
        out.review(
            "shared_on_open",
            &format!("PanelIDs {ids:?}"),
            "Identical opening script on multiple panels. Check for intentional reuse.".into(),
        );
    }
    for ((id, site), panels) in shared_popup.iter().filter(|(_, panels)| panels.len() > 1) {
        out.review("shared_popup", site, format!("Same touch object opens P{id} on panels {panels:?}. Verify the shared destination."));
    }
    let popups: BTreeSet<_> = screens.iter().filter(|s| s.group == screens::POPUP).map(|s| s.id).collect();
    for r in &refs {
        if r.is_popup && r.panel_id != u32::MAX && !popups.contains(&r.panel_id) {
            out.review("popup", &r.location, format!("{} refers to missing popup P{}", r.kind, r.panel_id))
        }
    }
    for (component, panels) in groups {
        let mut registry = match NativeParts::load(c, &component) {
            Ok(parts) => Some(parts),
            Err(e) => {
                out.review("native_style", &component, e);
                None
            }
        };
        let mut counts = registry.as_ref().map(NativeParts::count_from_zero).transpose().map_err(Refused)?;
        for s in panels {
            inspect(c, s, streams, counts.as_mut(), req.automatic, out)?
        }
        if let (Some(parts), Some(counts)) = (&mut registry, counts) {
            for (key, old, new) in parts.raise_counts(&counts) {
                let detail = format!("Reference count {old} -> {new}");
                if req.automatic {
                    out.change("style_counter", &key, detail)
                } else {
                    out.review("style_counter", &key, detail)
                }
            }
            if req.automatic {
                parts.commit(c, &component).map_err(Refused)?
            }
        }
    }
    let mut requested = BTreeSet::new();
    for fix in &req.panels {
        let matches = screens.iter().filter(|s| s.id == fix.panel_id).collect::<Vec<_>>();
        let [s] = matches.as_slice() else { return Err(Refused(format!("Missing or ambiguous panel P{}", fix.panel_id))) };
        if !requested.insert(s.id) || fix.popup_map.is_empty() && !fix.remove_on_open_scripts {
            return Err(Refused("Repeated or empty panel repair".into()));
        }
        let label = s.label();
        for (&from, &to) in &fix.popup_map {
            let related = refs
                .iter()
                .filter(|r| r.panel_id == from && r.location.strip_prefix(&label).is_some_and(|suffix| suffix.starts_with(" \u{203a} ")))
                .collect::<Vec<_>>();
            if from == u32::MAX
                || from == to
                || fix.popup_map.contains_key(&to)
                || !popups.contains(&to)
                || screens.iter().filter(|p| p.id == to).count() != 1
                || related.is_empty()
                || related.iter().any(|r| !r.is_popup)
            {
                return Err(Refused(format!("Invalid or unmatched popup mapping P{from} -> P{to} on {label}")));
            }
        }
        if fix.remove_on_open_scripts && opening(streams, s).map_err(Refused)?.is_empty() {
            return Err(Refused(format!("No opening script on {label}")));
        }
        let panel =
            screens::CreatedScreen { group: s.group.into(), path: s.path(), name: s.name.clone(), id: s.id, storage_dir: s.dir.clone() };
        let notes = screens::configure_clone(c, &panel, &fix.popup_map, fix.remove_on_open_scripts).map_err(Refused)?;
        out.change(
            "panel_actions",
            &label,
            format!("Popup map {:?}, remove OnOpen scripts = {}. {}", fix.popup_map, fix.remove_on_open_scripts, notes.join(" ")),
        );
    }
    Ok(())
}
