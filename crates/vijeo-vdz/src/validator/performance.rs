//! Offline workload estimates. Rates describe configured demand, not measured CPU or wire traffic.
use super::{communications, conflicts, flow, java};
use crate::{
    actions::{self, StoredAction, Trigger},
    screens::{self, ScreenFile},
    subsystems::resources,
    widgets::{
        action::{Action, Op},
        anim::Animation,
    },
};
use std::collections::{BTreeMap as Map, BTreeSet as Set};
type Emit<'a> = dyn FnMut(u32, &str, String) + 'a;

#[derive(Default, Clone, Copy, Debug)]
pub(super) struct Graphics {
    pub objects: usize,
    pub animations: usize,
    pub bytes: usize,
}
impl Graphics {
    pub fn animation(&mut self, a: &Animation) {
        let enabled = match a {
            Animation::Visibility(v) => v.visible || v.blink,
            Animation::Color(c) => c.fore.enable || c.back.enable || c.line.enable,
            Animation::Fill(f) => f.horizontal.enable || f.vertical.enable,
            Animation::Size(s) => s.horizontal.enable || s.vertical.enable,
            Animation::Position(p) => p.horizontal.enable || p.vertical.enable,
            Animation::Rotate(r) => r.enable,
            Animation::Value(v) => v.enable,
            _ => false,
        };
        self.animations += usize::from(enabled);
    }
}

// Periods are stored as f32 seconds. Allow for representation error at a threshold.
fn reaches(rate: f64, limit: f64) -> bool {
    rate >= limit * (1. - f64::from(f32::EPSILON))
}

#[derive(Default, Clone)]
struct Demand {
    ops: f64,
    scripts: f64,
    writes: Map<String, f64>,
}
impl Demand {
    fn write(&mut self, name: &str) {
        if !name.is_empty() {
            *self.writes.entry(name.to_ascii_lowercase()).or_default() += 1.;
        }
    }
    fn merge(&mut self, other: &Self, scale: f64) {
        self.ops += other.ops * scale;
        self.scripts += other.scripts * scale;
        for (name, count) in &other.writes {
            *self.writes.entry(name.clone()).or_default() += count * scale;
        }
    }
    fn count(list: &[Action]) -> Self {
        let mut d = Self::default();
        for a in list {
            d.ops += 1.;
            match &a.op {
                Op::Decision { cond, if_true, if_false } => {
                    // A decision takes only one branch. Compute a separate maximum for each metric.
                    match flow::constant_condition(&cond.raw) {
                        Some(v) => d.merge(&Self::count(if v { if_true } else { if_false }), 1.),
                        None => {
                            let mut x = Self::count(if_true);
                            let y = Self::count(if_false);
                            x.ops = x.ops.max(y.ops);
                            x.scripts = x.scripts.max(y.scripts);
                            for (name, count) in y.writes {
                                let n = x.writes.entry(name).or_default();
                                *n = n.max(count);
                            }
                            d.merge(&x, 1.);
                        }
                    }
                }
                Op::BitSet(e)
                | Op::BitReset(e)
                | Op::BitToggle(e)
                | Op::BitMomentaryOn(e)
                | Op::BitMomentaryOff(e)
                | Op::WordSet { dest: e, .. }
                | Op::WordAdd { dest: e, .. }
                | Op::WordSubtract { dest: e, .. } => d.write(&actions::expr_text(e)),
                Op::Script { source, compiled } => {
                    d.scripts += 1.;
                    let built = compiled.trim_start().starts_with("end:");
                    let src = if built { compiled } else { source };
                    if src.len() > 256 * 1024 {
                        continue;
                    }
                    let Some(raw) = crate::lint::comparison_tokens(src) else { continue };
                    let tokens = java::normalize(&raw, built);
                    for (i, w) in tokens.windows(3).enumerate() {
                        if w[0] == "." && w[2] == "(" && communications::access_kind(w[1]) == Some(true) {
                            if let Some(name) = conflicts::path(&tokens[..i]) {
                                d.write(&name);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        d
    }
    fn add(&mut self, a: &StoredAction) {
        let Trigger::Periodic { frequency, .. } = a.trigger else { return };
        if !frequency.is_finite() || frequency <= 0. || a.interlock.as_deref().and_then(flow::constant_condition) == Some(false) {
            return;
        }
        self.merge(&Self::count(&a.operations), 1. / f64::from(frequency));
    }
}

#[derive(Default)]
pub(super) struct Audit {
    pub graphics: Map<u32, Graphics>,
    actions: Map<String, Demand>,
    scans: Map<usize, (usize, f64)>,
}
impl Audit {
    pub fn scan(&mut self, equipment: usize, ms: u32) {
        if ms == 0 {
            return;
        }
        let (count, rate) = self.scans.entry(equipment).or_default();
        *count += 1;
        *rate += 1000. / f64::from(ms);
    }
    pub fn action(&mut self, path: &str, a: &StoredAction) {
        if let Some(dir) = path.strip_suffix("/ActionsManagerStorage/ActionsManagerStream") {
            self.actions.entry(dir.to_owned()).or_default().add(a);
        }
    }
    pub fn finish(
        &self,
        target: &vijeo_core::TargetConfig,
        panels: &[ScreenFile],
        streams: &Map<String, Vec<u8>>,
        emit: &mut Emit,
    ) -> Vec<String> {
        let mut notes = vec![];
        let mut total = 0.;
        for (i, e) in target.drivers.iter().flat_map(|d| &d.equipment).enumerate() {
            if let Some(&(count, rate)) = self.scans.get(&i) {
                total += rate;
                if reaches(rate, 2000.) {
                    emit(99099,&e.name,format!("{count} external tags at configured scan rates imply {rate:.0} tag updates/s if active. Check batching and bus load."));
                }
            }
        }
        // A base page and its assigned masters can execute together. Keep other base
        // pages and individual popup contexts separate.
        let mut masters = Map::new();
        for (_, raw) in streams.iter().filter(|(p, _)| p.ends_with("/MasterPanelManagerStream")) {
            if let Ok(m) = screens::MasterPanelManager::parse(raw) {
                for l in m.links {
                    masters.insert(l.base_id, l.master_id);
                }
            }
        }
        let by_id: Map<_, _> = panels.iter().map(|p| (p.id, p)).collect();
        let mut ranking = vec![];
        let mut peak = 0f64;
        let mut peak_scripts = 0f64;
        let mut writes = Map::<String, (f64, String)>::new();
        let mut heavy = Map::<String, (f64, f64)>::new();
        let panel_dirs: Set<_> = panels.iter().map(|p| p.dir.as_str()).collect();
        // Keep the worst context for each write destination. A global-only
        // overload should produce one warning regardless of the panel count.
        let mut record = |owner: &str, d: &Demand| {
            peak = peak.max(d.ops);
            peak_scripts = peak_scripts.max(d.scripts);
            if reaches(d.ops, 100.) || reaches(d.scripts, 50.) {
                heavy.insert(owner.to_owned(), (d.ops, d.scripts));
            }
            for (name, &rate) in &d.writes {
                if reaches(rate, 10.) {
                    let e = writes.entry(name.clone()).or_default();
                    if rate > e.0 {
                        *e = (rate, owner.to_owned());
                    }
                }
            }
        };
        for (dir, d) in &self.actions {
            if !panel_dirs.contains(dir.as_str()) {
                record(dir, d);
            }
        }
        for panel in panels.iter().filter(|p| p.group != screens::MASTER) {
            let component = crate::panel_ops::comp_dir_of(&panel.dir);
            let mut layers = Set::new();
            let mut id = panel.id;
            let mut g = Graphics::default();
            let mut local = Demand::default();
            while layers.insert(id) {
                if let Some(part) = self.graphics.get(&id) {
                    g.objects += part.objects;
                    g.animations += part.animations;
                    g.bytes += part.bytes;
                }
                if let Some(a) = by_id.get(&id).and_then(|p| self.actions.get(&p.dir)) {
                    local.merge(a, 1.);
                }
                let Some(&next) = masters.get(&id) else { break };
                id = next;
            }
            let owner = format!("P{} {}", panel.id, panel.name);
            if g.objects >= 250 || g.bytes >= 512 * 1024 {
                emit(
                    99100,
                    &owner,
                    format!(
                        "{} graphical objects, {} KiB of serialized graphics including linked masters. Review panel complexity.",
                        g.objects,
                        g.bytes / 1024
                    ),
                );
            }
            if g.animations >= 100 {
                emit(
                    99101,
                    &owner,
                    format!("{} enabled animation records including linked masters. Check simultaneous redraws.", g.animations),
                );
            }
            if g.objects > 0 {
                ranking.push((g.animations, g.objects, g.bytes, owner.clone()));
            }
            if local.ops > 0. {
                if let Some(global) = self.actions.get(&component) {
                    local.merge(global, 1.);
                }
                record(&owner, &local);
            }
        }
        for (owner, (ops, scripts)) in heavy {
            emit(
                99097,
                &owner,
                format!("Periodic demand: {ops:.1} operations/s including {scripts:.1} script calls/s. Review cycle times."),
            );
        }
        for (name, (rate, owner)) in writes {
            emit(99098, &owner, format!("Periodic actions may issue {rate:.1} writes/s to '{name}'. Review repeated updates."));
        }
        ranking.sort_unstable_by(|a, b| b.cmp(a));
        if !ranking.is_empty() {
            let top = ranking
                .iter()
                .take(3)
                .map(|(a, o, b, p)| format!("{p} ({a} animations, {o} objects, {b} bytes)"))
                .collect::<Vec<_>>()
                .join(", ");
            notes.push(format!("{} | Panels by enabled animations, then objects, including masters: {top}.", target.name));
        }
        notes.push(format!("{} | Static estimates: peak of {peak:.1} periodic operations/s and {peak_scripts:.1} script calls/s per panel context including globals, {total:.1} tag updates/s at known scan rates if active.",target.name));
        for (path, raw) in streams.iter().filter(|(p, _)| p.ends_with("/BitmapManager/BitmapManagerData")) {
            match resources::parse_bitmap_manager(raw) {
                Ok(bm) => {
                    if let Some(note) = bitmaps(path, &bm, streams, target.resolution.as_deref(), emit) {
                        notes.push(note)
                    }
                }
                Err(e) => emit(99006, path, format!("Bitmap inventory unavailable ({e}).")),
            }
        }
        notes
    }
}

// Compare whole original streams and headers. Multiple references to the same
// key consume one original, irrespective of the number of derived IDs.
fn bitmaps(
    path: &str,
    bm: &resources::RawBitmapManager,
    streams: &Map<String, Vec<u8>>,
    resolution: Option<&str>,
    emit: &mut Emit,
) -> Option<String> {
    let dir = path.rsplit_once('/')?.0;
    let display = resolution.and_then(super::visual::resolution).map(|(w, h)| u128::from(w) * u128::from(h)).filter(|n| *n != 0);
    let mut keys = Set::new();
    let mut originals = std::collections::HashMap::new();
    let mut bytes = 0u128;
    let mut rasters = 0;
    let mut stored = 0usize;
    for image in &bm.originals {
        let key = &image.key.value;
        if key.is_empty() || !keys.insert(key) {
            continue;
        }
        let Some(data) = streams.get(&format!("{dir}/{key}")).filter(|d| !d.is_empty()) else {
            continue;
        };
        stored += data.len();
        let signature = (image.image_type, image.header.as_slice(), data.as_slice());
        if let Some(first) = originals.get(&signature) {
            emit(
                99104,
                key,
                format!("Original bitmap matches '{first}' byte for byte ({} stored bytes). Check resource reuse.", data.len()),
            );
        } else {
            originals.insert(signature, key);
        }
        if let (Some(w), Some(h)) = image.dimensions() {
            let pixels = u128::from(w) * u128::from(h);
            bytes += pixels * 4;
            rasters += 1;
            if display.is_some_and(|n| pixels >= 4 * n) {
                let file = image.original_path.value.rsplit(['/', '\\']).next().unwrap_or_default();
                emit(
                    99103,
                    key,
                    format!(
                        "Bitmap '{file}' ({w}x{h}) has at least four times the pixel count of the {} display. Check downscaling.",
                        resolution.unwrap_or_default()
                    ),
                );
            }
        }
    }
    if stored == 0 {
        return None;
    }
    let note = format!(
        "{dir} | {stored} original bytes, {rasters} BMP originals would occupy {:.2} MiB together at 32 bits/pixel.",
        bytes as f64 / 1048576.
    );
    if bytes >= 16 * 1024 * 1024 {
        emit(
            99102,
            dir,
            format!(
                "Estimated expanded bitmap footprint {:.2} MiB at 32 bits/pixel. Check simultaneous residency.",
                bytes as f64 / 1048576.
            ),
        );
    }
    Some(note)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{swx, validator, vdz_validate, widgets::expr::Expr};
    use std::path::Path;
    fn seed() -> swx::Cfb {
        swx::open_vdz(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap()
    }
    fn action() -> StoredAction {
        StoredAction {
            index: 1,
            trigger_id: 1,
            publish_to: 1,
            trigger: Trigger::Periodic { frequency: 0.02, scheduling: "Normal".into() },
            interlock: None,
            description: None,
            interlock_expr: None,
            trigger_expr: None,
            description_null: true,
            description_raw: None,
            group_name_null: false,
            operations: vec![Action::new(
                Op::Script { source: "Level.write(2);".into(), compiled: "end:{TagDB.Level.write(2);}".into() },
                1,
            )],
        }
    }
    #[test]
    fn disabled_animation_is_excluded() {
        let mut visibility = crate::widgets::anim::Visibility::by_var("Show", false);
        let mut g = Graphics::default();
        g.animation(&Animation::Visibility(visibility.clone()));
        visibility.visible = false;
        visibility.blink = false;
        g.animation(&Animation::Visibility(visibility));
        assert_eq!(g.animations, 1);
    }
    #[test]
    fn branch_maxima_and_disabled_periods() {
        let mut a = action();
        let write = Action::new(Op::BitReset(Expr::bit_dest("Run")), 1);
        a.operations = vec![Action::new(
            Op::Decision { cond: Expr::cond("Mode"), if_true: vec![write.clone()], if_false: vec![write.clone(), write] },
            2,
        )];
        let mut d = Demand::default();
        a.interlock = Some("false".into());
        d.add(&a);
        assert!(d.writes.is_empty());
        a.interlock = None;
        d.add(&a);
        assert_eq!(d.writes["run"].round(), 100.);
        assert_eq!(d.ops.round(), 150.);
        a.trigger = Trigger::Periodic { frequency: f32::NAN, scheduling: String::new() };
        d.add(&a);
        assert_eq!(d.ops.round(), 150.);
    }
    #[test]
    fn bitmap_references_duplicates_and_top_down_height() {
        let mut bm = resources::RawBitmapManager::empty_default();
        let mut streams = Map::new();
        for key in ["a", "a", "b", "c"] {
            let mut header = vec![0; 40];
            header[4..8].copy_from_slice(&2048i32.to_le_bytes());
            header[8..12].copy_from_slice(&(-1024i32).to_le_bytes());
            bm.originals.push(resources::RawBitmapOriginal {
                key: resources::RawBstr::new(key),
                original_path: resources::RawBstr::new("original.bmp"),
                primary_id: 1,
                id_list: resources::RawBstr::new("_1_2_"),
                ref_count: 2,
                image_type: 1,
                header,
            });
            streams.insert(format!("/BitmapManager/{key}"), vec![u8::from(key == "c")]);
        }
        let mut codes = vec![];
        let note = bitmaps("/BitmapManager/BitmapManagerData", &bm, &streams, Some("320x240"), &mut |c, _, _| codes.push(c)).unwrap();
        codes.sort();
        assert_eq!(codes, [99102, 99103, 99103, 99103, 99104]);
        assert!(note.contains("24.00 MiB"));
    }
    #[test]
    fn periodic_script_reaches_both_reports_without_external_tags() {
        let mut c = seed();
        let comp = swx::all_streams(&mut c)
            .into_iter()
            .find_map(|(p, _)| p.replace('\\', "/").split_once("/WindowList/BasePanelsList/").map(|(s, _)| s.to_owned()))
            .unwrap();
        let dir = format!("{comp}/ActionsManagerStorage");
        c.create_storage_all(&dir).unwrap();
        swx::write_stream(&mut c, &format!("{dir}/ActionsManagerStream"), &actions::write_stream(&[action()], 2).unwrap()).unwrap();
        let a = validator::collect_cfb(&mut c, None, None).unwrap();
        let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
        for code in [99097, 99098] {
            assert_eq!(a.diagnostics.iter().filter(|d| d.code == code).count(), 1, "{:?}", a.diagnostics);
            assert_eq!(b.diagnostics.iter().filter(|d| d.code == Some(code) && d.rule == "performance_integrity").count(), 1);
        }
        assert_eq!(a.notes, b.notes);
        assert!(a.notes.iter().any(|n| n.contains("50.0 script calls/s")));
    }
    #[test]
    fn separate_pages_do_not_sum_and_scan_rates_are_per_equipment() {
        let mut c = seed();
        let mut t = swx::read_targets(&mut c, None).remove(0);
        t.drivers = vec![vijeo_core::IoDriverConfig {
            name: "Test".into(),
            manufacturer: None,
            driver_id: None,
            storage: String::new(),
            settings: Map::new(),
            equipment: vec![vijeo_core::IoEquipmentConfig {
                name: "PLC".into(),
                protocol_id: None,
                storage: String::new(),
                address: None,
                ip_address: None,
                port: None,
                unit_id: None,
                scan_groups: vec![],
                scan_group_details: vec![],
            }],
        }];
        let mut a = Audit::default();
        let mut panels = vec![];
        for id in [1, 2] {
            let dir = format!("C/WindowList/BasePanelsList/Panel{id}");
            a.actions.insert(dir.clone(), Demand { ops: 60., ..Default::default() });
            panels.push(ScreenFile {
                group: screens::BASE,
                folders: vec![],
                name: format!("Page{id}"),
                id,
                window: None,
                window_width: None,
                window_height: None,
                dir,
                objects: 0,
            });
        }
        a.graphics.insert(2, Graphics { objects: 250, animations: 100, bytes: 10 });
        for _ in 0..200 {
            a.scan(0, 100);
        }
        let mut codes = vec![];
        let notes = a.finish(&t, &panels, &Map::new(), &mut |c, _, _| codes.push(c));
        assert_eq!(codes, [99099, 99100, 99101]);
        assert!(notes[0].contains("P2 Page2"));
        assert!(notes[1].contains("60.0 periodic"));
        a.actions.insert("C".into(), Demand { ops: 45., writes: Map::from([("level".into(), 11.)]), ..Default::default() });
        a.actions.get_mut(&panels[1].dir).unwrap().writes.insert("level".into(), 5.);
        let mut found = vec![];
        a.finish(&t, &panels, &Map::new(), &mut |c, owner, msg| {
            if c == 99098 {
                found.push((owner.to_owned(), msg))
            }
        });
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "P2 Page2");
        assert!(found[0].1.contains("16.0 writes/s"));
    }
}
